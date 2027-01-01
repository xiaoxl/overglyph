//! Calls the installed `git`: clone, status, commit, pull, push and branches.
//!
//! Configuration and hooks in a repository can run programs, so everything except [`find`] needs the user's trust
//! first.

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

/// Why something could not be done.
#[derive(Debug)]
pub enum Error {
    /// Git is not installed.
    NoGit,
    /// Cancelled.
    Cancelled,
    /// It is not known who is committing.
    NoIdentity,
    /// These files still contain conflict markers.
    Unresolved(Vec<PathBuf>),
    /// The remote has commits we don't have.
    Rejected,
    /// Both sides have new commits, so a merge is needed.
    Diverged,
    /// The merge produced conflicts for the user to resolve.
    Conflicts,
    /// The remote has no branch with the same name as the current one.
    NoRemoteBranch(String),
    /// There is already something at this place.
    Exists(PathBuf),
    /// Switching or merging would overwrite changes that are not committed.
    WouldOverwrite,
    /// The reason given by Git itself.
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

/// How a file changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Modified.
    Modified,
    /// New.
    Added,
    /// Deleted.
    Deleted,
    /// Renamed.
    Renamed,
    /// In conflict during a merge.
    Conflict,
}

/// A changed file; paths are relative to the repository root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    /// Where it is now.
    pub path: PathBuf,
    /// Where it was before it was renamed.
    pub old: Option<PathBuf>,
    /// How it changed.
    pub change: Change,
}

/// The current state of the repository.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// The current branch; `None` when not on a branch.
    pub branch: Option<String>,
    /// The matching remote branch.
    pub upstream: Option<String>,
    /// The number of commits not pushed yet.
    pub ahead: usize,
    /// The number of commits not merged yet, as of the last fetch.
    pub behind: usize,
    /// Nothing has been committed yet.
    pub empty: bool,
    /// The id of the last commit.
    pub head: Option<String>,
    /// A merge is in progress and not committed yet.
    pub merging: bool,
    /// The name of the remote, preferring `origin`.
    pub remote: Option<String>,
    /// The changed files.
    pub files: Vec<File>,
    /// All branches, the one committed to last first.
    pub branches: Vec<Branch>,
}

/// A branch to switch to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    /// Its name; with the remote in front if it only exists there.
    pub name: String,
    /// It only exists on a remote; switching to it creates a local one.
    pub remote: bool,
}

impl Branch {
    fn full_name(&self) -> String {
        format!("refs/{}/{}", if self.remote { "remotes" } else { "heads" }, self.name)
    }
}

/// A version of a file that was committed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    /// The id of the commit.
    pub id: String,
    /// When it was committed, in seconds since 1970.
    pub time: i64,
    /// Who wrote it.
    pub author: String,
    /// The first line of the message.
    pub subject: String,
    /// Where the file was at that time.
    pub path: PathBuf,
}

/// Returns the root of the repository containing the folder. Only looks at files; does not run Git.
pub fn find(folder: &Path) -> Option<Repo> {
    folder.ancestors().find(|dir| dir.join(".git").exists()).map(|root| Repo { root: root.to_owned() })
}

/// Creates a repository in this folder, and a `.gitignore` for the kind of project if there is none.
pub fn init(folder: &Path, kind: Kind, cancel: &Cancel) -> Result<Repo> {
    let repo = Repo { root: folder.to_owned() };
    // Only look at what the user set: the Git for Windows installer writes master into the system configuration
    let named = repo.raw(&["config", "--global", "--get", "init.defaultBranch"], b"", cancel)?.ok;
    // Same as GitHub's default name, so that the first push matches
    repo.git(if named { &["init"][..] } else { &["init", "-b", "main"] }, cancel)?;
    let ignore = folder.join(".gitignore");
    if !ignore.exists() {
        std::fs::write(&ignore, ignored(folder, kind)).map_err(|e| Error::Git(e.to_string()))?;
    }
    Ok(repo)
}

/// The folder a clone of `url` gets, as `git clone` would name it. `None` if the address doesn't contain a name.
pub fn clone_name(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches(['/', '\\']);
    let name = url.rsplit(['/', '\\', ':']).next()?;
    let name = name.strip_suffix(".git").unwrap_or(name);
    let fits = !name.is_empty() && !name.starts_with('.') && !name.contains(['<', '>', '"', '|', '?', '*']);
    (fits && name != url).then(|| name.to_owned())
}

/// Clones the repository at `url` into a new folder in `parent`. If it fails, the folder is gone again.
pub fn clone(url: &str, parent: &Path, cancel: &Cancel) -> Result<Repo> {
    let Some(name) = clone_name(url) else { return Err(Error::Git(url.to_owned())) };
    let root = parent.join(name);
    if root.exists() {
        return Err(Error::Exists(root));
    }
    // Not run inside `parent`: if that is in a repository, its settings could run programs
    let outside = Repo { root: std::env::temp_dir() };
    let target = root.to_string_lossy();
    let result = outside.remote_git(&["clone", "--quiet", "--", url.trim(), &target], cancel);
    let result = result.and_then(|done| if done.ok { Ok(()) } else { Err(Error::Git(explain(&done))) });
    if result.is_err() {
        // A stopped Git can't clean up after itself
        let _ = std::fs::remove_dir_all(&root);
    }
    result.map(|()| Repo { root })
}

const TEX: &str = "\
# Files made by LaTeX builds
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
# Files made by Quarto
/.quarto/
/_site/
/_book/
/_output/
*_cache/
*_files/
";

/// The contents of `.gitignore`.
fn ignored(folder: &Path, kind: Kind) -> String {
    let mut text = "# Files made by the system\n.DS_Store\nThumbs.db\n".to_owned();
    if kind == Kind::Quarto {
        text += &format!("\n{QUARTO}");
    }
    if kind != Kind::Folder {
        text += &format!("\n{TEX}");
    }
    if kind == Kind::Latex {
        text += "out/\n";
        // Figures are PDFs too, so exclude only those built from main files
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

/// A repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    /// The top-level folder.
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
            // There is no terminal to answer in, so failing at once beats waiting forever; sign-in on Windows uses its
            // own window and is not affected
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_EDITOR", "true")
            // We need to recognize a few errors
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

    /// Runs a command that needs the network.
    fn remote_git(&self, args: &[&str], cancel: &Cancel) -> Result<Output> {
        let mut command = self.command();
        command.args(args);
        let chosen = ["GIT_SSH", "GIT_SSH_COMMAND"].iter().any(|name| std::env::var_os(name).is_some());
        if !chosen && self.config("core.sshCommand", cancel)?.is_none() {
            // SSH has nowhere to show its questions either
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

    /// Returns the current state.
    pub fn status(&self, cancel: &Cancel) -> Result<Status> {
        let mut command = self.command();
        // This only looks, so don't compete with other Git processes for the lock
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
        status.branches = self.branches(cancel)?;
        status.remote = remotes.clone().find(|name| *name == "origin").or(remotes.next()).map(str::to_owned);
        Ok(status)
    }

    fn branches(&self, cancel: &Cancel) -> Result<Vec<Branch>> {
        let args = ["for-each-ref", "--sort=-committerdate", "--format=%(refname)%00%(symref)", "refs/heads"];
        let found = self.git(&[&args[..], &["refs/remotes"]].concat(), cancel)?;
        let found = String::from_utf8_lossy(&found);
        // `origin/HEAD` only points at another one
        let names = found.lines().filter_map(|line| line.split_once('\0').filter(|(_, other)| other.is_empty()));
        let (mut ours, mut theirs) = (vec![], vec![]);
        for (name, _) in names {
            if let Some(name) = name.strip_prefix("refs/heads/") {
                ours.push(name.to_owned());
            } else if let Some(name) = name.strip_prefix("refs/remotes/") {
                theirs.push(name.to_owned());
            }
        }
        theirs.retain(|name| name.split_once('/').is_none_or(|(_, name)| !ours.iter().any(|ours| ours == name)));
        let ours = ours.into_iter().map(|name| Branch { name, remote: false });
        Ok(ours.chain(theirs.into_iter().map(|name| Branch { name, remote: true })).collect())
    }

    /// Switches to another branch. Changes that are not committed come along; if they can't, nothing happens.
    pub fn switch(&self, branch: &Branch, cancel: &Cancel) -> Result<()> {
        let args = if branch.remote { &["switch", "--track"][..] } else { &["switch", "--no-guess"] };
        self.switched(&[args, &[&branch.name]].concat(), cancel)
    }

    /// Creates a branch here and switches to it.
    pub fn create_branch(&self, name: &str, cancel: &Cancel) -> Result<()> {
        // A leading `-` would be taken for an option, and no branch can be called that anyway
        self.switched(&["switch", "--no-track", &format!("--create={name}")], cancel)
    }

    fn switched(&self, args: &[&str], cancel: &Cancel) -> Result<()> {
        let output = self.raw(args, b"", cancel)?;
        let said = String::from_utf8_lossy(&output.err);
        match output.ok {
            true => Ok(()),
            false if said.contains("would be overwritten by checkout") => Err(Error::WouldOverwrite),
            false => Err(Error::Git(explain(&output))),
        }
    }

    /// Merges this branch into the current one. Returns whether there was anything new.
    pub fn merge(&self, branch: &Branch, cancel: &Cancel) -> Result<bool> {
        self.join(&branch.full_name(), true, cancel)
    }

    /// How many commits only this local branch has. They would be lost with it.
    pub fn only_in(&self, name: &str, cancel: &Cancel) -> Result<usize> {
        let (branch, exclude) = (format!("refs/heads/{name}"), format!("--exclude={name}"));
        let args = ["rev-list", "--count", &branch, "--not", &exclude, "--branches", "--remotes", "--tags", "HEAD"];
        let count = line(&self.git(&args, cancel)?);
        count.parse().map_err(|_| Error::Git(count))
    }

    /// Deletes a local branch, whether or not it has been merged. Returns the short id of its last commit, from which
    /// it can be created again.
    pub fn delete_branch(&self, name: &str, cancel: &Cancel) -> Result<String> {
        let id = line(&self.git(&["rev-parse", "--short", &format!("refs/heads/{name}")], cancel)?);
        self.git(&["branch", "-D", "--", name], cancel)?;
        Ok(id)
    }

    fn check_identity(&self, cancel: &Cancel) -> Result<()> {
        for name in ["user.name", "user.email"] {
            let env = format!("GIT_AUTHOR_{}", name[5..].to_uppercase());
            if std::env::var_os(env).is_none() && self.config(name, cancel)?.is_none() {
                return Err(Error::NoIdentity);
            }
        }
        Ok(())
    }

    /// Takes over the commits of `from`, a full name. If both sides have new ones, merges only when `merge` is set.
    /// Returns whether there was anything new.
    fn join(&self, from: &str, merge: bool, cancel: &Cancel) -> Result<bool> {
        let counts = line(&self.git(&["rev-list", "--left-right", "--count", &format!("HEAD...{from}")], cancel)?);
        let mut counts = counts.split_whitespace().map(|n| n.parse().unwrap_or(0));
        let (ours, theirs): (usize, usize) = (counts.next().unwrap_or(0), counts.next().unwrap_or(0));
        if theirs == 0 {
            return Ok(false);
        }
        let merged = if ours > 0 {
            if !merge {
                return Err(Error::Diverged);
            }
            self.check_identity(cancel)?;
            // A repository created on GitHub with a README has no history in common with the local one
            // What Git would write itself, had it been given the short name
            let message = match from.strip_prefix("refs/heads/") {
                Some(name) => format!("--message=Merge branch '{name}'"),
                None => {
                    format!("--message=Merge remote-tracking branch '{}'", from.trim_start_matches("refs/remotes/"))
                }
            };
            self.raw(&["merge", "--ff", &message, "--allow-unrelated-histories", from], b"", cancel)?
        } else {
            self.raw(&["merge", "--ff-only", from], b"", cancel)?
        };
        let said = String::from_utf8_lossy(&merged.err);
        match merged.ok {
            true => Ok(true),
            false if said.contains("would be overwritten by merge") => Err(Error::WouldOverwrite),
            false if self.exists("MERGE_HEAD", cancel)? => Err(Error::Conflicts),
            false => Err(Error::Git(explain(&merged))),
        }
    }

    /// The versions of this file that were committed, the newest first. Follows it to where it was before it was
    /// renamed.
    pub fn history(&self, path: &Path, cancel: &Cancel) -> Result<Vec<Version>> {
        if !self.exists("HEAD", cancel)? {
            return Ok(vec![]);
        }
        let mut args = ["log", "--follow", "--max-count=500", "--format=%x01%H%x1f%at%x1f%an%x1f%s", "--name-status"]
            .map(|arg| OsStr::new(arg).to_owned())
            .to_vec();
        args.extend(["-z", "--"].map(Into::into));
        args.push(path.into());
        Ok(versions(&self.git(&args, cancel)?))
    }

    /// The contents of this version. `None` if it is not text or too large.
    pub fn at(&self, version: &Version, cancel: &Cancel) -> Result<Option<String>> {
        self.content(&version.id, &version.path, cancel)
    }

    /// Commits the current contents of these files and nothing else. During a merge it must be all of them.
    pub fn commit(&self, files: &[File], message: &str, cancel: &Cancel) -> Result<()> {
        self.check_identity(cancel)?;
        let conflicts = files.iter().filter(|file| file.change == Change::Conflict).map(|file| &file.path);
        let marked: Vec<_> = conflicts.filter(|path| has_markers(&self.root.join(path))).cloned().collect();
        if !marked.is_empty() {
            return Err(Error::Unresolved(marked));
        }
        let paths = list(files.iter().flat_map(|file| [Some(&file.path), file.old.as_ref()]).flatten());
        let from = ["--pathspec-from-file=-", "--pathspec-file-nul"];
        // Not `add`: it fails to find files whose deletion is already staged
        self.with_input(&["update-index", "--add", "--remove", "-z", "--stdin"], &paths, cancel)?;
        let message = format!("--message={message}");
        if self.exists("MERGE_HEAD", cancel)? {
            self.git(&["commit", &message], cancel)?;
        } else {
            self.with_input(&[&["commit", "--only", &message][..], &from].concat(), &paths, cancel)?;
        }
        Ok(())
    }

    /// Records who is committing, for all repositories on this computer.
    pub fn set_identity(&self, name: &str, email: &str, cancel: &Cancel) -> Result<()> {
        self.git(&["config", "--global", "user.name", name], cancel)?;
        self.git(&["config", "--global", "user.email", email], cancel)?;
        Ok(())
    }

    /// Connects to a remote repository.
    pub fn connect(&self, url: &str, cancel: &Cancel) -> Result<()> {
        self.git(&["remote", "add", "--", "origin", url], cancel).map(drop)
    }

    /// Pushes the current branch; the first push also sets the matching remote branch.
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

    /// Pulls. Fast-forwards when possible; if both sides have new commits, merges only when `merge` is set. Returns
    /// whether there was anything new.
    pub fn pull(&self, status: &Status, merge: bool, cancel: &Cancel) -> Result<bool> {
        let remote = status.remote.as_deref().unwrap_or("origin");
        let fetched = match status.upstream {
            // With a matching branch, Git knows which remote to use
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
            self.join(&from, merge, cancel)?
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

    /// Abandons the merge and goes back to the state before it.
    pub fn abort_merge(&self, cancel: &Cancel) -> Result<()> {
        self.git(&["merge", "--abort"], cancel).map(drop)
    }

    /// Restores a file to the last commit. A newly added file is not deleted, only no longer tracked; whether to delete
    /// it is up to the caller.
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

    /// Returns the contents in the last commit; the path is relative to the repository root. `None` if it is not text
    /// or too large.
    pub fn committed(&self, path: &Path, cancel: &Cancel) -> Result<Option<String>> {
        self.content("HEAD", path, cancel)
    }

    fn content(&self, commit: &str, path: &Path, cancel: &Cancel) -> Result<Option<String>> {
        let name = slashed(path).unwrap_or_default();
        Ok(file::text(&self.git(&["cat-file", "--filters", &format!("{commit}:{name}")], cancel)?))
    }

    /// Compares an earlier version with the file as it is now. `None` if it is not text or too large.
    pub fn since(&self, version: &Version, path: &Path, cancel: &Cancel) -> Result<Option<Vec<diff::Row>>> {
        let old = self.at(version, cancel)?;
        Ok(old.zip(self.now(path)?).map(|(old, new)| diff::diff(&old, &new)))
    }

    /// The file as it is on disk.
    fn now(&self, path: &Path) -> Result<Option<String>> {
        match file::load(&self.root.join(path)) {
            Ok(loaded) => Ok(Some(loaded.text)),
            Err(file::LoadError::Io(e)) => Err(Error::Git(e.to_string())),
            Err(_) => Ok(None),
        }
    }

    /// Compares with the last commit. `None` if it is not text or too large.
    pub fn diff(&self, file: &File, cancel: &Cancel) -> Result<Option<Vec<diff::Row>>> {
        let old = if file.change == Change::Added {
            Some(String::new())
        } else {
            self.committed(file.old.as_ref().unwrap_or(&file.path), cancel)?
        };
        let new = if file.change == Change::Deleted { Some(String::new()) } else { self.now(&file.path)? };
        Ok(old.zip(new).map(|(old, new)| diff::diff(&old, &new)))
    }
}

/// Returns the line of the first conflict, counted from 0.
pub fn first_conflict(text: &str) -> Option<usize> {
    text.lines().position(|line| line.starts_with("<<<<<<< "))
}

fn has_markers(path: &Path) -> bool {
    std::fs::read(path).is_ok_and(|bytes| first_conflict(&String::from_utf8_lossy(&bytes)).is_some())
}

fn line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

/// The reason given by Git, without the useless parts.
fn explain(output: &Output) -> String {
    let said = [line(&output.err), line(&output.out)].into_iter().find(|text| !text.is_empty()).unwrap_or_default();
    let useful = said.lines().filter(|line| !line.starts_with("hint:") && !line.trim().is_empty());
    let mut lines: Vec<_> = useful.collect();
    // Hooks can print a lot; the reason is usually at the end
    lines.drain(..lines.len().saturating_sub(8));
    lines.join("\n")
}

/// Paths separated by `\0`.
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

/// Parses what `git log` says in [`Repo::history`].
fn versions(out: &[u8]) -> Vec<Version> {
    let commits = out.split(|b| *b == 1).skip(1);
    let parse = |commit: &[u8]| {
        let mut parts = commit.split(|b| *b == 0);
        let head = String::from_utf8_lossy(parts.next()?).into_owned();
        let mut head = head.splitn(4, '\u{1f}').map(str::to_owned);
        let (id, time) = (head.next()?, head.next()?.parse().ok()?);
        let (author, subject) = (head.next()?, head.next()?);
        // The kind of change, then the path; for a rename the old path comes first
        let kind = parts.next()?.trim_ascii_start().first().copied()?;
        let first = parts.next()?;
        let path = if matches!(kind, b'R' | b'C') { parts.next()? } else { first };
        // A commit that deleted it has nothing to look at
        (kind != b'D').then(|| Version { id, time, author, subject, path: path_from(path) })
    };
    commits.filter_map(parse).collect()
}

/// Parses `git status --porcelain=v2 --branch -z`.
fn parse(out: &[u8]) -> Status {
    let mut status = Status::default();
    let mut parts = out.split(|b| *b == 0);
    while let Some(part) = parts.next() {
        let column = |n: usize| part.split(|b| *b == b' ').nth(n).unwrap_or_default();
        // The last field is the path and may contain spaces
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
                    // Added and then deleted again, which amounts to nothing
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
                // A copy; the original is untouched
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
    // A file that is no longer tracked but still exists is listed both as deleted and as new; compared with the last
    // commit it is only modified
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
