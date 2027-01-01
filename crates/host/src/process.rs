//! Runs external programs. They can be cancelled, which also ends the programs they started.

use std::collections::VecDeque;
use std::io::{self, BufRead as _, Read as _, Write as _};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};

#[cfg(windows)]
use crate::urgency::{Paced, tie};

/// The program did not run to the end.
#[derive(Debug)]
pub enum Failure {
    /// The program is not installed.
    NotFound,
    /// Cancelled.
    Cancelled,
    /// Any other reason.
    Io(io::Error),
}

#[derive(Default)]
struct State {
    cancelled: bool,
    /// The process that is running and not yet reaped.
    running: Option<u32>,
}

/// Used to cancel a build.
#[derive(Clone, Default)]
pub struct Cancel(Arc<Mutex<State>>);

impl Cancel {
    /// Returns whether it has been cancelled.
    pub fn cancelled(&self) -> bool {
        self.0.lock().unwrap().cancelled
    }

    /// Ends the program and every program it started.
    pub fn cancel(&self) {
        let mut state = self.0.lock().unwrap();
        state.cancelled = true;
        // The process has not been reaped, so its id cannot belong to another program
        if let Some(id) = state.running {
            kill_tree(id);
        }
    }
}

/// The two outputs, kept apart.
#[derive(Debug, Default)]
pub struct Output {
    /// Whether it succeeded.
    pub ok: bool,
    /// Standard output.
    pub out: Vec<u8>,
    /// Standard error.
    pub err: Vec<u8>,
}

fn start(command: &mut Command, cancel: &Cancel) -> Result<Child, Failure> {
    let mut state = cancel.0.lock().unwrap();
    if state.cancelled {
        return Err(Failure::Cancelled);
    }
    let child = command.spawn().map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => Failure::NotFound,
        _ => Failure::Io(e),
    })?;
    state.running = Some(child.id());
    Ok(child)
}

/// Waits for it to end, after all output has been read.
fn finish(child: &mut Child, cancel: &Cancel) -> Result<bool, Failure> {
    let mut state = cancel.0.lock().unwrap();
    state.running = None;
    let status = child.wait();
    if state.cancelled { Err(Failure::Cancelled) } else { Ok(status.map_err(Failure::Io)?.success()) }
}

/// Passes `input` to the program, runs it to the end and returns the two outputs separately.
pub fn output(mut command: Command, input: &[u8], cancel: &Cancel) -> Result<Output, Failure> {
    own_group(&mut command);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = start(&mut command, cancel)?;
    let (mut stdin, mut stdout, mut stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let (mut out, mut err) = (vec![], vec![]);
    // All three must run at the same time, or they would wait for each other once one is full
    let read = std::thread::scope(|scope| {
        scope.spawn(move || {
            // The program may not read everything; it reports the reason itself
            stdin.take().map(|mut stdin| stdin.write_all(input))
        });
        scope.spawn(|| stderr.as_mut().map(|stderr| stderr.read_to_end(&mut err)));
        stdout.as_mut().map(|stdout| stdout.read_to_end(&mut out)).transpose()
    });
    let ok = finish(&mut child, cancel)?;
    read.map_err(Failure::Io)?;
    Ok(Output { ok, out, err })
}

/// Runs a long-lived program until it ends or is cancelled, calling `each` for every line it prints. On Windows it also
/// ends if we crash.
pub fn serve(mut command: Command, cancel: &Cancel, mut each: impl FnMut(&str)) -> Result<bool, Failure> {
    own_group(&mut command);
    let (from, to) = io::pipe().map_err(Failure::Io)?;
    command.stdin(Stdio::null()).stdout(to.try_clone().map_err(Failure::Io)?).stderr(to);
    let mut child = start(&mut command, cancel)?;
    #[cfg(windows)]
    let _tied = tie(&child);
    // Our copy of the write end must be closed, or reading never finishes
    drop(command);
    let (mut from, mut line) = (io::BufReader::new(from), vec![]);
    let read = loop {
        line.clear();
        match from.read_until(b'\n', &mut line) {
            Ok(0) => break Ok(()),
            Ok(_) => each(String::from_utf8_lossy(&line).trim_end()),
            Err(e) => break Err(e),
        }
    };
    let ok = finish(&mut child, cancel)?;
    read.map_err(Failure::Io)?;
    Ok(ok)
}

/// A program that has been started and is paused midway, waiting for input. Dropping this ends it.
pub struct Held {
    child: Child,
    stdin: Option<ChildStdin>,
    from: io::BufReader<io::PipeReader>,
    done: bool,
    #[cfg(windows)]
    _tied: Option<Paced>,
}

#[cfg(windows)]
const NO_WINDOW: u32 = 0x0800_0000;

/// Starts a program, runs it until it prints `mark`, then leaves it waiting. If it ends before that, the inner error
/// holds the last lines it printed.
///
/// Its priority follows [`urgency`](crate::urgency).
pub fn hold(mut command: Command, mark: &str, cancel: &Cancel) -> Result<Result<Held, String>, Failure> {
    own_group(&mut command);
    let (from, to) = io::pipe().map_err(Failure::Io)?;
    command.stdin(Stdio::piped()).stdout(to.try_clone().map_err(Failure::Io)?).stderr(to);
    let mut child = start(&mut command, cancel)?;
    // Our copy of the write end must be closed, or reading never finishes
    drop(command);
    let stdin = child.stdin.take();
    #[cfg(windows)]
    let _tied = tie(&child);
    let mut held = Held {
        child,
        stdin,
        from: io::BufReader::new(from),
        done: false,
        #[cfg(windows)]
        _tied,
    };
    let (mut line, mut said) = (vec![], VecDeque::new());
    loop {
        line.clear();
        let read = held.from.read_until(b'\n', &mut line);
        if !matches!(read, Ok(1..)) {
            finish(&mut held.child, cancel)?;
            held.done = true;
            let said: Vec<String> = said.into();
            return read.map(|_| Err(said.join("\n"))).map_err(Failure::Io);
        }
        let text = String::from_utf8_lossy(&line).trim_end().to_owned();
        if text.contains(mark) {
            break;
        }
        if said.len() == 12 {
            said.pop_front();
        }
        said.push_back(text);
    }
    let mut state = cancel.0.lock().unwrap();
    // From now on `Held` ends it itself
    state.running = None;
    if state.cancelled { Err(Failure::Cancelled) } else { Ok(Ok(held)) }
}

impl Held {
    /// Sends an empty line to let it continue until it ends. Returns whether it succeeded and the output from then on.
    pub fn go(mut self, cancel: &Cancel) -> Result<(bool, Vec<u8>), Failure> {
        {
            let mut state = cancel.0.lock().unwrap();
            if state.cancelled {
                return Err(Failure::Cancelled);
            }
            state.running = Some(self.child.id());
        }
        // If it has already ended by itself, we find out below
        let _ = self.stdin.take().map(|mut stdin| stdin.write_all(b"\n"));
        let mut output = vec![];
        let read = self.from.read_to_end(&mut output);
        let ok = finish(&mut self.child, cancel);
        self.done = true;
        read.map_err(Failure::Io)?;
        Ok((ok?, output))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if !self.done {
            // Not reaped yet, so its id cannot belong to another program
            kill_tree(self.child.id());
            let _ = self.child.wait();
        }
    }
}

/// Runs to the end and returns whether it succeeded and all output.
pub fn run(command: Command, cancel: &Cancel) -> Result<(bool, Vec<u8>), Failure> {
    run_to_end(command, false, cancel)
}

/// Like [`run`], but the priority follows [`urgency`](crate::urgency), also for the programs it starts.
pub fn run_paced(command: Command, cancel: &Cancel) -> Result<(bool, Vec<u8>), Failure> {
    run_to_end(command, true, cancel)
}

fn run_to_end(mut command: Command, paced: bool, cancel: &Cancel) -> Result<(bool, Vec<u8>), Failure> {
    own_group(&mut command);
    let (mut from, to) = io::pipe().map_err(Failure::Io)?;
    command.stdin(Stdio::null()).stdout(to.try_clone().map_err(Failure::Io)?).stderr(to);
    let mut child = start(&mut command, cancel)?;
    #[cfg(windows)]
    let _tied = paced.then(|| tie(&child));
    #[cfg(not(windows))]
    let _ = paced;
    // Our copy of the write end must be closed, or reading never finishes
    drop(command);
    let mut output = vec![];
    let read = from.read_to_end(&mut output);
    let ok = finish(&mut child, cancel)?;
    read.map_err(Failure::Io)?;
    Ok((ok, output))
}

/// Keeps a console program started by a program without one from opening a window. Only needed on Windows.
pub fn hide(command: &mut Command) {
    #[cfg(windows)]
    own_group(command);
    #[cfg(not(windows))]
    let _ = command;
}

#[cfg(windows)]
fn own_group(command: &mut Command) {
    std::os::windows::process::CommandExt::creation_flags(command, NO_WINDOW);
}

#[cfg(windows)]
fn kill_tree(id: u32) {
    let mut command = Command::new("taskkill");
    own_group(&mut command);
    let _ = command.args(["/T", "/F", "/PID", &id.to_string()]).output();
}

#[cfg(unix)]
fn own_group(command: &mut Command) {
    std::os::unix::process::CommandExt::process_group(command, 0);
}

#[cfg(unix)]
fn kill_tree(id: u32) {
    let _ = Command::new("kill").args(["-KILL", "--", &format!("-{id}")]).output();
}
