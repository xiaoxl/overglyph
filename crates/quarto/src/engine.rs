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

use crate::cells::Record;
use crate::{Pending, Tool};

/// 替身靠它们找到我们，以及真的引擎。
const ADDRESS: &str = "OVERGLYPH_TEX";
const REAL_PATH: &str = "OVERGLYPH_TEX_PATH";

const ENGINES: [(&str, Engine); 3] =
    [("lualatex", Engine::LuaLatex), ("xelatex", Engine::XeLatex), ("pdflatex", Engine::PdfLatex)];

/// 我们的回答：排好了；不用排了，这次渲染已经没有用。别的都是请用真的引擎。
const DONE: &str = "done";
const STOP: &str = "stop";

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
    match if engine { ask(&address, &name, &args) } else { None }.as_deref() {
        Some(DONE) => return Some(0),
        Some(STOP) => return Some(1),
        _ => {}
    }
    let Some(real) = find(&name, &path) else { return Some(1) };
    let real = Command::new(real).args(&args).env("PATH", path).env_remove(ADDRESS).env_remove(REAL_PATH).status();
    Some(real.ok().and_then(|status| status.code()).unwrap_or(1))
}

/// 真的程序在哪里。Windows 上的 `tlmgr` 是一个 `.bat`。
pub(crate) fn find(name: &str, path: &OsStr) -> Option<PathBuf> {
    let ends: &[&str] = if cfg!(windows) { &[".exe", ".bat", ".cmd"] } else { &[""] };
    let folders: Vec<_> = env::split_paths(path).collect();
    let files = folders.iter().flat_map(|folder| ends.iter().map(move |end| folder.join(format!("{name}{end}"))));
    files.into_iter().find(|file| file.is_file())
}

/// 请 Overglyph 来排。它退出了，连接也就断了。
fn ask(address: &str, name: &str, args: &[OsString]) -> Option<String> {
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
    Some(answer)
}

/// 替身问的。
struct Request {
    engine: Engine,
    main: PathBuf,
}

impl Request {
    /// 有我们不懂的选项，就不接。
    fn read(text: &str, key: &str) -> Option<Self> {
        Self::find(text, key, |option| HARMLESS.contains(&option))
    }

    fn find(text: &str, key: &str, knows: impl Fn(&str) -> bool) -> Option<Self> {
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
        (plain && options.iter().all(|option| knows(option))).then(|| Self { engine, main: folder.join(file) })
    }
}

/// 看到的 `.tex`，和 Quarto 要用的引擎。
pub(crate) type Capture = Option<(Engine, Vec<u8>)>;

/// 排 Quarto 生成的 `.tex`。同一份文档一直用同一个，引擎才能提前准备好。
pub struct Typesetter {
    /// 有 [`stand_in`] 的程序。
    program: PathBuf,
    /// 它的替身在这里。
    folder: PathBuf,
    pub(crate) session: Option<Session>,
    /// 上次排好的 `.tex`。Quarto 会连着排几遍，内容没变就不用再排。
    pub(crate) last: Option<(PathBuf, Vec<u8>)>,
    /// 这次没有运行代码，用的是以前的记录。
    pub(crate) record: Option<Record>,
    /// 只想看 Quarto 生成的 `.tex`，不用排。
    pub(crate) capture: Option<Capture>,
    /// 这份文档（文件、格式、设置）换文字的办法可不可靠。
    pub(crate) proven: Option<((PathBuf, String, String), bool)>,
    /// 正在渲染的文档的 `.tex`，照用户打开时的写法。
    pub(crate) tex: PathBuf,
    /// 上次渲染用的是哪一代。
    pub(crate) tool: Option<Tool>,
    /// 上次没存盘时排的：编辑器里的样子，和得到的 `.tex`。
    pub(crate) written: Option<(String, Vec<u8>)>,
    /// 记录用不上，这次渲染不算。
    pub(crate) broken: bool,
    /// 刚运行过代码，还没有记下来。
    pub(crate) pending: Option<Pending>,
    /// 缺的宏包，已经请 Quarto 装过。
    pub(crate) missing: Option<String>,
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
        Ok(Self {
            program: program.to_owned(),
            folder,
            session: None,
            last: None,
            record: None,
            capture: None,
            proven: None,
            tex: PathBuf::new(),
            tool: None,
            written: None,
            broken: false,
            pending: None,
            missing: None,
            full: false,
            why: None,
        })
    }

    /// 提前要准备的都准备好了，给测试和测速度用。
    pub fn settle(&self) {
        self.session.iter().for_each(Session::settle);
    }

    /// 排这一份，把结果放在 `.tex` 旁边。做不好就是 `false`，由真的引擎来。
    fn typeset(&mut self, request: Request, cancel: &Cancel) -> Option<()> {
        let Request { engine, main } = request;
        // 替身说的是真正的位置，可能经过了链接，或者 Windows 的短名字；同一份文档只能有一种写法
        let main = if same_place(&main, &self.tex) { self.tex.clone() } else { main };
        let job = job(&main, Some(engine))?;
        let made = fs::read(&main).ok()?;
        let mut text = steady(made.clone());
        if text != made {
            fs::write(&main, &text).ok()?;
        }
        let put = || {
            for end in ["pdf", "log", "synctex.gz"] {
                let made = job.folder().join(main.file_name()?).with_extension(end);
                if let Err(e) = place(&made, &main.with_extension(end))
                    && (end != "synctex.gz" || e.kind() != io::ErrorKind::NotFound)
                {
                    return None;
                }
            }
            Some(())
        };
        if self.last.as_ref().is_some_and(|(last, same)| *last == main && *same == text) {
            return put();
        }
        self.last = None;
        if let Some(record) = &self.record {
            let whole = std::str::from_utf8(&text).ok().and_then(|tex| record.complete(tex));
            self.broken = whole.is_none();
            text = whole?.into_bytes();
            fs::write(&main, &text).ok()?;
        }
        fs::create_dir_all(job.folder()).ok()?;
        let session = self.session.take().filter(|session| *session.job() == job);
        let mut session = session.unwrap_or_else(|| Session::resume(job.clone()));
        let mut made = None;
        let mode = if self.full { Mode::Full } else { Mode::Quick };
        let built = session.build(mode, true, cancel, &mut |output| made = Some(output));
        self.session = Some(session);
        built.ok()?;
        let output = made.filter(|output| output.ok && output.last && output.pdf.is_some())?;
        put()?;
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
        self.broken = false;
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
            let real = find(name, path);
            // Windows 上的 `tlmgr` 是 `.bat`，q2 也只认这个名字
            if let Some(end) = real.as_ref().and_then(|real| real.extension()).filter(|end| *end != "exe") {
                let script = self.folder.join(name).with_extension(end);
                if cfg!(windows) && !script.exists() {
                    fs::write(script, format!("@\"%~dp0{name}.exe\" %*\r\n"))?;
                }
            }
            match (real.is_some(), to.exists()) {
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
        if let Some(capture) = &mut self.capture {
            if let Some(request) = Request::find(&text, key, |_| true) {
                *capture = fs::read(&request.main).ok().map(|tex| (request.engine, steady(tex)));
                // 不排，这次渲染到此为止
                stream.write_all(STOP.as_bytes())?;
            }
            return Ok(());
        }
        let Some(request) = Request::read(&text, key) else { return Ok(()) };
        if self.typeset(request, cancel).is_some() {
            stream.write_all(DONE.as_bytes())?;
        } else if self.broken {
            stream.write_all(STOP.as_bytes())?;
        }
        Ok(())
    }
}

/// 怎么排 Quarto 写出来的这个 `.tex`。输出放在 `.quarto` 里，不和项目自己的输出文件夹撞上。
pub(crate) fn job(tex: &Path, engine: Option<Engine>) -> Option<Job> {
    let out = format!(".quarto/overglyph/{}", tex.file_stem()?.to_str()?);
    Some(Job { out, ..Job::new(tex.to_owned(), engine) })
}

/// 放一份新的。Windows 上复制的文件还是原来的时间，看起来就不是刚生成的。
pub(crate) fn place(from: &Path, to: &Path) -> io::Result<()> {
    fs::write(to, fs::read(from)?)
}

fn same_place(one: &Path, other: &Path) -> bool {
    let real = |path: &Path| path.parent().and_then(|folder| folder.canonicalize().ok());
    one.file_name() == other.file_name() && real(one).is_some_and(|folder| real(other) == Some(folder))
}

/// q2 每次写定理声明的次序都不一样，导言区就像是改过的。排成固定的次序，它们互相没有关系。
fn steady(tex: Vec<u8>) -> Vec<u8> {
    let Ok(text) = std::str::from_utf8(&tex) else { return tex };
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    // 跟别的定理共用编号的，次序有关系
    let alone = |line: &str| {
        line.starts_with("\\newtheorem{") && line.split_once('}').is_some_and(|(_, rest)| rest.starts_with('{'))
    };
    let pair = |at: usize| {
        lines.get(at).is_some_and(|line| line.starts_with("\\theoremstyle{"))
            && lines.get(at + 1).is_some_and(|line| alone(line))
    };
    let (mut all, mut at) = (String::with_capacity(text.len()), 0);
    while at < lines.len() {
        let count = (at..).step_by(2).take_while(|at| pair(*at)).count();
        if count == 0 {
            all += lines[at];
            at += 1;
            continue;
        }
        let mut pairs: Vec<_> = lines[at..at + count * 2].chunks(2).map(|pair| pair.concat()).collect();
        pairs.sort();
        all.extend(pairs);
        at += count * 2;
    }
    all.into_bytes()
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
    use overglyph_tex::log::{Level, Problem};

    use super::*;

    #[test]
    fn placed_files_are_new() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("a"), dir.path().join("b"));
        fs::write(&from, "1").unwrap();
        let old = SystemTime::now() - Duration::from_secs(1000);
        fs::File::options().write(true).open(&from).unwrap().set_modified(old).unwrap();
        place(&from, &to).unwrap();
        assert!(fs::metadata(to).unwrap().modified().unwrap() > old + Duration::from_secs(500));
    }

    #[test]
    fn theorems_come_in_one_order() {
        let plain = "\\theoremstyle{plain}\n\\newtheorem{theorem}{Theorem}[section]\n";
        let other = "\\theoremstyle{definition}\n\\newtheorem{definition}{Definition}[section]\n";
        let shared = "\\theoremstyle{plain}\n\\newtheorem{lemma}[theorem]{Lemma}\n";
        let tex = |one: &str, two: &str| format!("a\n{one}{two}b\n").into_bytes();
        assert_eq!(steady(tex(plain, other)), tex(other, plain));
        assert_eq!(steady(tex(other, plain)), tex(other, plain));
        assert_eq!(steady(tex(plain, shared)), tex(plain, shared));
    }

    #[test]
    fn lets_quarto_install_what_is_missing_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut typesetter = Typesetter::new(&env::current_exe().unwrap(), dir.path()).unwrap();
        let mut ask = |message: &str| {
            let message = message.to_owned();
            typesetter.should_install(false, &[Problem { level: Level::Error, message, file: None, line: None }])
        };
        let missing = |file: &str| format!("missing packages (automatic installation disabled).\nMissing: {file}");
        assert!(!ask("something else"));
        assert!(ask(&missing("a.sty")));
        assert!(!ask(&missing("a.sty")), "装不上，不再试");
        assert!(ask(&missing("b.sty")));
    }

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
