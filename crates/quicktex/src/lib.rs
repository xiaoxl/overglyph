//! 加在 LaTeX 外面的一层，不改引擎，也不改宏包。
//!
//! 每次编译都要重新读一遍所有宏包，短的文档大半时间花在这里。所以让引擎提前读完导言区，做完 `\begin{document}`
//! 要做的事（读上一遍的 `.aux`，有的宏包这时才加载字体），停在正文前面等着；要编译时才让它读正文。
//!
//! 标签的编号和目录在唤醒引擎之前先算好（`numbers`），所以加了公式、小节以后，第一遍排出来的引用就是对的。
//!
//! 等着的引擎把所有东西写在输出文件夹里的 [`FOLDER`]，不碰上一次的结果。排完以后，新旧 `.aux` 一样，这一遍就是最终
//! 结果；不一样时先给出这一遍的 PDF，剩下的由 `latexmk` 补完。拿不准的时候一律当作不能用，回到正常编译。

mod numbers;
mod scan;

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use numbers::{Known, State};

use host::process::{self, Cancel, Failure, Held};

/// 等着的引擎用的文件夹，在输出文件夹里面。
pub const FOLDER: &str = "standby";

/// 导言区的副本；日志里会出现它的名字，行号和主文件的一样。不叫 `.tex`，在项目里查找时才不会找到它。引擎打开着它，所以不能直接用原来的文件：Windows 上会存不了盘。
pub const COPY: &str = "overglyph-standby.aux";

/// 唤醒之前写好的、变了的编号。
const NUMBERS: &str = "overglyph-numbers.aux";

/// 引擎说出这个，就是准备好了。
const MARK: &str = "OVERGLYPH-STANDBY-READY";

/// 等得再久就不用了：`\today` 可能已经不对。
const OLD: Duration = Duration::from_secs(3600);

/// 接在导言区和 `\begin{document}` 后面：等一行输入，然后读原来的文件，跳过 `\begin{document}` 和以前的部分。
/// 先读变了的编号。直接读原来的文件，报错的行号和 SyncTeX 才是对的。`\begin` 可能是导言区里别的环境，所以要一个个看。
const WAIT: &str = r"\scrollmode\immediate\write16{@MARK@}\read-1 to\OGa\nonstopmode
\csname @@input\expandafter\endcsname\detokenize{@NUMBERS@} %
\long\def\OGs#1\begin#2{\def\OGa{#2}\ifx\OGa\OGb\expandafter\OGd\else\expandafter\OGs\fi}%
\def\OGb{document}\def\OGd{\ignorespaces}%
\expandafter\expandafter\expandafter\OGs\csname @@input\expandafter\endcsname\detokenize{@MAIN@} %
";

/// 怎么编译一份文档。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipe {
    /// 引擎的程序，例如 `lualatex`。
    pub engine: String,
    /// 主文件。
    pub main: PathBuf,
    /// 输出文件夹的名字，在主文件旁边。
    pub out: String,
}

/// 读完宏包、等着正文的引擎。
pub struct Standby {
    held: Held,
    recipe: Recipe,
    /// 它读的导言区。
    preamble: Vec<u8>,
    /// 启动的时间，用来看读过的文件后来有没有改。
    started: SystemTime,
    since: Instant,
    /// 放进它的文件夹里的 `.aux` 这类文件，有的它已经读过了。
    given: HashMap<PathBuf, Vec<u8>>,
    /// 上一遍的编号。
    known: Known,
    /// 参考文献这类由别的程序处理的文件，变了就要用 `latexmk`。
    others: Vec<Source>,
}

/// 别的程序读过的文件，和它读的时候的样子。
#[derive(Debug, Clone, PartialEq)]
struct Source {
    name: String,
    /// 1970 年以来的秒数。
    time: f64,
    size: u64,
}

impl Source {
    fn same(&self, dir: &Path) -> bool {
        let found = fs::metadata(dir.join(&self.name)).ok();
        let time = found.as_ref().and_then(|found| found.modified().ok()?.duration_since(UNIX_EPOCH).ok());
        // 有的 Perl 只记到秒
        found.is_some_and(|found| found.len() == self.size)
            && time.is_some_and(|time| {
                let time = time.as_secs_f64();
                (time - self.time).abs() < 0.01 || self.time == time.floor()
            })
    }
}

/// 排出来的结果，已经放进输出文件夹。
#[derive(Debug)]
pub struct Made {
    /// 编号、引用、目录都和上一遍一样，不用再编译。
    pub settled: bool,
    /// 生成的 PDF。
    pub pdf: PathBuf,
    /// 日志文件。
    pub log: PathBuf,
}

/// `\begin{document}` 以前的部分；它不在这个文件里就是 `None`。
fn preamble(text: &[u8]) -> Option<&[u8]> {
    const BEGIN: &[u8] = b"\\begin{document}";
    let mut start = 0;
    for line in text.split_inclusive(|b| *b == b'\n') {
        let comment = (0..line.len()).find(|&i| line[i] == b'%' && (i == 0 || line[i - 1] != b'\\'));
        let code = &line[..comment.unwrap_or(line.len())];
        if let Some(at) = code.windows(BEGIN.len()).position(|w| w == BEGIN) {
            return Some(&text[..start + at]);
        }
        start += line.len();
    }
    None
}

/// 编译的结果，或者只跟某一次运行有关。其余的是下一遍要读的。
fn is_product(name: &str) -> bool {
    name == COPY
        || name == NUMBERS
        || [".pdf", ".log", ".synctex.gz", ".synctex", ".synctex(busy)", ".fls", ".fdb_latexmk", ".blg", ".xdv"]
            .iter()
            .any(|end| name.ends_with(end))
}

/// `dir` 里下一遍要读的文件，路径是相对的。
fn carried(dir: &Path) -> io::Result<HashMap<PathBuf, Vec<u8>>> {
    let (mut found, mut next) = (HashMap::new(), vec![PathBuf::new()]);
    while let Some(folder) = next.pop() {
        for entry in fs::read_dir(dir.join(&folder))? {
            let entry = entry?;
            let path = folder.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                if path != Path::new(FOLDER) {
                    next.push(path);
                }
            } else if !is_product(&entry.file_name().to_string_lossy()) {
                found.insert(path, fs::read(entry.path())?);
            }
        }
    }
    Ok(found)
}

fn put(dir: &Path, name: &Path, bytes: &[u8]) -> io::Result<()> {
    let path = dir.join(name);
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    fs::write(path, bytes)
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

/// `latexmk` 记下来的、不是引擎自己读的文件，例如 `.bib`。没有记录就是 `None`。
fn others(record: &str, engine: &str, out: &str) -> Option<Vec<Source>> {
    let quoted = |line: &str| Some(line.split_once('"')?.1.split_once('"')?.0.to_owned());
    let (mut found, mut outside, mut any) = (vec![], false, false);
    for line in record.lines() {
        if line.starts_with('[') {
            any = true;
            // latexmk 把 pdfLaTeX 那一步叫作 pdflatex，XeLaTeX 的叫 xelatex
            outside = quoted(line)? != engine;
        } else if outside && line.starts_with("  \"") {
            let name = quoted(line)?;
            let inside = name.trim_start_matches("./").starts_with(&format!("{out}/"));
            if !inside && !line.trim_end().ends_with(')') {
                let mut rest = line.trim_start()[name.len() + 2..].split_whitespace();
                found.push(Source { time: rest.next()?.parse().ok()?, size: rest.next()?.parse().ok()?, name });
            }
        }
    }
    any.then_some(found)
}

impl Standby {
    /// 启动引擎，读完导言区后返回。要在正常编译成功以后调用。不适合这样做的文档返回 `None`。
    pub fn prepare(recipe: &Recipe, cancel: &Cancel) -> Result<Option<Self>, Failure> {
        let (Some(dir), Some(name)) = (recipe.main.parent(), recipe.main.file_name().and_then(|n| n.to_str())) else {
            return Ok(None);
        };
        let Some(job) = name.strip_suffix(".tex") else { return Ok(None) };
        let text = fs::read(&recipe.main).map_err(Failure::Io)?;
        let Some(preamble) = preamble(&text) else { return Ok(None) };
        // 引号和 % 放不进文件名的写法里；subfiles 的导言区在别的主文件里
        if name.contains(['"', '%', '{', '}', '#', '\\', '~']) || preamble.windows(10).any(|w| w == b"{subfiles}") {
            return Ok(None);
        }
        let out = dir.join(&recipe.out);
        let record = out.join(format!("{job}.fdb_latexmk"));
        let files = |record: &[u8]| others(&String::from_utf8_lossy(record), &recipe.engine, &recipe.out);
        // 上一次是我们排的，就没有记录，用留下来的那一份
        let kept = out.join(FOLDER).join("sources");
        let record = match fs::read(&record) {
            Ok(record) => record,
            Err(_) => match fs::read(&kept) {
                Ok(record) => record,
                Err(_) => return Ok(None),
            },
        };
        let Some(others) = files(&record) else { return Ok(None) };

        let own = out.join(FOLDER);
        match fs::remove_dir_all(&own) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(Failure::Io(e)),
            _ => {}
        }
        let given = carried(&out).map_err(Failure::Io)?;
        fs::create_dir_all(&own).map_err(Failure::Io)?;
        for (name, bytes) in &given {
            put(&own, name, bytes).map_err(Failure::Io)?;
        }
        fs::write(&kept, &record).map_err(Failure::Io)?;
        let mut copy = preamble.to_vec();
        copy.extend(b"\\begin{document}\n");
        let folder = format!("{}/{FOLDER}", recipe.out);
        let wait = WAIT.replace("@MARK@", MARK).replace("@NUMBERS@", &format!("{folder}/{NUMBERS}"));
        copy.extend(wait.replace("@MAIN@", &format!("\"{name}\"")).bytes());
        fs::write(own.join(COPY), copy).map_err(Failure::Io)?;
        let known = Known::new(&recipe.main, job, &given);

        let mut command = Command::new(&recipe.engine);
        command
            .args(["-recorder", "-synctex=1", "-interaction=nonstopmode", "-file-line-error"])
            .args([format!("-jobname={job}"), format!("-output-directory={folder}"), format!("{folder}/{COPY}")])
            .current_dir(dir)
            .env("max_print_line", "2000");
        let (started, since) = (SystemTime::now(), Instant::now());
        let held = process::hold(command, MARK, cancel)?;
        let (recipe, preamble) = (recipe.clone(), preamble.to_vec());
        Ok(held.map(|held| Self { held, recipe, preamble, started, since, given, known, others }))
    }

    /// 还能用来编译这份文档。
    pub fn fits(&self, recipe: &Recipe) -> bool {
        self.recipe == *recipe
            && self.since.elapsed() < OLD
            && fs::read(&recipe.main).is_ok_and(|text| preamble(&text) == Some(&self.preamble))
            // 编号已经是别的了，它读的是旧的
            && carried(&self.recipe.main.with_file_name(&self.recipe.out)).is_ok_and(|now| now == self.given)
            && self.others.iter().all(|source| recipe.main.parent().is_some_and(|dir| source.same(dir)))
    }

    /// 排正文，要先用 [`fits`](Self::fits) 看过。`None`：出错了，或者结果不可靠，要正常编译。
    pub fn finish(self, cancel: &Cancel) -> Result<Option<Made>, Failure> {
        let Self { held, recipe, started, given, known, .. } = self;
        let dir = recipe.main.parent().unwrap_or(Path::new(""));
        let (out, own) = (dir.join(&recipe.out), dir.join(&recipe.out).join(FOLDER));
        let main = recipe.main.with_extension("");
        let job = main.file_name().unwrap_or_default().to_string_lossy();
        let guess = known.guess(&recipe.main);
        fs::write(own.join(NUMBERS), &guess.changes).map_err(Failure::Io)?;
        let toc = PathBuf::from(format!("{job}.toc"));
        // 引擎已经打开来写的，不能动
        let toc_given = given.get(&toc).filter(|old| fs::read(own.join(&toc)).is_ok_and(|now| now == **old));
        let toc_guess = guess.contents.filter(|_| toc_given.is_some());
        if let Some(contents) = &toc_guess {
            fs::write(own.join(&toc), contents).map_err(Failure::Io)?;
        }
        if !held.go(cancel)?.0 {
            return Ok(None);
        }
        let made = |end: &str| own.join(format!("{job}.{end}"));
        let inputs = fs::read(made("fls")).map_err(Failure::Io)?;
        if !made("pdf").is_file() || stale(&String::from_utf8_lossy(&inputs), dir, &recipe.main, started) {
            return Ok(None);
        }

        let mut after = carried(&own).map_err(Failure::Io)?;
        after.remove(Path::new("sources"));
        let changed: Vec<_> = after.iter().filter(|(name, bytes)| given.get(*name) != Some(bytes)).collect();
        // latexmk 不知道有这一遍，会以为以前的结果还是新的；没有记录它才会从头检查
        match fs::remove_file(out.join(format!("{job}.fdb_latexmk"))) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(Failure::Io(e)),
            _ => {}
        }
        for (name, bytes) in &changed {
            put(&out, name, bytes).map_err(Failure::Io)?;
        }
        for end in ["synctex.gz", "log", "pdf"] {
            fs::rename(made(end), out.join(format!("{job}.{end}"))).map_err(Failure::Io)?;
        }
        let place = |end: &str| out.join(format!("{job}.{end}"));
        // .aux 看的是意思：多引用一次同一篇文献，或者编号跟我们算的一样，都不用再编译
        let same = |name: &Path, bytes: &Vec<u8>| match &toc_guess {
            _ if name.extension().is_some_and(|x| x == "aux") => true,
            Some(contents) if name == toc => bytes == contents,
            _ => given.get(name) == Some(bytes),
        };
        let settled = after.iter().all(|(name, bytes)| same(name, bytes)) && State::read(&job, &after) == guess.state;
        Ok(Some(Made { settled, pdf: place("pdf"), log: place("log") }))
    }
}

/// 正文以前读过的文件，在引擎启动以后改过。
fn stale(record: &str, dir: &Path, main: &Path, started: SystemTime) -> bool {
    let plain = |path: PathBuf| path.components().filter(|c| *c != Component::CurDir).collect::<PathBuf>();
    let main = plain(main.to_owned());
    let own = dir.join("");
    let inputs = record.lines().filter_map(|line| line.strip_prefix("INPUT ")).map(|name| plain(dir.join(name)));
    let mut reached = false;
    let early = inputs.take_while(|path| {
        reached = *path == main;
        !reached
    });
    // 自己写的文件（导言区的副本、.aux）当然是新的
    let changed = early
        .filter(|path| !path.strip_prefix(&own).is_ok_and(|rest| rest.components().any(|c| c.as_os_str() == FOLDER)))
        .any(|path| modified(&path).is_some_and(|time| time > started));
    changed || !reached
}

#[cfg(test)]
mod tests {
    use super::{Source, others, preamble};

    #[test]
    fn finds_the_preamble() {
        let text = b"\\documentclass{a}\n% \\begin{document}\n50\\% \\begin{document}x";
        assert_eq!(preamble(text), Some(&text[..text.len() - 17]));
        assert_eq!(preamble(b"\\input{setup}\n"), None);
    }

    #[test]
    fn finds_what_other_programs_read() {
        let record = "# Fdb version 4\n[\"bibtex out/a\"] 1 \"out/a.aux\"\n  \"./refs.bib\" 1 2 abc \"\"\n  \
            \"out/a.aux\" 1 2 abc \"lualatex\"\n  (generated)\n  \"out/a.bbl\"\n[\"lualatex\"] 1 \"a.tex\"\n  \
            \"a.tex\" 1 2 abc \"\"\n";
        assert_eq!(
            others(record, "lualatex", "out"),
            Some(vec![Source { name: "./refs.bib".to_owned(), time: 1., size: 2 }])
        );
        assert_eq!(others("", "lualatex", "out"), None);
    }
}
