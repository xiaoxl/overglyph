//! 让 Quarto 用我们等着的引擎，不用改 Quarto。
//!
//! Quarto 做 PDF 时，在文档的文件夹里按名字启动 `lualatex` 这样的程序。我们在 `PATH` 最前面放一个同名的替身，
//! 其实就是 Overglyph 自己：它把要排的 `.tex` 告诉正在运行的 Overglyph，由 [`Session`] 编译，
//! 再把 PDF 和日志放回 Quarto 要的位置。Quarto 的其他步骤都照旧。
//!
//! 有任何不确定的，替身就改为运行真的引擎，Quarto 不会发现有什么不同。

use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};
use std::{env, fs, thread};

use host::process::Cancel;
use host::tools;
use overglyph_tex::quicktex::{Engine, Job, Mode, Session, Why};

/// 替身靠它们找到我们，以及真的引擎。
const ADDRESS: &str = "OVERGLYPH_TEX";
const REAL_PATH: &str = "OVERGLYPH_TEX_PATH";

const ENGINES: [(&str, Engine); 3] =
    [("lualatex", Engine::LuaLatex), ("xelatex", Engine::XeLatex), ("pdflatex", Engine::PdfLatex)];

/// q2 只在 `tlmgr` 旁边找引擎，所以它们也要有替身。我们不插手，原样交给真的程序。
const COMPANIONS: [&str; 11] = [
    "tlmgr",
    "kpsewhich",
    "biber",
    "bibtex",
    "bibtex8",
    "makeindex",
    "fmtutil",
    "fmtutil-sys",
    "updmap",
    "updmap-sys",
    "mktexlsr",
];

/// 这些选项不影响结果，或者我们本来就会加。有别的，就交给真的引擎。
const HARMLESS: [&str; 5] =
    ["-halt-on-error", "-file-line-error", "-synctex=1", "-interaction=batchmode", "-interaction=nonstopmode"];

/// 正在运行的程序一开始就调用过 [`stand_in`]。别的程序（例如测试）当不了替身。
static READY: OnceLock<()> = OnceLock::new();

/// 程序是不是作为替身启动的。是的话做完了事，返回退出码；程序一开始就要调用。
pub fn stand_in() -> Option<i32> {
    let mut args = env::args_os();
    let name = args.next().map(PathBuf::from)?;
    let name = name.file_stem()?.to_str()?.to_lowercase();
    let engine = ENGINES.iter().any(|(engine, _)| *engine == name);
    if !engine && !COMPANIONS.contains(&name.as_str()) {
        let _ = READY.set(());
        return None;
    }
    // 没有说找谁，也不能打开窗口
    let (Some(address), Some(path)) = (env::var(ADDRESS).ok(), env::var_os(REAL_PATH)) else { return Some(1) };
    let args: Vec<OsString> = args.collect();
    if engine && ask(&address, &name, &args).unwrap_or(false) {
        return Some(0);
    }
    let Some(real) = find(&name, &path) else { return Some(1) };
    let real = Command::new(real).args(&args).env("PATH", path).env_remove(ADDRESS).env_remove(REAL_PATH).status();
    Some(real.ok().and_then(|status| status.code()).unwrap_or(1))
}

/// 真的程序在哪里。Windows 上的 `tlmgr` 是一个 `.bat`。
fn find(name: &str, path: &OsStr) -> Option<PathBuf> {
    let ends: &[&str] = if cfg!(windows) { &[".exe", ".bat", ".cmd"] } else { &[""] };
    let folders: Vec<_> = env::split_paths(path).collect();
    let files = folders.iter().flat_map(|folder| ends.iter().map(move |end| folder.join(format!("{name}{end}"))));
    files.into_iter().find(|file| file.is_file())
}

/// 请 Overglyph 来排。它退出了，连接也就断了。
fn ask(address: &str, name: &str, args: &[OsString]) -> Option<bool> {
    let (port, key) = address.split_once(' ')?;
    let folder = env::current_dir().ok()?;
    let mut words = vec![key, name, folder.to_str()?];
    for arg in args {
        words.push(arg.to_str()?);
    }
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port.parse().ok()?)).ok()?;
    stream.write_all(words.join("\0").as_bytes()).ok()?;
    stream.shutdown(Shutdown::Write).ok()?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).ok()?;
    Some(answer == "done")
}

/// 替身问的。
struct Request {
    engine: Engine,
    main: PathBuf,
}

impl Request {
    fn read(text: &str, key: &str) -> Option<Self> {
        let mut words = text.split('\0');
        if words.next()? != key {
            return None;
        }
        let name = words.next()?;
        let engine = ENGINES.iter().find(|(engine, _)| *engine == name)?.1;
        let folder = Path::new(words.next()?);
        let (options, files): (Vec<_>, Vec<_>) = words.partition(|word| word.starts_with('-'));
        let [file] = files[..] else { return None };
        let plain = Path::new(file).file_name().is_some_and(|name| name == Path::new(file)) && file.ends_with(".tex");
        (plain && options.iter().all(|option| HARMLESS.contains(option)))
            .then(|| Self { engine, main: folder.join(file) })
    }
}

/// 排 Quarto 生成的 `.tex`。同一份文档一直用同一个，引擎才能提前准备好。
pub struct Typesetter {
    /// 有 [`stand_in`] 的程序。
    program: PathBuf,
    /// 它的替身在这里。
    folder: PathBuf,
    session: Option<Session>,
    /// 上次排好的 `.tex`。Quarto 会连着排几遍，内容没变就不用再排。
    last: Option<(PathBuf, Vec<u8>)>,
    /// 总是完整地编译。
    pub full: bool,
    /// 为什么完整地编译；`None` 时最近一次用的是等着的引擎。
    pub why: Option<Why>,
}

impl Typesetter {
    /// 用正在运行的程序作替身；不行就是 `None`，Quarto 照平常排。
    pub fn of_this_program(cache: &Path) -> Option<Self> {
        READY.get()?;
        Self::new(&env::current_exe().ok()?, cache).ok()
    }

    /// `program` 是一开始就调用了 [`stand_in`] 的程序，`cache` 里放它的替身。
    pub fn new(program: &Path, cache: &Path) -> io::Result<Self> {
        let made = fs::metadata(program)?.modified()?.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
        // 程序更新以后，替身也要换新的
        let folder = cache.join(format!("engines-{}", made.as_millis()));
        fs::create_dir_all(&folder)?;
        for old in fs::read_dir(cache)?.flatten().map(|entry| entry.path()) {
            let ours = old.file_name().is_some_and(|name| name.to_string_lossy().starts_with("engines-"));
            if ours && old != folder {
                // 正在用的删不掉，下次再说
                let _ = fs::remove_dir_all(old);
            }
        }
        Ok(Self { program: program.to_owned(), folder, session: None, last: None, full: false, why: None })
    }

    /// 提前要准备的都准备好了，给测试和测速度用。
    pub fn settle(&self) {
        self.session.iter().for_each(Session::settle);
    }

    /// 排这一份，把结果放在 `.tex` 旁边。做不好就是 `false`，由真的引擎来。
    fn typeset(&mut self, request: Request, cancel: &Cancel) -> Option<()> {
        let Request { engine, main } = request;
        let text = fs::read(&main).ok()?;
        if self.last.as_ref().is_some_and(|(last, same)| *last == main && *same == text) {
            return Some(());
        }
        self.last = None;
        let stem = main.file_stem()?.to_str()?;
        let job = Job { out: format!(".quarto/overglyph/{stem}"), ..Job::new(main.clone(), Some(engine)) };
        fs::create_dir_all(job.folder()).ok()?;
        let session = self.session.take().filter(|session| *session.job() == job);
        let mut session = session.unwrap_or_else(|| Session::resume(job));
        let mut made = None;
        let mode = if self.full { Mode::Full } else { Mode::Quick };
        let built = session.build(mode, true, cancel, &mut |output| made = Some(output));
        self.session = Some(session);
        built.ok()?;
        let output = made.filter(|output| output.ok && output.last)?;
        let pdf = output.pdf?;
        for (from, end) in [(Some(&pdf), "pdf"), (output.log.as_ref(), "log")] {
            fs::copy(from?, main.with_extension(end)).ok()?;
        }
        let _ = fs::copy(pdf.with_extension("synctex.gz"), main.with_extension("synctex.gz"));
        self.why = output.why;
        self.last = Some((main, text));
        Some(())
    }

    /// 让 `command` 启动的程序用替身，运行 `work` 直到它结束。准备不好替身，就照平常运行。
    pub(crate) fn serve<T: Send>(
        &mut self,
        mut command: Command,
        cancel: &Cancel,
        work: impl FnOnce(Command) -> T + Send,
    ) -> T {
        self.last = None;
        self.why = None;
        let key = key();
        let Ok(listener) = self.listen(&mut command, &key) else { return work(command) };
        thread::scope(|scope| {
            let work = scope.spawn(move || work(command));
            while !work.is_finished() {
                match listener.accept() {
                    Ok((stream, _)) => {
                        // 说不通就断开，替身会自己想办法
                        let _ = self.answer(stream, &key, cancel);
                    }
                    Err(_) => thread::sleep(Duration::from_millis(5)),
                }
            }
            work.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        })
    }

    /// 本机有的程序才放替身。
    fn arrange(&self, path: &OsStr) -> io::Result<()> {
        for name in ENGINES.iter().map(|(name, _)| *name).chain(COMPANIONS) {
            let to = self.folder.join(format!("{name}{}", env::consts::EXE_SUFFIX));
            match (find(name, path).is_some(), to.exists()) {
                // 别的窗口可能同时在放
                (true, false) => link(&self.program, &to).or_else(|e| if to.exists() { Ok(()) } else { Err(e) })?,
                (false, true) => fs::remove_file(&to)?,
                _ => {}
            }
        }
        Ok(())
    }

    /// 等替身来问，并告诉 `command` 它们在哪里。
    fn listen(&self, command: &mut Command, key: &str) -> io::Result<TcpListener> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let set = command.get_envs().find(|(name, _)| name.eq_ignore_ascii_case("PATH"));
        let path = set.and_then(|(_, path)| path).map(OsString::from).or_else(tools::path);
        let path = path.or_else(|| env::var_os("PATH")).unwrap_or_default();
        self.arrange(&path)?;
        let all = env::join_paths([self.folder.clone()].into_iter().chain(env::split_paths(&path)));
        let (all, port) = (all.map_err(io::Error::other)?, listener.local_addr()?.port());
        command.env("PATH", all).env(REAL_PATH, path).env(ADDRESS, format!("{port} {key}"));
        Ok(listener)
    }

    fn answer(&mut self, mut stream: TcpStream, key: &str, cancel: &Cancel) -> io::Result<()> {
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        let mut text = String::new();
        (&mut stream).take(1 << 20).read_to_string(&mut text)?;
        if let Some(request) = Request::read(&text, key)
            && self.typeset(request, cancel).is_some()
        {
            stream.write_all(b"done")?;
        }
        Ok(())
    }
}

/// 别的程序猜不到的一串字，免得它们来找我们编译。
fn key() -> String {
    use std::hash::{BuildHasher, RandomState};
    // 每个 RandomState 的种子都来自系统的随机数
    (0..2).map(|i| format!("{:016x}", RandomState::new().hash_one(i))).collect()
}

#[cfg(unix)]
fn link(from: &Path, to: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(from, to)
}

#[cfg(not(unix))]
fn link(from: &Path, to: &Path) -> io::Result<()> {
    // 不在同一个盘上就只能复制
    fs::hard_link(from, to).or_else(|_| fs::copy(from, to).map(|_| ()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_quarto_asks() {
        let read = |words: &[&str]| Request::read(&words.join("\0"), "k").map(|r| (r.engine, r.main));
        let folder = if cfg!(windows) { "C:\\d" } else { "/d" };
        let good = Some((Engine::LuaLatex, Path::new(folder).join("a b.tex")));
        assert_eq!(read(&["k", "lualatex", folder, "-halt-on-error", "-interaction=batchmode", "a b.tex"]), good);
        assert_eq!(read(&["x", "lualatex", folder, "a.tex"]), None, "口令不对");
        assert_eq!(read(&["k", "lualatex", folder, "-shell-escape", "a.tex"]), None);
        assert_eq!(read(&["k", "lualatex", folder, "../a.tex"]), None);
        assert_eq!(read(&["k", "lualatex", folder, "--version"]), None);
        assert_ne!(key(), key());
    }
}
