//! Runs through everything with the installed Git: init, commit, push, pull and merge. Skipped if Git is not installed.

use std::path::{Path, PathBuf};
use std::process::Command;

use overglyph_core::project::Kind;
use overglyph_git::diff::Row;
use overglyph_git::{Branch, Cancel, Change, Error, File, Repo, clone, clone_name, find, init};
use tempfile::TempDir;

fn has_git() -> bool {
    let found = Command::new("git").arg("--version").output().is_ok();
    if !found {
        eprintln!("没有 git，跳过");
    }
    found
}

/// A name Git would treat as a wildcard; file names on Windows cannot contain an asterisk.
const ODD: &str = if cfg!(windows) { "[x] [ab].txt" } else { "[x]*.txt" };

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git").current_dir(dir).args(args).output().unwrap();
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// Sets the name in this repository only, so that the machine's settings don't matter.
fn prepare(repo: &Repo) {
    for (name, value) in [
        ("user.name", "测试"),
        ("user.email", "test@example.com"),
        ("commit.gpgsign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(&repo.root, &["config", name, value]);
    }
}

fn new(dir: &TempDir, name: &str, kind: Kind) -> Repo {
    let root = dir.path().join(name);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("main.tex"), "\\documentclass{article}\n").unwrap();
    let repo = init(&root, kind, &Cancel::default()).unwrap();
    git(&root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    prepare(&repo);
    repo
}

fn write(repo: &Repo, name: &str, text: &str) {
    std::fs::write(repo.root.join(name), text).unwrap();
}

fn read(repo: &Repo, name: &str) -> String {
    std::fs::read_to_string(repo.root.join(name)).unwrap()
}

fn changes(repo: &Repo) -> Vec<(String, Change)> {
    let files = repo.status(&Cancel::default()).unwrap().files;
    files.into_iter().map(|f| (f.path.to_string_lossy().replace('\\', "/"), f.change)).collect()
}

fn commit_all(repo: &Repo, message: &str) {
    let files = repo.status(&Cancel::default()).unwrap().files;
    repo.commit(&files, message, &Cancel::default()).unwrap();
}

#[test]
fn commits_only_what_is_chosen() {
    if !has_git() {
        return;
    }
    let (dir, cancel) = (tempfile::tempdir().unwrap(), Cancel::default());
    let repo = new(&dir, "论文", Kind::Latex);
    std::fs::create_dir(repo.root.join("ch")).unwrap();
    assert_eq!(find(&repo.root.join("ch")), Some(repo.clone()));
    let ignore = read(&repo, ".gitignore");
    assert!(ignore.contains("*.aux\n") && ignore.contains("/main.pdf\n"), "{ignore}");
    write(&repo, "main.aux", "");
    write(&repo, "main.pdf", "");
    write(&repo, "图 1.txt", "a\n");
    write(&repo, ODD, "a\n");
    assert_eq!(changes(&repo).len(), 4, "排除了编译产生的文件");

    let status = repo.status(&cancel).unwrap();
    assert_eq!((status.branch.as_deref(), status.empty, status.remote), (Some("main"), true, None));
    let only: Vec<File> = status.files.into_iter().filter(|f| f.path != Path::new(ODD)).collect();
    repo.commit(&only, "- 第一次\n\n说明", &cancel).unwrap();
    assert_eq!(git(&repo.root, &["log", "-1", "--format=%an %s"]), "测试 - 第一次");
    assert_eq!(changes(&repo), [(ODD.into(), Change::Added)]);
    commit_all(&repo, "二");

    // Modify, delete, rename, and something someone staged in a terminal
    write(&repo, "main.tex", "\\documentclass{book}\n");
    std::fs::remove_file(repo.root.join("图 1.txt")).unwrap();
    git(&repo.root, &["mv", ODD, "y.txt"]);
    let renamed = File { path: "y.txt".into(), old: Some(ODD.into()), change: Change::Renamed };
    let status = repo.status(&cancel).unwrap();
    assert!(status.files.contains(&renamed), "{:?}", status.files);
    repo.commit(&[renamed], "三", &cancel).unwrap();
    let left = [("main.tex".into(), Change::Modified), ("图 1.txt".into(), Change::Deleted)];
    assert_eq!(changes(&repo), left, "没有选的还在");
    commit_all(&repo, "四");
    assert!(changes(&repo).is_empty());
    assert!(matches!(repo.commit(&[], "空", &cancel), Err(Error::Git(_))));
}

#[test]
fn compares_and_restores() {
    if !has_git() {
        return;
    }
    let (dir, cancel) = (tempfile::tempdir().unwrap(), Cancel::default());
    let repo = new(&dir, "a", Kind::Folder);
    for name in ["改.txt", "gone.txt", "old.txt", "kept.txt"] {
        write(&repo, name, &format!("one two three {name}\n"));
    }
    commit_all(&repo, "一");
    write(&repo, "改.txt", "one 2 three 改.txt\n");
    std::fs::remove_file(repo.root.join("gone.txt")).unwrap();
    git(&repo.root, &["mv", "old.txt", "new.txt"]);
    git(&repo.root, &["rm", "-q", "--cached", "kept.txt"]);
    write(&repo, "fresh.txt", "x\n");
    write(&repo, "staged.txt", "x\n");
    git(&repo.root, &["add", "staged.txt"]);
    write(&repo, "bin", "\0");

    let files = repo.status(&cancel).unwrap().files;
    let of = |name: &str| files.iter().find(|f| f.path == Path::new(name)).unwrap();
    assert_eq!(of("kept.txt").change, Change::Modified, "只是不再跟踪，不能当成新文件删掉");
    assert!(repo.diff(of("kept.txt"), &cancel).unwrap().unwrap().is_empty());
    assert_eq!(repo.diff(of("bin"), &cancel).unwrap(), None);
    let changed = repo.diff(of("改.txt"), &cancel).unwrap().unwrap();
    assert!(matches!(&changed[..], [Row::Line { marks, .. }] if !marks.is_empty()), "{changed:?}");
    assert!(matches!(&repo.diff(of("gone.txt"), &cancel).unwrap().unwrap()[..], [Row::Line { number: None, .. }]));

    for name in ["改.txt", "gone.txt", "new.txt", "kept.txt", "staged.txt", "fresh.txt"] {
        repo.restore(of(name), &cancel).unwrap();
    }
    assert_eq!(read(&repo, "改.txt"), "one two three 改.txt\n");
    assert_eq!(read(&repo, "old.txt"), "one two three old.txt\n");
    let left = ["bin", "fresh.txt", "new.txt", "staged.txt"].map(|name| (name.to_owned(), Change::Added));
    assert_eq!(changes(&repo), left, "新文件由界面移到回收站");
}

#[test]
fn shares_with_a_remote() {
    if !has_git() {
        return;
    }
    let (dir, cancel) = (tempfile::tempdir().unwrap(), Cancel::default());
    let bare = dir.path().join("remote.git");
    git(dir.path(), &["init", "-q", "--bare", bare.to_str().unwrap()]);
    let (a, b) = (new(&dir, "a", Kind::Folder), new(&dir, "b", Kind::Folder));
    let status = |repo: &Repo| repo.status(&cancel).unwrap();
    let pull = |repo: &Repo, merge| repo.pull(&status(repo), merge, &cancel);
    a.connect(bare.to_str().unwrap(), &cancel).unwrap();
    assert!(matches!(pull(&a, false), Err(Error::NoRemoteBranch(name)) if name == "main"));
    write(&a, "x.txt", "一\n");
    commit_all(&a, "a1");
    a.push(&status(&a), &cancel).unwrap();
    assert_eq!(status(&a).upstream.as_deref(), Some("origin/main"));

    // Repositories created separately, with no history in common
    write(&b, "b.txt", "b\n");
    commit_all(&b, "b1");
    b.connect(bare.to_str().unwrap(), &cancel).unwrap();
    assert!(matches!(b.push(&status(&b), &cancel), Err(Error::Rejected)));
    assert!(matches!(pull(&b, false), Err(Error::Diverged)));
    assert!(pull(&b, true).unwrap());
    assert_eq!((read(&b, "x.txt"), status(&b).ahead), ("一\n".into(), 2));
    b.push(&status(&b), &cancel).unwrap();

    // Only the remote has something new
    assert!(pull(&a, false).unwrap());
    assert!(!pull(&a, false).unwrap());
    assert_eq!(read(&a, "b.txt"), "b\n");

    // An empty repository simply takes the remote's contents
    let c = dir.path().join("c");
    std::fs::create_dir(&c).unwrap();
    let c = init(&c, Kind::Folder, &cancel).unwrap();
    git(&c.root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    std::fs::remove_file(c.root.join(".gitignore")).unwrap();
    c.connect(bare.to_str().unwrap(), &cancel).unwrap();
    assert!(pull(&c, false).unwrap());
    assert!(c.root.join("x.txt").exists() && status(&c).files.is_empty());

    // Both sides changed the same line
    write(&a, "x.txt", "甲\n");
    commit_all(&a, "a2");
    a.push(&status(&a), &cancel).unwrap();
    write(&b, "x.txt", "乙\n");
    commit_all(&b, "b2");
    assert!(matches!(pull(&b, true), Err(Error::Conflicts)));
    assert!(status(&b).merging);
    assert_eq!(changes(&b), [("x.txt".to_owned(), Change::Conflict)]);
    b.abort_merge(&cancel).unwrap();
    assert_eq!((read(&b, "x.txt"), status(&b).merging), ("乙\n".into(), false));

    assert!(matches!(pull(&b, true), Err(Error::Conflicts)));
    let files = status(&b).files;
    let paths = [PathBuf::from("x.txt")];
    assert!(matches!(b.commit(&files, "合并", &cancel), Err(Error::Unresolved(found)) if found == paths));
    write(&b, "x.txt", "甲乙\n");
    b.commit(&status(&b).files, "合并", &cancel).unwrap();
    assert!(!status(&b).merging);
    b.push(&status(&b), &cancel).unwrap();
}

#[test]
fn looks_back_and_switches_branches() {
    if !has_git() {
        return;
    }
    let (dir, cancel) = (tempfile::tempdir().unwrap(), Cancel::default());
    let repo = new(&dir, "p", Kind::Latex);
    assert_eq!(repo.history(Path::new("main.tex"), &cancel).unwrap(), [], "还没有提交过");
    let text = "one\ntwo\nthree\nfour\n";
    write(&repo, "main.tex", text);
    commit_all(&repo, "first");
    write(&repo, "main.tex", &text.replace("two", "2"));
    commit_all(&repo, "second: 改 \"two\"");
    write(&repo, "other.tex", "x\n");
    commit_all(&repo, "other");
    git(&repo.root, &["mv", "main.tex", "新 名.tex"]);
    commit_all(&repo, "renamed");
    write(&repo, "新 名.tex", &text.replace("two", "zwei"));

    let (now, old) = (Path::new("新 名.tex"), PathBuf::from("main.tex"));
    let history = repo.history(now, &cancel).unwrap();
    let told: Vec<_> = history.iter().map(|v| (&*v.subject, v.path.clone())).collect();
    let second = "second: 改 \"two\"";
    assert_eq!(told, [("renamed", now.to_owned()), (second, old.clone()), ("first", old)]);
    assert!(history.iter().all(|v| v.author == "测试" && v.time > 1_700_000_000));
    assert_eq!(repo.at(&history[2], &cancel).unwrap().as_deref(), Some(text));
    let rows = repo.since(&history[2], now, &cancel).unwrap().unwrap();
    assert!(rows.iter().any(|row| matches!(row, Row::Line { text, .. } if text.contains("zwei"))), "{rows:?}");

    // A change that isn't committed comes along
    let names = |repo: &Repo| {
        let status = repo.status(&cancel).unwrap();
        let names: Vec<_> = status.branches.iter().map(|b| (b.name.clone(), b.remote)).collect();
        (status.branch.unwrap(), names)
    };
    assert_eq!(names(&repo), ("main".into(), vec![("main".into(), false)]));
    repo.create_branch("draft/2", &cancel).unwrap();
    assert!(read(&repo, "新 名.tex").contains("zwei"));
    assert!(matches!(repo.create_branch("draft/2", &cancel), Err(Error::Git(_))));
    assert!(matches!(repo.create_branch("a b", &cancel), Err(Error::Git(_))));
    commit_all(&repo, "zwei");
    let main = repo.status(&cancel).unwrap().branches.into_iter().find(|b| b.name == "main").unwrap();
    repo.switch(&main, &cancel).unwrap();
    assert!(read(&repo, "新 名.tex").contains('2'));
    write(&repo, "新 名.tex", "mine\n");
    let draft = repo.status(&cancel).unwrap().branches.into_iter().find(|b| b.name == "draft/2").unwrap();
    assert!(matches!(repo.switch(&draft, &cancel), Err(Error::WouldOverwrite)));
    assert_eq!((read(&repo, "新 名.tex"), names(&repo).0), ("mine\n".into(), "main".into()), "什么都没变");

    // One that only exists on the remote
    let copy = dir.path().join("copy");
    git(dir.path(), &["clone", "--quiet", "p", "copy"]);
    let copy = find(&copy).unwrap();
    assert_eq!(names(&copy), ("main".into(), vec![("main".into(), false), ("origin/draft/2".into(), true)]));
    let theirs = copy.status(&cancel).unwrap().branches.remove(1);
    copy.switch(&theirs, &cancel).unwrap();
    let status = copy.status(&cancel).unwrap();
    assert_eq!((status.branch.as_deref(), status.upstream.as_deref()), (Some("draft/2"), Some("origin/draft/2")));
    assert!(status.branches.iter().all(|branch| !branch.remote));
}

#[test]
fn merges_and_deletes_branches() {
    if !has_git() {
        return;
    }
    let (dir, cancel) = (tempfile::tempdir().unwrap(), Cancel::default());
    let repo = new(&dir, "p", Kind::Folder);
    commit_all(&repo, "first");
    let branch = |name: &str| Branch { name: name.into(), remote: false };
    let on = |name: &str, file: &str, text: &str| {
        repo.switch(&branch(name), &cancel).unwrap();
        write(&repo, file, text);
        commit_all(&repo, &format!("{name}: {file}"));
    };
    repo.create_branch("a", &cancel).unwrap();
    on("a", "a.txt", "a\n");
    repo.switch(&branch("main"), &cancel).unwrap();
    assert_eq!((repo.only_in("a", &cancel).unwrap(), repo.only_in("main", &cancel).unwrap()), (1, 0));
    // Only the other one has something new
    assert!(repo.merge(&branch("a"), &cancel).unwrap());
    assert!(!repo.merge(&branch("a"), &cancel).unwrap());
    assert_eq!((read(&repo, "a.txt"), repo.only_in("a", &cancel).unwrap()), ("a\n".into(), 0));
    // Both have
    on("a", "a.txt", "a2\n");
    on("main", "main.txt", "m\n");
    write(&repo, "a.txt", "not committed\n");
    assert!(matches!(repo.merge(&branch("a"), &cancel), Err(Error::WouldOverwrite)));
    assert!(!repo.status(&cancel).unwrap().merging);
    write(&repo, "a.txt", "a\n");
    assert!(repo.merge(&branch("a"), &cancel).unwrap());
    assert_eq!(git(&repo.root, &["log", "-1", "--format=%s"]), "Merge branch 'a'");
    // In the same place
    on("a", "a.txt", "theirs\n");
    on("main", "a.txt", "ours\n");
    assert!(matches!(repo.merge(&branch("a"), &cancel), Err(Error::Conflicts)));
    repo.abort_merge(&cancel).unwrap();
    assert_eq!(read(&repo, "a.txt"), "ours\n");

    assert!(matches!(repo.delete_branch("main", &cancel), Err(Error::Git(_))), "现在的分支删不了");
    assert_eq!(repo.only_in("a", &cancel).unwrap(), 1);
    let id = repo.delete_branch("a", &cancel).unwrap();
    assert_eq!(repo.status(&cancel).unwrap().branches, [branch("main")]);
    git(&repo.root, &["branch", "again", &id]);
    assert_eq!(git(&repo.root, &["show", "again:a.txt"]), "theirs");
}

#[test]
fn clones() {
    let names = [
        ("https://github.com/a/paper.git", "paper"),
        ("https://github.com/a/paper/ ", "paper"),
        ("git@github.com:a/paper.git", "paper"),
        ("host:paper", "paper"),
        ("C:\\work\\paper", "paper"),
    ];
    names.iter().for_each(|(url, name)| assert_eq!(clone_name(url).as_deref(), Some(*name), "{url}"));
    ["", "paper", "https://x/..", "https://x/a?b"].iter().for_each(|url| assert_eq!(clone_name(url), None, "{url}"));
    if !has_git() {
        return;
    }
    let (dir, cancel) = (tempfile::tempdir().unwrap(), Cancel::default());
    let from = new(&dir, "paper", Kind::Folder);
    commit_all(&from, "first");
    let (url, to) = (from.root.to_string_lossy().into_owned(), dir.path().join("to 1"));
    std::fs::create_dir(&to).unwrap();
    let copy = clone(&url, &to, &cancel).unwrap();
    // Git for Windows may be set to change the line ends
    let text = read(&copy, "main.tex").replace("\r\n", "\n");
    assert_eq!((copy.root.clone(), text), (to.join("paper"), read(&from, "main.tex")));
    assert!(matches!(clone(&url, &to, &cancel), Err(Error::Exists(path)) if path == copy.root));
    assert!(copy.root.join("main.tex").exists());
    let wrong = dir.path().join("none/nothing");
    assert!(matches!(clone(wrong.to_str().unwrap(), &to, &cancel), Err(Error::Git(_))));
    assert!(!to.join("nothing").exists());
}
