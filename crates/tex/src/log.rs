//! 从 LaTeX 日志里找出错误和警告。

use std::path::{Path, PathBuf};

/// 严重程度。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// 错误。
    Error,
    /// 警告。
    Warning,
    /// 排版上的小问题，例如一行太长。
    Layout,
}

/// 一个问题。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// 严重程度。
    pub level: Level,
    /// 说明。
    pub message: String,
    /// 在哪个文件。
    pub file: Option<PathBuf>,
    /// 第几行，从 1 开始。
    pub line: Option<usize>,
}

/// 解析日志，错误排在前面。`main` 是主文件，日志里的相对路径从它所在的文件夹算起。
pub fn parse(log: &str, main: &Path) -> Vec<Problem> {
    let dir = main.parent().unwrap_or(Path::new(""));
    let lines: Vec<&str> = log.lines().collect();
    let mut found: Vec<Problem> = vec![];
    let mut files = Files::default();
    let mut add = |level, message: String, file: Option<&str>, line| {
        let file = Some(file.map_or_else(|| main.to_owned(), |f| crate::tidy(dir, f)));
        let problem = Problem { level, message, file, line };
        if !found.contains(&problem) {
            found.push(problem);
        }
    };
    let mut at = 0;
    while let Some(line) = lines.get(at) {
        at += 1;
        if let Some((file, number, message)) = located(line) {
            let (context, _) = context(&lines[at..]);
            if !message.starts_with("==>") {
                add(Level::Error, join(message, context), Some(file), Some(number));
            }
        } else if let Some(message) = line.strip_prefix("! ") {
            let (context, number) = context(&lines[at..]);
            if !message.trim_start().starts_with("==>") {
                add(Level::Error, join(message, context), files.current(), number);
            }
        } else if is_warning(line) {
            let mut message = line.trim().to_owned();
            // 太长的警告会折行，到空行为止；宏包的每行前面有宏包名
            while let Some(next) =
                lines.get(at).filter(|l| !l.trim().is_empty() && !is_warning(l) && !l.starts_with(')'))
            {
                let next = match next.strip_prefix('(').and_then(|n| n.split_once(')')) {
                    Some((name, rest)) if !name.contains(['.', '/']) => rest.trim(),
                    Some(_) => break,
                    None if message.ends_with('.') => break,
                    None => next.trim(),
                };
                message.push(' ');
                message.push_str(next);
                at += 1;
            }
            // 每一处都已经单独列出
            if !message.contains("There were undefined") {
                let number = number_after(&message, "on input line ");
                add(Level::Warning, message, files.current(), number);
            }
        } else if line.starts_with("Overfull ") || line.starts_with("Underfull ") {
            if line.starts_with('O') {
                let number = number_after(line, "at lines ").or_else(|| number_after(line, "at line "));
                add(Level::Layout, (*line).to_owned(), files.current(), number);
            }
            // 后面跟着那一行的内容，里面的括号不是文件
            while lines.get(at).is_some_and(|l| !l.trim().is_empty() && !l.starts_with(['[', ')', '('])) {
                at += 1;
            }
            if lines.get(at).is_some_and(|l| l.starts_with("[]")) {
                at += 1;
            }
        } else {
            files.scan(line);
        }
    }
    found.sort_by_key(|p| p.level);
    found
}

/// 日志用括号表示正在读哪个文件。
#[derive(Default)]
struct Files(Vec<Option<String>>);

impl Files {
    fn current(&self) -> Option<&str> {
        self.0.iter().rev().flatten().map(String::as_str).next()
    }

    fn scan(&mut self, line: &str) {
        for (i, c) in line.char_indices() {
            match c {
                '(' => {
                    let rest = &line[i + 1..];
                    let name = match rest.strip_prefix('"') {
                        Some(quoted) => quoted.split('"').next(),
                        None => rest.split([' ', '(', ')', '{', '<', '[']).next(),
                    };
                    let is_file = |name: &&str| Path::new(name).extension().is_some() && name.contains(['/', '\\']);
                    self.0.push(name.filter(is_file).map(str::to_owned));
                }
                ')' => {
                    self.0.pop();
                }
                _ => {}
            }
        }
    }
}

/// `文件:行号: 说明`。Windows 的路径里也有冒号。
fn located(line: &str) -> Option<(&str, usize, &str)> {
    line.match_indices(':').find_map(|(i, _)| {
        let (file, rest) = (&line[..i], &line[i + 1..]);
        let (number, message) = rest.split_once(':')?;
        let named = Path::new(file).extension().is_some_and(|x| x.len() <= 5 && x.to_str().is_some_and(is_word));
        (named && !file.starts_with(['(', ' '])).then_some(())?;
        Some((file, number.parse().ok()?, message.trim()))
    })
}

fn is_word(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric())
}

/// 错误后面的 `l.12 出错的内容`。
fn context<'a>(lines: &[&'a str]) -> (Option<&'a str>, Option<usize>) {
    for line in lines.iter().take(20) {
        if line.starts_with("! ") || located(line).is_some() {
            break;
        }
        if let Some((number, text)) = line.strip_prefix("l.").map(|l| l.split_once(' ').unwrap_or((l, "")))
            && let Ok(number) = number.parse()
        {
            return (Some(text.trim()).filter(|t| !t.is_empty()), Some(number));
        }
    }
    (None, None)
}

fn join(message: &str, context: Option<&str>) -> String {
    context.map_or_else(|| message.to_owned(), |c| format!("{message} {c}"))
}

fn is_warning(line: &str) -> bool {
    ["LaTeX ", "Package ", "Class ", "pdfTeX ", "luatex ", "Module "].iter().any(|p| line.starts_with(p))
        && (line.contains("Warning: ") || line.contains(" warning"))
}

fn number_after(text: &str, before: &str) -> Option<usize> {
    let rest = &text[text.find(before)? + before.len()..];
    rest.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_log() {
        let log = r"(./main.tex
LaTeX2e <2023-11-01> patch level 1 (/usr/share/texmf-dist/tex/latex/base/article.cls
Document Class: article 2023/05/17 v1.4n Standard LaTeX document class
) (./main.aux)

LaTeX Warning: Reference `nope' on page 1 undefined on input line 4.

(./ch/one.tex
./ch/one.tex:2: Missing } inserted.
<inserted text> 
}
l.2 
  

Package hyperref Warning: Token not allowed in a PDF string (Unicode):
(hyperref)                removing `math shift' on input line 3.

)
./main.tex:6: Undefined control sequence.
l.6 \foo
       here

Overfull \hbox (297.29pt too wide) in paragraph at lines 3--8
[][]  \TU/lmr/m/n/10 here :-( aaaaaaaaaaaaaaaa 
 []

Underfull \hbox (badness 10000) in paragraph at lines 9--9

[1{/var/lib/texmf/fonts/map/pdftex/updmap/pdftex.map}] (./ch/two.tex
LaTeX Font Warning: Font shape `TU/x/m/n' undefined on input line 7.

! Emergency stop.
<*> main.tex
./main.tex:9:  ==> Fatal error occurred, no output PDF file produced!
LaTeX Warning: There were undefined references.
";
        let found = parse(log, Path::new("/p/main.tex"));
        let paths: Vec<_> =
            found.iter().map(|p| p.file.as_ref().unwrap().to_str().unwrap().replace('\\', "/")).collect();
        let short: Vec<_> =
            found.iter().zip(&paths).map(|(p, path)| (p.level, path.as_str(), p.line, p.message.as_str())).collect();
        assert_eq!(
            short,
            [
                (Level::Error, "/p/ch/one.tex", Some(2), "Missing } inserted."),
                (Level::Error, "/p/main.tex", Some(6), r"Undefined control sequence. \foo"),
                (Level::Error, "/p/ch/two.tex", None, "Emergency stop."),
                (
                    Level::Warning,
                    "/p/main.tex",
                    Some(4),
                    "LaTeX Warning: Reference `nope' on page 1 undefined on input line 4."
                ),
                (
                    Level::Warning,
                    "/p/ch/one.tex",
                    Some(3),
                    "Package hyperref Warning: Token not allowed in a PDF string (Unicode): removing `math shift' on input line 3."
                ),
                (
                    Level::Warning,
                    "/p/ch/two.tex",
                    Some(7),
                    "LaTeX Font Warning: Font shape `TU/x/m/n' undefined on input line 7."
                ),
                (
                    Level::Layout,
                    "/p/main.tex",
                    Some(3),
                    r"Overfull \hbox (297.29pt too wide) in paragraph at lines 3--8"
                ),
            ]
        );
    }

    #[test]
    fn windows_paths_and_missing_files() {
        assert_eq!(located(r"C:\论文\a.tex:12: 说明"), Some((r"C:\论文\a.tex", 12, "说明")));
        assert_eq!(located("12:30: x"), None);
        assert_eq!(located("luaotfload | db : Font"), None);
        for odd in ["", ")))", "(", "! ", "l.", "a.b:", "a.tex:1:", "Overfull \\hbox", "(\""] {
            parse(odd, Path::new("a.tex"));
        }
    }
}
