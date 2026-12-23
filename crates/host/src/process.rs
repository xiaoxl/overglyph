//! 运行外部程序：可以取消，取消时连同它启动的程序一起结束。

use std::collections::VecDeque;
use std::io::{self, BufRead as _, Read as _, Write as _};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};

/// 没能运行到结束。
#[derive(Debug)]
pub enum Failure {
    /// 没有装这个程序。
    NotFound,
    /// 被取消。
    Cancelled,
    /// 其他原因。
    Io(io::Error),
}

#[derive(Default)]
struct State {
    cancelled: bool,
    /// 正在运行、还没有回收的进程。
    running: Option<u32>,
}

/// 用来取消编译。
#[derive(Clone, Default)]
pub struct Cancel(Arc<Mutex<State>>);

impl Cancel {
    /// 已经取消了。
    pub fn cancelled(&self) -> bool {
        self.0.lock().unwrap().cancelled
    }

    /// 结束程序和它启动的所有程序。
    pub fn cancel(&self) {
        let mut state = self.0.lock().unwrap();
        state.cancelled = true;
        // 进程还没有回收，编号不会被别的程序占用
        if let Some(id) = state.running {
            kill_tree(id);
        }
    }
}

/// 分开的两种输出。
#[derive(Debug, Default)]
pub struct Output {
    /// 是否成功。
    pub ok: bool,
    /// 标准输出。
    pub out: Vec<u8>,
    /// 标准错误。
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

/// 所有输出都读完以后，等它结束。
fn finish(child: &mut Child, cancel: &Cancel) -> Result<bool, Failure> {
    let mut state = cancel.0.lock().unwrap();
    state.running = None;
    let status = child.wait();
    if state.cancelled { Err(Failure::Cancelled) } else { Ok(status.map_err(Failure::Io)?.success()) }
}

/// 把 `input` 交给程序，运行到结束，两种输出分开返回。
pub fn output(mut command: Command, input: &[u8], cancel: &Cancel) -> Result<Output, Failure> {
    own_group(&mut command);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = start(&mut command, cancel)?;
    let (mut stdin, mut stdout, mut stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let (mut out, mut err) = (vec![], vec![]);
    // 三边要同时进行，否则一边满了就会互相等
    let read = std::thread::scope(|scope| {
        scope.spawn(move || {
            // 程序不一定会读完，它自己会报告原因
            stdin.take().map(|mut stdin| stdin.write_all(input))
        });
        scope.spawn(|| stderr.as_mut().map(|stderr| stderr.read_to_end(&mut err)));
        stdout.as_mut().map(|stdout| stdout.read_to_end(&mut out)).transpose()
    });
    let ok = finish(&mut child, cancel)?;
    read.map_err(Failure::Io)?;
    Ok(Output { ok, out, err })
}

/// 运行一个常驻的程序，直到它结束或被取消。每说一行就调用 `each`。在 Windows 上，我们崩溃时它也会结束。
pub fn serve(mut command: Command, cancel: &Cancel, mut each: impl FnMut(&str)) -> Result<bool, Failure> {
    own_group(&mut command);
    let (from, to) = io::pipe().map_err(Failure::Io)?;
    command.stdin(Stdio::null()).stdout(to.try_clone().map_err(Failure::Io)?).stderr(to);
    let mut child = start(&mut command, cancel)?;
    #[cfg(windows)]
    let _tied = tie(&child);
    // 我们手里的写端要关掉，否则永远读不完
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

/// 已经启动、停在半路等着输入的程序。不要了就结束它。
pub struct Held {
    child: Child,
    stdin: Option<ChildStdin>,
    from: io::BufReader<io::PipeReader>,
    done: bool,
    #[cfg(windows)]
    _tied: Option<win32job::Job>,
}

#[cfg(windows)]
const NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
const BELOW_NORMAL: u32 = 0x0000_4000;

/// 启动程序，直到它说出 `mark`，然后让它等着。还没说就结束了，里面是它最后说的几行。
///
/// 它常常在用户打字时运行，所以优先级低一点，不跟界面抢处理器。
pub fn hold(mut command: Command, mark: &str, cancel: &Cancel) -> Result<Result<Held, String>, Failure> {
    own_group(&mut command);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, NO_WINDOW | BELOW_NORMAL);
    let (from, to) = io::pipe().map_err(Failure::Io)?;
    command.stdin(Stdio::piped()).stdout(to.try_clone().map_err(Failure::Io)?).stderr(to);
    let mut child = start(&mut command, cancel)?;
    #[cfg(unix)]
    if let Some(id) = rustix::process::Pid::from_raw(child.id().cast_signed()) {
        // 降不了也照样能用
        let _ = rustix::process::setpriority_process(Some(id), 10);
    }
    // 我们手里的写端要关掉，否则永远读不完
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
    // 以后由 `Held` 自己结束它
    state.running = None;
    if state.cancelled { Err(Failure::Cancelled) } else { Ok(Ok(held)) }
}

impl Held {
    /// 回一个空行让它继续，直到结束，返回是否成功和这以后的输出。
    pub fn go(mut self, cancel: &Cancel) -> Result<(bool, Vec<u8>), Failure> {
        {
            let mut state = cancel.0.lock().unwrap();
            if state.cancelled {
                return Err(Failure::Cancelled);
            }
            state.running = Some(self.child.id());
        }
        // 已经自己结束了的，下面会知道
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
            // 还没有回收，编号不会被别的程序占用
            kill_tree(self.child.id());
            let _ = self.child.wait();
        }
    }
}

/// 运行到结束，返回是否成功和所有输出。
pub fn run(mut command: Command, cancel: &Cancel) -> Result<(bool, Vec<u8>), Failure> {
    own_group(&mut command);
    let (mut from, to) = io::pipe().map_err(Failure::Io)?;
    command.stdin(Stdio::null()).stdout(to.try_clone().map_err(Failure::Io)?).stderr(to);
    let mut child = start(&mut command, cancel)?;
    // 我们手里的写端要关掉，否则永远读不完
    drop(command);
    let mut output = vec![];
    let read = from.read_to_end(&mut output);
    let ok = finish(&mut child, cancel)?;
    read.map_err(Failure::Io)?;
    Ok((ok, output))
}

#[cfg(windows)]

/// 返回的东西没了，程序和它启动的程序就一起结束；我们崩溃时由系统来收。
#[cfg(windows)]
fn tie(child: &Child) -> Option<win32job::Job> {
    use std::os::windows::io::AsRawHandle as _;
    let mut limits = win32job::ExtendedLimitInfo::new();
    limits.limit_kill_on_job_close();
    let job = win32job::Job::create_with_limit_info(&limits).ok()?;
    job.assign_process(child.as_raw_handle() as isize).ok()?;
    Some(job)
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
