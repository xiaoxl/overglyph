//! 运行外部程序：可以取消，取消时连同它启动的程序一起结束。

use std::io::{self, Read as _};
use std::process::{Command, Stdio};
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

/// 运行到结束，返回是否成功和所有输出。
pub fn run(mut command: Command, cancel: &Cancel) -> Result<(bool, Vec<u8>), Failure> {
    own_group(&mut command);
    let (mut from, to) = io::pipe().map_err(Failure::Io)?;
    command.stdin(Stdio::null()).stdout(to.try_clone().map_err(Failure::Io)?).stderr(to);
    let mut child = {
        let mut state = cancel.0.lock().unwrap();
        if state.cancelled {
            return Err(Failure::Cancelled);
        }
        let child = command.spawn().map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => Failure::NotFound,
            _ => Failure::Io(e),
        })?;
        state.running = Some(child.id());
        child
    };
    // 我们手里的写端要关掉，否则永远读不完
    drop(command);
    let mut output = vec![];
    let read = from.read_to_end(&mut output);
    let mut state = cancel.0.lock().unwrap();
    state.running = None;
    let status = child.wait();
    if state.cancelled {
        return Err(Failure::Cancelled);
    }
    read.map_err(Failure::Io)?;
    Ok((status.map_err(Failure::Io)?.success(), output))
}

#[cfg(windows)]
const NO_WINDOW: u32 = 0x0800_0000;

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
