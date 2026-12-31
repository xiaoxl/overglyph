//! 调用本机的 `git`：状态、提交、拉取和推送。
//!
//! 仓库里的配置和钩子可能会运行程序，所以除了 [`find`]，都要先得到用户的信任。

pub mod diff;

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

pub use host::process::Cancel;
use host::process::{Failure, Output, output};
use host::tools;
use overglyph_core::file;
use overglyph_core::project::{self, Kind};

/// 没有做成的原因。
#[derive(Debug)]
pub enum Error {
    /// 没有装 Git。
    NoGit,
    /// 被取消。
    Cancelled,
    /// 不知道提交的人是谁。
    NoIdentity,
    /// 这些文件里还有冲突的标记。
    Unresolved(Vec<PathBuf>),
    /// 远程有我们没有的提交。
    Rejected,
    /// 两边都有新提交，要合并才行。
    Diverged,
    /// 合并出了冲突，等用户处理。
    Conflicts,
    /// 远程没有和当前分支同名的分支。
    NoRemoteBranch(String),
    /// Git 自己说的原因。
    Git(String),
}

impl From<Failure> for Error {
    fn from(failure: Failure) -> Error {
        match failure {
            Failure::NotFound => Error::NoGit,
            Failure::Cancelled => Error::Cancelled,
            Failure::Io(e) => Error::Git(e.to_string()),
        }
    }
}

type Result<T> = std::result::Result<T, Error>;

/// 一个文件怎么变了。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// 改过。
    Modified,
    /// 新的。
    Added,
    /// 删掉了。
    Deleted,
    /// 改了名字。
    Renamed,
    /// 合并时有冲突。
    Conflict,
}

/// 一个有变化的文件，路径从仓库的根算起。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    /// 现在的位置。
    pub path: PathBuf,
    /// 改名以前的位置。
    pub old: Option<PathBuf>,
    /// 怎么变了。
    pub change: Change,
}

/// 仓库现在的样子。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// 当前分支；不在分支上时是 `None`。
    pub branch: Option<String>,
    /// 对应的远程分支。
    pub upstream: Option<String>,
    /// 有几个提交没有推送。
    pub ahead: usize,
    /// 有几个提交没有合并过来，上次拉取时知道的。
    pub behind: usize,
    /// 还一次都没有提交过。
    pub empty: bool,
    /// 上次提交的编号。
    pub head: Option<String>,
    /// 正在合并，还没有提交。
    pub merging: bool,
    /// 远程的名字，优先用 `origin`。
    pub remote: Option<String>,
    /// 有变化的文件。
    pub files: Vec<File>,
}

/// 文件夹所在的仓库的根。只看文件，不运行 Git。
pub fn find(folder: &Path) -> Option<Repo> {
    folder.ancestors().find(|dir| dir.join(".git").exists()).map(|root| Repo { root: root.to_owned() })
}

/// 在这个文件夹里新建仓库，没有 `.gitignore` 时按项目类型写一个。
pub fn init(folder: &Path, kind: Kind, cancel: &Cancel) -> Result<Repo> {
    let repo = Repo { root: folder.to_owned() };
    // 只看用户自己设的：Git for Windows 安装时会在系统设置里写上 master
    let named = repo.raw(&["config", "--global", "--get", "init.defaultBranch"], b"", cancel)?.ok;
    // 和 GitHub 的默认名字一致，第一次推送时才对得上
    repo.git(if named { &["init"][..] } else { &["init", "-b", "main"] }, cancel)?;
    let ignore = folder.join(".gitignore");
    if !ignore.exists() {
        std::fs::write(&ignore, ignored(folder, kind)).map_err(|e| Error::Git(e.to_string()))?;
    }
    Ok(repo)
}

const TEX: &str = "\
# LaTeX 编译时产生的文件
*.aux
*.bbl
*.bcf
*.blg
*.fdb_latexmk
*.fls
*.idx
*.ilg
*.ind
*.lof
*.log
*.lot
*.nav
*.out
*.run.xml
*.snm
*.synctex.gz
*.toc
*.vrb
";

const QUARTO: &str = "\
# Quarto 渲染时产生的文件
/.quarto/
/_site/
/_book/
/_output/
*_cache/
*_files/
";

/// `.gitignore` 的内容。
fn ignored(folder: &Path, kind: Kind) -> String {
    let mut text = "# 系统产生的文件\n.DS_Store\nThumbs.db\n".to_owned();
    if kind == Kind::Quarto {
        text += &format!("\n{QUARTO}");
    }
    if kind != Kind::Folder {
        text += &format!("\n{TEX}");
    }
    if kind == Kind::Latex {
        text += "out/\n";
        // 插图也是 PDF，所以只排除主文件编译出来的
        for main in project::main_files(folder) {
            let Some(pdf) = main.with_extension("pdf").strip_prefix(folder).ok().and_then(slashed) else { continue };
            let escaped: String =
                pdf.chars().flat_map(|c| "\\*?[ ".contains(c).then_some('\\').into_iter().chain([c])).collect();
            text += &format!("/{escaped}\n");
        }
    }
    text
}

fn slashed(path: &Path) -> Option<String> {
    let parts: Option<Vec<_>> = path.components().map(|part| part.as_os_str().to_str()).collect();
    Some(parts?.join("/"))
}

/// 一个仓库。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    /// 最外面的文件夹。
    pub root: PathBuf,
}

impl Repo {
    fn command(&self) -> Command {
        let mut command = tools::command("git");
        for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX"] {
            command.env_remove(name);
        }
        command
            .current_dir(&self.root)
            // 没有终端可以回答，直接失败比一直等着好；Windows 上登录用自己的窗口，不受影响
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_EDITOR", "true")
            // 我们要认出几种错误
            .env("LANGUAGE", "en")
            .args(["--literal-pathspecs", "-c", "core.quotepath=false"]);
        command
    }

    fn raw<S: AsRef<OsStr>>(&self, args: &[S], input: &[u8], cancel: &Cancel) -> Result<Output> {
        let mut command = self.command();
        command.args(args);
        Ok(output(command, input, cancel)?)
    }

    fn with_input<S: AsRef<OsStr>>(&self, args: &[S], input: &[u8], cancel: &Cancel) -> Result<Vec<u8>> {
        let output = self.raw(args, input, cancel)?;
        if output.ok { Ok(output.out) } else { Err(Error::Git(explain(&output))) }
    }

    fn git<S: AsRef<OsStr>>(&self, args: &[S], cancel: &Cancel) -> Result<Vec<u8>> {
        self.with_input(args, b"", cancel)
    }

    /// 要连网络的命令。
    fn remote_git(&self, args: &[&str], cancel: &Cancel) -> Result<Output> {
        let mut command = self.command();
        command.args(args);
        let chosen = ["GIT_SSH", "GIT_SSH_COMMAND"].iter().any(|name| std::env::var_os(name).is_some());
        if !chosen && self.config("core.sshCommand", cancel)?.is_none() {
            // SSH 想问问题时也没有地方显示
            command.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
        }
        Ok(output(command, b"", cancel)?)
    }

    fn config(&self, name: &str, cancel: &Cancel) -> Result<Option<String>> {
        let output = self.raw(&["config", "--get", name], b"", cancel)?;
        Ok(Some(line(&output.out)).filter(|value| output.ok && !value.is_empty()))
    }

    fn exists(&self, name: &str, cancel: &Cancel) -> Result<bool> {
        Ok(self.raw(&["rev-parse", "--verify", "--quiet", name], b"", cancel)?.ok)
    }

    /// 现在的样子。
    pub fn status(&self, cancel: &Cancel) -> Result<Status> {
        let mut command = self.command();
        // 只是看看，不要和别的 Git 抢着写
        command.env("GIT_OPTIONAL_LOCKS", "0");
        command.args(["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all"]);
        let found = output(command, b"", cancel)?;
        if !found.ok {
            return Err(Error::Git(explain(&found)));
        }
        let mut status = parse(&found.out);
        status.merging = self.exists("MERGE_HEAD", cancel)?;
        let remotes = line(&self.git(&["remote"], cancel)?);
        let mut remotes = remotes.lines();
        status.remote = remotes.clone().find(|name| *name == "origin").or(remotes.next()).map(str::to_owned);
        Ok(status)
    }

    /// 提交这些文件现在的内容，别的不动。合并时必须是全部。
    pub fn commit(&self, files: &[File], message: &str, cancel: &Cancel) -> Result<()> {
        for name in ["user.name", "user.email"] {
            let env = format!("GIT_AUTHOR_{}", name[5..].to_uppercase());
            if std::env::var_os(env).is_none() && self.config(name, cancel)?.is_none() {
                return Err(Error::NoIdentity);
            }
        }
        let conflicts = files.iter().filter(|file| file.change == Change::Conflict).map(|file| &file.path);
        let marked: Vec<_> = conflicts.filter(|path| has_markers(&self.root.join(path))).cloned().collect();
        if !marked.is_empty() {
            return Err(Error::Unresolved(marked));
        }
        let paths = list(files.iter().flat_map(|file| [Some(&file.path), file.old.as_ref()]).flatten());
        let from = ["--pathspec-from-file=-", "--pathspec-file-nul"];
        // 不用 `add`：已经在暂存区里删掉的，它会说找不到
        self.with_input(&["update-index", "--add", "--remove", "-z", "--stdin"], &paths, cancel)?;
        let message = format!("--message={message}");
        if self.exists("MERGE_HEAD", cancel)? {
            self.git(&["commit", &message], cancel)?;
        } else {
            self.with_input(&[&["commit", "--only", &message][..], &from].concat(), &paths, cancel)?;
        }
        Ok(())
    }

    /// 记下提交的人，用在这台电脑的所有仓库里。
    pub fn set_identity(&self, name: &str, email: &str, cancel: &Cancel) -> Result<()> {
        self.git(&["config", "--global", "user.name", name], cancel)?;
        self.git(&["config", "--global", "user.email", email], cancel)?;
        Ok(())
    }

    /// 连接远程仓库。
    pub fn connect(&self, url: &str, cancel: &Cancel) -> Result<()> {
        self.git(&["remote", "add", "--", "origin", url], cancel).map(drop)
    }

    /// 推送当前分支；第一次推送时设好对应的远程分支。
    pub fn push(&self, status: &Status, cancel: &Cancel) -> Result<()> {
        let mut args = vec!["push"];
        if status.upstream.is_none() {
            args.extend(["--set-upstream", status.remote.as_deref().unwrap_or("origin"), "HEAD"]);
        }
        let output = self.remote_git(&args, cancel)?;
        let said = String::from_utf8_lossy(&output.err);
        match output.ok {
            true => Ok(()),
            false if said.contains("(fetch first)") || said.contains("(non-fast-forward)") => Err(Error::Rejected),
            false => Err(Error::Git(explain(&output))),
        }
    }

    /// 拉取。能直接快进就快进；两边都有新提交时，`merge` 才合并。返回有没有新的内容。
    pub fn pull(&self, status: &Status, merge: bool, cancel: &Cancel) -> Result<bool> {
        let remote = status.remote.as_deref().unwrap_or("origin");
        let fetched = match status.upstream {
            // 有对应的分支时，Git 知道该找哪个远程
            Some(_) => self.remote_git(&["fetch"], cancel)?,
            None => self.remote_git(&["fetch", "--", remote], cancel)?,
        };
        if !fetched.ok {
            return Err(Error::Git(explain(&fetched)));
        }
        let from = match (&status.upstream, &status.branch) {
            (Some(upstream), _) => format!("refs/remotes/{upstream}"),
            (None, Some(branch)) => format!("refs/remotes/{remote}/{branch}"),
            (None, None) => return Err(Error::NoRemoteBranch("HEAD".to_owned())),
        };
        if !self.exists(&from, cancel)? {
            return Err(Error::NoRemoteBranch(status.branch.clone().unwrap_or_default()));
        }
        let new = if self.exists("HEAD", cancel)? {
            let counts = line(&self.git(&["rev-list", "--left-right", "--count", &format!("HEAD...{from}")], cancel)?);
            let mut counts = counts.split_whitespace().map(|n| n.parse().unwrap_or(0));
            let (ours, theirs): (usize, usize) = (counts.next().unwrap_or(0), counts.next().unwrap_or(0));
            if theirs > 0 && ours > 0 {
                if !merge {
                    return Err(Error::Diverged);
                }
                // 在 GitHub 上新建时加了说明文件的仓库，和本地的没有共同的历史
                let args = ["merge", "--ff", "--no-edit", "--allow-unrelated-histories", &from];
                let merged = self.raw(&args, b"", cancel)?;
                if !merged.ok {
                    let conflicts = self.exists("MERGE_HEAD", cancel)?;
                    return Err(if conflicts { Error::Conflicts } else { Error::Git(explain(&merged)) });
                }
            } else if theirs > 0 {
                self.git(&["merge", "--ff-only", &from], cancel)?;
            }
            theirs > 0
        } else {
            self.git(&["merge", "--ff-only", &from], cancel)?;
            true
        };
        if status.upstream.is_none() {
            let short = from.trim_start_matches("refs/remotes/");
            self.git(&["branch", "--set-upstream-to", short], cancel)?;
        }
        Ok(new)
    }

    /// 不合并了，回到合并以前。
    pub fn abort_merge(&self, cancel: &Cancel) -> Result<()> {
        self.git(&["merge", "--abort"], cancel).map(drop)
    }

    /// 把文件恢复成上次提交的样子。新加的文件不删，只是不再跟踪；要不要删由调用的人决定。
    pub fn restore(&self, file: &File, cancel: &Cancel) -> Result<()> {
        let from = ["--pathspec-from-file=-", "--pathspec-file-nul"];
        if matches!(file.change, Change::Added | Change::Renamed) {
            let args = [&["rm", "--cached", "--quiet", "--force", "--ignore-unmatch"][..], &from].concat();
            self.with_input(&args, &list([&file.path]), cancel)?;
        }
        let old = match file.change {
            Change::Added => None,
            Change::Renamed => file.old.as_ref(),
            _ => Some(&file.path),
        };
        if let Some(old) = old {
            let args = [&["restore", "--source=HEAD", "--staged", "--worktree"][..], &from].concat();
            self.with_input(&args, &list([old]), cancel)?;
        }
        Ok(())
    }

    /// 上次提交里的内容，路径从仓库的根算起。不是文本或者太大时是 `None`。
    pub fn committed(&self, path: &Path, cancel: &Cancel) -> Result<Option<String>> {
        let name = slashed(path).unwrap_or_default();
        Ok(file::text(&self.git(&["cat-file", "--filters", &format!("HEAD:{name}")], cancel)?))
    }

    /// 和上次提交比。不是文本或者太大时是 `None`。
    pub fn diff(&self, file: &File, cancel: &Cancel) -> Result<Option<Vec<diff::Row>>> {
        let old = if file.change == Change::Added {
            Some(String::new())
        } else {
            self.committed(file.old.as_ref().unwrap_or(&file.path), cancel)?
        };
        let new = if file.change == Change::Deleted {
            Some(String::new())
        } else {
            match file::load(&self.root.join(&file.path)) {
                Ok(loaded) => Some(loaded.text),
                Err(file::LoadError::Io(e)) => return Err(Error::Git(e.to_string())),
                Err(_) => None,
            }
        };
        Ok(old.zip(new).map(|(old, new)| diff::diff(&old, &new)))
    }
}

/// 第一处冲突在第几行，从 0 开始。
pub fn first_conflict(text: &str) -> Option<usize> {
    text.lines().position(|line| line.starts_with("<<<<<<< "))
}

fn has_markers(path: &Path) -> bool {
    std::fs::read(path).is_ok_and(|bytes| first_conflict(&String::from_utf8_lossy(&bytes)).is_some())
}

fn line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

/// Git 说的原因，去掉没有用的部分。
fn explain(output: &Output) -> String {
    let said = [line(&output.err), line(&output.out)].into_iter().find(|text| !text.is_empty()).unwrap_or_default();
    let useful = said.lines().filter(|line| !line.starts_with("hint:") && !line.trim().is_empty());
    let mut lines: Vec<_> = useful.collect();
    // 钩子可能会说很多，原因一般在最后
    lines.drain(..lines.len().saturating_sub(8));
    lines.join("\n")
}

/// 用 `\0` 分开的路径。
fn list<'a>(paths: impl IntoIterator<Item = &'a PathBuf>) -> Vec<u8> {
    let mut out = vec![];
    for path in paths {
        #[cfg(unix)]
        out.extend_from_slice(std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()));
        #[cfg(not(unix))]
        out.extend_from_slice(path.to_string_lossy().replace('\\', "/").as_bytes());
        out.push(0);
    }
    out
}

#[cfg(unix)]
fn path_from(bytes: &[u8]) -> PathBuf {
    PathBuf::from(<OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes))
}

#[cfg(not(unix))]
fn path_from(bytes: &[u8]) -> PathBuf {
    String::from_utf8_lossy(bytes).split('/').collect()
}

/// 读 `git status --porcelain=v2 --branch -z`。
fn parse(out: &[u8]) -> Status {
    let mut status = Status::default();
    let mut parts = out.split(|b| *b == 0);
    while let Some(part) = parts.next() {
        let column = |n: usize| part.split(|b| *b == b' ').nth(n).unwrap_or_default();
        // 最后一栏是路径，可以有空格
        let rest = |n: usize| part.splitn(n + 1, |b| *b == b' ').nth(n).unwrap_or_default();
        let staged = |n: usize| (column(1).first().copied(), column(1).get(1).copied(), path_from(rest(n)));
        match part.first() {
            Some(b'#') => {
                let value = String::from_utf8_lossy(rest(2)).into_owned();
                match column(1) {
                    b"branch.oid" => {
                        status.empty = value == "(initial)";
                        status.head = (!status.empty).then_some(value);
                    }
                    b"branch.head" => status.branch = Some(value).filter(|name| name != "(detached)"),
                    b"branch.upstream" => status.upstream = Some(value),
                    b"branch.ab" => {
                        let mut counts = value.split(' ').map(|n| n[1..].parse().unwrap_or(0));
                        status.ahead = counts.next().unwrap_or(0);
                        status.behind = counts.next().unwrap_or(0);
                    }
                    _ => {}
                }
            }
            Some(b'1') => {
                let (index, work, path) = staged(8);
                let change = match (index, work) {
                    // 加进来以后又删了，等于没有
                    (Some(b'A'), Some(b'D')) => continue,
                    (Some(b'D'), _) | (_, Some(b'D')) => Change::Deleted,
                    (Some(b'A'), _) | (_, Some(b'A')) => Change::Added,
                    _ => Change::Modified,
                };
                status.files.push(File { path, old: None, change });
            }
            Some(b'2') => {
                let (index, _, path) = staged(9);
                let old = parts.next().map(path_from);
                // 复制出来的，原来的那个没有动
                let copied = index == Some(b'C');
                let change = if copied { Change::Added } else { Change::Renamed };
                status.files.push(File { path, old: old.filter(|_| !copied), change });
            }
            Some(b'u') => {
                status.files.push(File { path: path_from(rest(10)), old: None, change: Change::Conflict });
            }
            Some(b'?') => status.files.push(File { path: path_from(rest(1)), old: None, change: Change::Added }),
            _ => {}
        }
    }
    // 不再跟踪、但文件还在的，会同时算作删除和新文件；和上次提交比，它只是改过
    let of = |change| status.files.iter().filter(move |f| f.change == change).map(|f| f.path.clone());
    let gone: HashSet<_> = of(Change::Deleted).collect();
    let both: HashSet<_> = of(Change::Added).filter(|path| gone.contains(path)).collect();
    status.files.retain(|file| file.change != Change::Deleted || !both.contains(&file.path));
    for file in status.files.iter_mut().filter(|file| both.contains(&file.path)) {
        file.change = Change::Modified;
    }
    status.files.sort_by(|a, b| (a.change != Change::Conflict, &a.path).cmp(&(b.change != Change::Conflict, &b.path)));
    status
}
