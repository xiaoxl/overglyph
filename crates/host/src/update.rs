//! Replaces the program with the newest release on GitHub.
//!
//! Nothing is asked or downloaded until the user wants it. The download is checked against the SHA-256 that GitHub
//! gives for it. Windows lets a running program be renamed, so the files are swapped right away, and if one can't be,
//! all go back. The old ones are deleted as soon as the old program has ended.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::process::{self, Cancel, Failure};

/// Where everything is, in a folder next to the program.
const FOLDER: &str = ".overglyph-update-";
/// The download, in that folder.
const ZIP: &str = "new.zip";
/// A download that hasn't grown for this long was left behind.
const ABANDONED: Duration = Duration::from_secs(3600);
/// Tells the new program which process it has to wait for. Not a variable, which everything it starts would get too.
const AFTER: &str = "--after-update=";
/// What belongs to the program. If this one is next to it, the folder is the one from the release.
const COMPANION: &str = if cfg!(windows) { "overglyph-cli.exe" } else { "overglyph-cli" };
/// The program in the release.
const PROGRAM: &str = if cfg!(windows) { "Overglyph.exe" } else { "Overglyph" };

/// Why there is no update.
#[derive(Debug)]
pub enum Error {
    /// Nothing has been released yet.
    NoRelease,
    /// Cancelled.
    Cancelled,
    /// The download is not what GitHub says it should be.
    Damaged,
    /// Could not reach GitHub; with the reason.
    Network(String),
    /// The files can't be replaced; with the reason.
    Files(io::Error),
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Files(e)
    }
}

/// Where to look.
#[derive(Clone, Debug)]
pub struct Source {
    /// Says which release is the newest.
    pub newest: String,
    /// Downloads have to begin with this.
    pub downloads: String,
    /// How the file for this system ends.
    pub ending: String,
}

impl Default for Source {
    fn default() -> Self {
        // A build for trying this out may have another place compiled in, with both below it
        if let Some(place) = option_env!("OVERGLYPH_UPDATES") {
            let ending = ".zip".into();
            return Self { newest: format!("{place}/latest.json"), downloads: format!("{place}/"), ending };
        }
        Self {
            newest: "https://api.github.com/repos/xiaoxl/overglyph/releases/latest".into(),
            downloads: "https://github.com/xiaoxl/overglyph/releases/download/".into(),
            ending: if cfg!(all(windows, target_arch = "x86_64")) { "-windows-x64.zip" } else { "-none" }.into(),
        }
    }
}

/// A release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// Such as `0.1.16`.
    pub version: String,
    /// The web page about it.
    pub page: String,
    /// What to download; `None` if there is nothing for this system.
    pub file: Option<Download>,
}

/// A file to download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Download {
    url: String,
    sha256: String,
    /// In bytes.
    pub size: u64,
}

impl Release {
    /// Whether it is newer than `version`.
    pub fn is_newer_than(&self, version: &str) -> bool {
        numbers(&self.version) > numbers(version)
    }
}

fn numbers(version: &str) -> Vec<u32> {
    version.split(['.', '-']).map_while(|part| part.parse().ok()).collect()
}

/// `curl` has been part of Windows since 2018, and uses the certificates of the system.
fn curl() -> Command {
    let system = std::env::var_os("SystemRoot").map(|root| PathBuf::from(root).join("System32/curl.exe"));
    let mut command = Command::new(system.filter(|path| path.is_file()).unwrap_or_else(|| "curl".into()));
    command.args(["--silent", "--show-error", "--location", "--connect-timeout", "20"]);
    command.args(["--speed-limit", "1", "--speed-time", "60"]);
    command
}

fn fetch(mut command: Command, cancel: &Cancel) -> Result<String, Error> {
    command.args(["--write-out", "\n%{http_code}"]);
    let output = process::output(command, b"", cancel).map_err(|e| match e {
        Failure::NotFound => Error::Network("curl was not found".into()),
        Failure::Cancelled => Error::Cancelled,
        Failure::Io(e) => Error::Network(e.to_string()),
    })?;
    if !output.ok {
        return Err(Error::Network(String::from_utf8_lossy(&output.err).trim().to_owned()));
    }
    let said = String::from_utf8_lossy(&output.out);
    match said.rsplit_once('\n') {
        Some((text, "200")) => Ok(text.to_owned()),
        Some((_, "404")) => Err(Error::NoRelease),
        Some((_, code)) => Err(Error::Network(format!("HTTP {code}"))),
        None => Err(Error::Network(String::new())),
    }
}

/// The newest release. Drafts and previews don't count.
pub fn newest(source: &Source, cancel: &Cancel) -> Result<Release, Error> {
    let mut command = curl();
    command.args(["--max-time", "60", "--header", "Accept: application/vnd.github+json", &source.newest]);
    let text = fetch(command, cancel)?;
    let odd = || Error::Network("unexpected answer".into());
    let said: Value = serde_json::from_str(&text).map_err(|_| odd())?;
    let version = said["tag_name"].as_str().ok_or_else(odd)?.trim_start_matches('v').to_owned();
    // It becomes part of a file name
    if numbers(&version).is_empty() || !version.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c)) {
        return Err(odd());
    }
    let file = said["assets"].as_array().into_iter().flatten().find_map(|asset| {
        let url = asset["browser_download_url"].as_str()?;
        let ours = url.starts_with(&source.downloads) && url.ends_with(&source.ending);
        let sha256 = asset["digest"].as_str()?.strip_prefix("sha256:")?.to_lowercase();
        ours.then(|| Download { url: url.to_owned(), sha256, size: asset["size"].as_u64().unwrap_or(0) })
    });
    let page = said["html_url"].as_str().unwrap_or_default().to_owned();
    Ok(Release { version, page, file })
}

/// An update that is being downloaded.
#[derive(Clone, Debug)]
pub struct Update {
    program: PathBuf,
    folder: PathBuf,
    file: Download,
}

impl Update {
    /// Will replace `program`. `None` if there is nothing for this system.
    pub fn new(program: &Path, release: &Release) -> Option<Self> {
        let folder = program.parent()?.join(format!("{FOLDER}{}", release.version));
        Some(Self { program: program.to_owned(), folder, file: release.file.clone()? })
    }

    fn zip(&self) -> PathBuf {
        self.folder.join(ZIP)
    }

    /// How much has been downloaded, from 0 to 1.
    pub fn progress(&self) -> f32 {
        let have = fs::metadata(self.zip()).map_or(0, |file| file.len());
        (have as f32 / self.file.size.max(1) as f32).min(1.)
    }

    /// Downloads, checks and puts in place. If it fails, everything is as before.
    pub fn install(&self, cancel: &Cancel) -> Result<(), Error> {
        let _ = fs::remove_dir_all(&self.folder);
        // Also shows whether the folder can be written to, before downloading anything
        fs::create_dir_all(&self.folder)?;
        let done = self.try_install(cancel);
        if done.is_err() {
            let _ = fs::remove_dir_all(&self.folder);
        }
        done
    }

    fn try_install(&self, cancel: &Cancel) -> Result<(), Error> {
        let mut command = curl();
        command.arg("--output").arg(self.zip()).arg(&self.file.url);
        fetch(command, cancel)?;
        if sha256(&self.zip())? != self.file.sha256 {
            return Err(Error::Damaged);
        }
        let files = unpack(&self.zip(), &self.folder.join("new"))?;
        if !files.iter().any(|name| name == PROGRAM) {
            return Err(Error::Damaged);
        }
        if cancel.cancelled() {
            return Err(Error::Cancelled);
        }
        self.swap(&files)?;
        let _ = fs::remove_file(self.zip());
        Ok(())
    }

    /// Exchanges the files; the old ones end up in `old`.
    fn swap(&self, files: &[String]) -> Result<(), Error> {
        let (new, old) = (self.folder.join("new"), self.folder.join("old"));
        fs::create_dir_all(&old)?;
        let home = self.program.parent().unwrap_or(Path::new(""));
        // Someone may have put only the program somewhere, and the other files there are not ours
        let whole = home.join(COMPANION).is_file();
        let mut moved: Vec<(PathBuf, PathBuf)> = vec![];
        let result = files.iter().filter(|name| whole || *name == PROGRAM).try_for_each(|name| {
            // The user may have renamed the program
            let to = if name == PROGRAM { self.program.clone() } else { home.join(name) };
            if to.exists() {
                fs::rename(&to, old.join(name))?;
                moved.push((old.join(name), to.clone()));
            }
            fs::rename(new.join(name), to)
        });
        if result.is_err() {
            for (from, to) in moved.iter().rev() {
                let _ = fs::remove_file(to);
                let _ = fs::rename(from, to);
            }
        }
        Ok(result?)
    }
}

/// The SHA-256 of a file, as 64 digits.
pub fn sha256(path: &Path) -> io::Result<String> {
    let (mut file, mut sha, mut part) = (fs::File::open(path)?, Sha256::new(), vec![0; 1 << 16]);
    loop {
        match file.read(&mut part)? {
            0 => break,
            n => sha.update(&part[..n]),
        }
    }
    Ok(sha.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Unpacks the files, which are all in one folder, and returns their names.
fn unpack(zip: &Path, to: &Path) -> Result<Vec<String>, Error> {
    let odd = |_| Error::Damaged;
    fs::create_dir_all(to)?;
    let mut zip = zip::ZipArchive::new(fs::File::open(zip)?).map_err(odd)?;
    let mut names = vec![];
    for index in 0..zip.len() {
        let mut file = zip.by_index(index).map_err(odd)?;
        if file.is_dir() {
            continue;
        }
        let path = file.enclosed_name().ok_or(Error::Damaged)?;
        let name = path.file_name().and_then(|name| name.to_str()).ok_or(Error::Damaged)?.to_owned();
        let mut target = fs::File::create(to.join(&name))?;
        io::copy(&mut file, &mut target)?;
        #[cfg(unix)]
        if let Some(mode) = file.unix_mode() {
            target.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(mode & 0o777))?;
        }
        target.sync_all()?;
        names.push(name);
    }
    Ok(names)
}

/// Starts the new program, which waits until this one has ended.
pub fn restart(program: &Path) -> io::Result<()> {
    Command::new(program).arg(format!("{AFTER}{}", std::process::id())).spawn().map(drop)
}

/// Call this first thing in the program, before it reads any of its files: after an update, waits for the old program
/// to end. Then deletes what is left of old versions, in the background. `args` are those of the program; what
/// [`restart`] added is taken out.
pub fn finish(program: &Path, args: &mut Vec<OsString>) {
    use sysinfo::{Pid, ProcessesToUpdate, System};
    let before = args.first().and_then(|arg| arg.to_str()?.strip_prefix(AFTER)?.parse().ok());
    if let Some(before) = before.map(Pid::from_u32) {
        args.remove(0);
        let mut system = System::new();
        for _ in 0..200 {
            system.refresh_processes(ProcessesToUpdate::Some(&[before]), true);
            if system.process(before).is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let left = leftovers(program);
    if !left.is_empty() {
        std::thread::spawn(move || {
            for _ in 0..20 {
                // Another window of the old version may still be open; then it is done at a later start
                if left.iter().filter(|folder| fs::remove_dir_all(folder).is_err() && folder.exists()).count() == 0 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        });
    }
}

fn leftovers(program: &Path) -> Vec<PathBuf> {
    let inside = program.parent().and_then(|home| fs::read_dir(home).ok()).into_iter().flatten().flatten();
    let ours = inside.filter(|entry| entry.file_name().to_string_lossy().starts_with(FOLDER)).map(|entry| entry.path());
    // The download is deleted last, so as long as it is there, another window may still be busy with it
    let busy = |folder: &PathBuf| {
        let changed = fs::metadata(folder.join(ZIP)).and_then(|zip| zip.modified());
        changed.is_ok_and(|at| at.elapsed().is_ok_and(|ago| ago < ABANDONED))
    };
    ours.filter(|folder| !busy(folder)).collect()
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::TcpListener;

    use super::*;

    /// A web server with these pages.
    fn serve(pages: Vec<(String, Vec<u8>)>, listener: TcpListener) {
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
                let asked = lines.next().unwrap_or_default();
                lines.take_while(|line| !line.is_empty()).for_each(drop);
                let name = asked.split(' ').nth(1).unwrap_or_default();
                let page = pages.iter().find(|(page, _)| page == name);
                let (code, body) = page.map_or((404, &[][..]), |(_, body)| (200, body));
                let head = format!("HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = (&stream).write_all(head.as_bytes()).and_then(|()| (&stream).write_all(body));
            }
        });
    }

    fn zipped(files: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(io::Cursor::new(vec![]));
        for (name, text) in files {
            zip.start_file(format!("Overglyph/{name}"), zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn replaces_the_program() {
        let dir = tempfile::tempdir().unwrap();
        let zip = zipped(&[(PROGRAM, "new"), (COMPANION, "new cli"), ("LICENSE", "new license")]);
        fs::write(dir.path().join("zip"), &zip).unwrap();
        let sum = sha256(&dir.path().join("zip")).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let home = format!("http://{}", listener.local_addr().unwrap());
        let answer = |sum: &str| {
            let asset = |name: &str| {
                serde_json::json!({"browser_download_url": format!("{home}/files/{name}"), "size": zip.len(),
                    "digest": format!("sha256:{sum}")})
            };
            let assets = [asset("a-other.zip"), asset("a-this.zip")];
            serde_json::json!({"tag_name": "v0.2.10", "html_url": "page", "assets": assets}).to_string().into_bytes()
        };
        let pages = vec![
            ("/newest".to_owned(), answer(&sum)),
            ("/bad".to_owned(), answer(&"0".repeat(64))),
            ("/files/a-this.zip".to_owned(), zip.clone()),
        ];
        serve(pages, listener);
        let source = |page: &str| Source {
            newest: format!("{home}/{page}"),
            downloads: format!("{home}/files/"),
            ending: "-this.zip".into(),
        };
        let cancel = Cancel::default();
        assert!(matches!(newest(&source("none"), &cancel), Err(Error::NoRelease)));
        let release = newest(&source("newest"), &cancel).unwrap();
        assert!(release.is_newer_than("0.2.9") && !release.is_newer_than("0.2.10") && !release.is_newer_than("1.0"));
        let strict = Source { downloads: "https://github.com/".into(), ..source("newest") };
        assert_eq!(newest(&strict, &cancel).unwrap().file, None, "别处的文件不下载");

        let write = |home: &Path, files: &[(&str, &str)]| {
            fs::create_dir_all(home).unwrap();
            files.iter().for_each(|(name, text)| fs::write(home.join(name), text).unwrap());
        };
        let read = |home: &Path, name: &str| fs::read_to_string(home.join(name)).unwrap();
        // The whole folder, with the program renamed
        let whole = dir.path().join("whole");
        write(&whole, &[("mine.exe", "old"), (COMPANION, "old cli"), ("paper.tex", "text")]);
        let program = whole.join("mine.exe");
        let bad = newest(&source("bad"), &cancel).unwrap();
        assert!(matches!(Update::new(&program, &bad).unwrap().install(&cancel), Err(Error::Damaged)));
        assert_eq!((read(&whole, "mine.exe"), leftovers(&program).len()), ("old".into(), 0), "什么都没变");
        let update = Update::new(&program, &release).unwrap();
        update.install(&cancel).unwrap();
        assert_eq!((read(&whole, "mine.exe"), read(&whole, COMPANION)), ("new".into(), "new cli".into()));
        assert_eq!((read(&whole, "LICENSE"), read(&whole, "paper.tex")), ("new license".into(), "text".into()));
        let busy = whole.join(format!("{FOLDER}0.3.0"));
        write(&busy, &[(ZIP, "half")]);
        assert_eq!(leftovers(&program), std::slice::from_ref(&update.folder), "正在下载的不动");
        fs::remove_dir_all(busy).unwrap();
        finish(&program, &mut vec![]);
        for _ in 0..50 {
            if leftovers(&program).is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(fs::read_dir(&whole).unwrap().count(), 4, "旧版本不留");

        // Only the program, among other files
        let alone = dir.path().join("alone");
        write(&alone, &[(PROGRAM, "old"), ("LICENSE", "of something else")]);
        Update::new(&alone.join(PROGRAM), &release).unwrap().install(&cancel).unwrap();
        assert_eq!((read(&alone, PROGRAM), read(&alone, "LICENSE")), ("new".into(), "of something else".into()));

        // One that can't be replaced: the others go back
        let stuck = dir.path().join("stuck");
        write(&stuck, &[(PROGRAM, "old"), (COMPANION, "old cli")]);
        let update = Update::new(&stuck.join(PROGRAM), &release).unwrap();
        write(&update.folder.join("new"), &[(PROGRAM, "new")]);
        assert!(update.swap(&[PROGRAM.to_owned(), COMPANION.to_owned()]).is_err());
        assert_eq!((read(&stuck, PROGRAM), read(&stuck, COMPANION)), ("old".into(), "old cli".into()));
    }

    /// A program can be replaced while it is running, which is what this relies on.
    #[test]
    fn a_running_program_can_be_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join(PROGRAM);
        let (from, args) = if cfg!(windows) {
            (
                PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/ping.exe"),
                ["-n", "20", "127.0.0.1"],
            )
        } else {
            (PathBuf::from("/bin/sleep"), ["20", "0", "0"])
        };
        fs::copy(from, &program).unwrap();
        let mut command = Command::new(&program);
        process::hide(&mut command);
        let mut running = command.args(args).stdout(std::process::Stdio::null()).spawn().unwrap();
        let file = Download { url: String::new(), sha256: String::new(), size: 0 };
        let release = Release { version: "9".into(), page: String::new(), file: Some(file) };
        let update = Update::new(&program, &release).unwrap();
        fs::create_dir_all(update.folder.join("new")).unwrap();
        fs::write(update.folder.join("new").join(PROGRAM), "new").unwrap();
        update.swap(&[PROGRAM.to_owned()]).unwrap();
        assert_eq!(fs::read_to_string(&program).unwrap(), "new");
        assert!(running.try_wait().unwrap().is_none(), "旧的还在运行");
        running.kill().unwrap();
        running.wait().unwrap();
        let mut args = vec![format!("{AFTER}{}", running.id()).into(), "a.tex".into()];
        finish(&program, &mut args);
        assert_eq!(args, ["a.tex"]);
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
