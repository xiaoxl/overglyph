//! 用本机的 Git 走一遍：新建、提交、推送、拉取、合并。没有装 Git 时跳过。

use std::path::{Path, PathBuf};
use std::process::Command;

use overglyph_core::project::Kind;
use overglyph_git::diff::Row;
use overglyph_git::{Cancel, Change, Error, File, Repo, find, init};
use tempfile::TempDir;

fn has_git() -> bool {
    let found = Command::new("git").arg("--version").output().is_ok();
    if !found {
        eprintln!("没有 git，跳过");
    }
    found
}

/// git 会当成通配符的名字；Windows 的文件名里不能有星号。
const ODD: &str = if cfg!(windows) { "[x] [ab].txt" } else { "[x]*.txt" };

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git").current_dir(dir).args(args).output().unwrap();
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// 只在这个仓库里设好名字，不受本机设置的影响。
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

    // 改、删、改名，以及别人在终端里暂存过的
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

    // 各自新建的仓库，没有共同的历史
    write(&b, "b.txt", "b\n");
    commit_all(&b, "b1");
    b.connect(bare.to_str().unwrap(), &cancel).unwrap();
    assert!(matches!(b.push(&status(&b), &cancel), Err(Error::Rejected)));
    assert!(matches!(pull(&b, false), Err(Error::Diverged)));
    assert!(pull(&b, true).unwrap());
    assert_eq!((read(&b, "x.txt"), status(&b).ahead), ("一\n".into(), 2));
    b.push(&status(&b), &cancel).unwrap();

    // 只有远程有新的
    assert!(pull(&a, false).unwrap());
    assert!(!pull(&a, false).unwrap());
    assert_eq!(read(&a, "b.txt"), "b\n");

    // 空的仓库直接拿到远程的内容
    let c = dir.path().join("c");
    std::fs::create_dir(&c).unwrap();
    let c = init(&c, Kind::Folder, &cancel).unwrap();
    git(&c.root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    std::fs::remove_file(c.root.join(".gitignore")).unwrap();
    c.connect(bare.to_str().unwrap(), &cancel).unwrap();
    assert!(pull(&c, false).unwrap());
    assert!(c.root.join("x.txt").exists() && status(&c).files.is_empty());

    // 两边改了同一行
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
