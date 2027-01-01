//! Things shared by the whole program: program state, crash recovery, open windows.

use std::io;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use gpui_kit::*;
use host::state::State;
use overglyph_core::file::{self, Format};
use overglyph_core::project::{self, Project};
use overglyph_core::recovery::{Draft, Orphan, Recovery};
use overglyph_core::settings::{Interface, Key, Look, Problem, Settings};
use overglyph_quarto::preview::Preview;
use serde::Serialize;
use serde_json::Value;

use crate::workspace::Workspace;

/// How many projects to remember.
const MAX_PROJECTS: usize = 50;

/// Things shared by the whole program.
pub struct Session {
    state: Option<State>,
    /// Crash recovery; `None` when its folder can't be used.
    pub recovery: Option<Drafts>,
    /// The open windows.
    pub windows: Vec<(AnyWindowHandle, WeakEntity<Workspace>)>,
    settings: Settings,
    /// The settings file; without one, settings only last for this run.
    settings_file: Option<PathBuf>,
    /// The settings file's contents as last read or written.
    settings_text: Option<String>,
    /// Projects opened before, most recent first.
    projects: Vec<Project>,
    /// Watch the open folders to notice changes automatically. Off in tests.
    pub watch: bool,
    /// Ask whether to trust a folder when opening it. Off in tests.
    pub ask: bool,
    next_id: u64,
    /// Running live previews, to be stopped on exit.
    previews: Vec<Weak<Preview>>,
}

impl Global for Session {}

impl Session {
    /// Registers a live preview to be stopped when the program exits.
    pub fn watch_preview(&mut self, preview: &Rc<Preview>) {
        self.previews.retain(|one| one.strong_count() > 0);
        self.previews.push(Rc::downgrade(preview));
    }

    /// Stops all live previews.
    pub fn stop_previews(&mut self) {
        self.previews.drain(..).filter_map(|one| one.upgrade()).for_each(|one| one.stop());
    }

    /// `state` and `recovery` are optional; without them, state is not remembered and nothing can be recovered.
    pub fn new(state: Option<State>, recovery: Option<Recovery>) -> Session {
        let settings = state.as_ref().map(old_settings).unwrap_or_default();
        // One unreadable entry does not affect the others
        let projects = state.as_ref().and_then(|s| s.get("projects")?.as_array()).into_iter().flatten();
        let projects = projects.filter_map(|p| serde_json::from_value(p.clone()).ok()).collect();
        Session {
            settings,
            settings_file: None,
            settings_text: None,
            projects,
            state,
            recovery: recovery.map(Drafts::start),
            windows: vec![],
            watch: false,
            ask: false,
            next_id: 0,
            previews: vec![],
        }
    }

    /// The current settings.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Where the settings file is.
    pub fn settings_file(&self) -> Option<&Path> {
        self.settings_file.as_deref()
    }

    /// Reads settings from this file and saves them there from now on; returns the problems in it.
    pub fn use_settings(&mut self, file: PathBuf) -> Vec<Problem> {
        self.settings_file = Some(file);
        self.load_settings().unwrap_or_default()
    }

    /// Reads the settings file again and returns the problems in it; `None` if it can't be read or has not changed.
    pub fn load_settings(&mut self) -> Option<Vec<Problem>> {
        let text = file::load(self.settings_file.as_deref()?).ok()?.text;
        if self.settings_text.as_ref() == Some(&text) {
            return None;
        }
        let (settings, problems) = self.settings.read(&text);
        (self.settings, self.settings_text) = (settings, Some(text));
        Some(problems)
    }

    /// Changes some settings and saves them to the file. If saving fails, they still apply for this run.
    pub fn change_settings(&mut self, keys: &[Key], change: impl FnOnce(&mut Settings)) -> io::Result<()> {
        // The user may have just changed it elsewhere, so read it first
        self.load_settings();
        change(&mut self.settings);
        let Some(path) = &self.settings_file else { return Ok(()) };
        let (text, format) = match file::load(path) {
            Ok(loaded) => (loaded.text, loaded.format),
            Err(file::LoadError::Io(e)) if e.kind() == io::ErrorKind::NotFound => (String::new(), Format::default()),
            Err(e) => return Err(io::Error::other(e.to_string())),
        };
        let new = self.settings.write(&text, keys, crate::settings::help);
        let new = new.ok_or_else(|| io::Error::other(i18n::t(i18n::Msg::SettingsBroken)))?;
        if new != text {
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder)?;
            }
            file::save(path, &new, format)?;
        }
        self.settings_text = Some(new);
        Ok(())
    }

    /// An id for a document, never repeated within one run.
    pub fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Reads one state entry.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.state.as_ref()?.get(key)
    }

    /// Remembers one state entry.
    pub fn set(&mut self, key: &str, value: impl Serialize) -> io::Result<()> {
        // Paths that are not UTF-8 can't be stored in JSON
        let value = serde_json::to_value(value).map_err(io::Error::other)?;
        self.state.as_mut().map_or(Ok(()), |s| s.set(key, value))
    }

    /// Projects opened before, most recent first.
    pub fn projects(&self) -> &[Project] {
        &self.projects
    }

    /// A project remembered from before.
    pub fn project(&self, path: &Path) -> Option<&Project> {
        self.projects.iter().find(|p| p.path == path)
    }

    /// Remembers a project; `opened` means it was just opened, which moves it to the front.
    pub fn remember_project(&mut self, project: Project, opened: bool) -> io::Result<()> {
        let at = self.projects.iter().position(|p| p.path == project.path);
        if let Some(at) = at {
            self.projects.remove(at);
        }
        self.projects.insert(at.filter(|_| !opened).unwrap_or(0), project);
        self.projects.truncate(MAX_PROJECTS);
        let projects = self.projects.clone();
        self.set("projects", projects)
    }

    /// Whether the user trusts the folder this file is in, so it may be built.
    pub fn trusts(&self, file: &Path) -> bool {
        self.folders("trusted").iter().any(|folder| project::contains(folder, file))
    }

    /// Remembers that the user trusts this folder.
    pub fn trust(&mut self, folder: &Path) -> io::Result<()> {
        let mut trusted = self.get("trusted").and_then(Value::as_array).cloned().unwrap_or_default();
        trusted.push(serde_json::to_value(folder).map_err(io::Error::other)?);
        self.set("trusted", trusted)
    }

    /// Whether to ask about trust when this folder has just been opened. Folders the user declined to trust are not
    /// asked about again; the user's home folder and whole disks are too broad, so we don't bring those up either.
    pub fn should_ask_trust(&self, folder: &Path) -> bool {
        let wide = folder.parent().is_none() || std::env::home_dir().is_some_and(|home| home == folder);
        self.ask && !wide && !self.trusts(folder) && !self.folders("declined").iter().any(|other| other == folder)
    }

    /// Remembers that the user does not trust this folder, so it is not asked about next time.
    pub fn decline_trust(&mut self, folder: &Path) -> io::Result<()> {
        let mut folders = self.folders("declined");
        if !folders.iter().any(|other| other == folder) {
            folders.push(folder.to_owned());
        }
        self.set("declined", folders)
    }

    fn folders(&self, key: &str) -> Vec<PathBuf> {
        self.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(path_from).collect()
    }

    /// Whether Git may run in a repository. This can be allowed on its own, without also trusting the code inside;
    /// trusting a folder for builds of course allows it too.
    pub fn allows_git(&self) -> impl Fn(&Path) -> bool + Send + use<> {
        let (repos, trusted) = (self.folders("git"), self.folders("trusted"));
        move |repo| {
            repos.iter().any(|other| other == repo) || trusted.iter().any(|folder| project::contains(folder, repo))
        }
    }

    /// Remembers that the user allows running Git in this repository.
    pub fn allow_git(&mut self, folder: &Path) -> io::Result<()> {
        let mut folders = self.folders("git");
        if !folders.iter().any(|other| other == folder) {
            folders.push(folder.to_owned());
        }
        self.set("git", folders)
    }

    /// Whether recovery is working at the moment.
    pub fn recovery_works(&self) -> bool {
        self.recovery.as_ref().is_some_and(|r| !r.failed.load(Ordering::Relaxed))
    }
}

/// Earlier versions kept these choices in the program state.
fn old_settings(state: &State) -> Settings {
    let on = |key: &str| state.get(key).and_then(Value::as_bool);
    let language = state.get("lang").and_then(Value::as_str);
    Settings {
        wrap: on("wrap").unwrap_or(true),
        auto_build: on("auto_build").unwrap_or(true),
        auto_save: on("auto_save").unwrap_or(true),
        preview: on("preview").unwrap_or(true),
        sync: on("sync").unwrap_or(true),
        theme: on("dark").map_or(Look::Auto, |dark| if dark { Look::Dark } else { Look::Light }),
        language: match language {
            Some("zh") => Interface::Zh,
            Some("en") => Interface::En,
            _ => Interface::Auto,
        },
        ..Settings::default()
    }
}

enum Job {
    Write(u64, Draft),
    Remove(u64),
    Clean(Vec<Orphan>),
    Flush(Sender<()>),
}

/// The thread that writes recovery files. All writes and deletes go through one queue, so a write followed by a delete
/// never gets reordered.
pub struct Drafts {
    jobs: Sender<Job>,
    failed: Arc<AtomicBool>,
}

impl Drafts {
    fn start(recovery: Recovery) -> Drafts {
        let (jobs, queue) = channel();
        let failed = Arc::new(AtomicBool::new(false));
        std::thread::spawn({
            let failed = failed.clone();
            move || run(&recovery, &queue, &failed)
        });
        Drafts { jobs, failed }
    }

    fn send(&self, job: Job) {
        if self.jobs.send(job).is_err() {
            self.failed.store(true, Ordering::Relaxed);
        }
    }

    /// Stores a copy of unsaved content.
    pub fn write(&self, id: u64, draft: Draft) {
        self.send(Job::Write(id, draft));
    }

    /// The content has been saved or discarded.
    pub fn remove(&self, id: u64) {
        self.send(Job::Remove(id));
    }

    /// Content left over from earlier has been stored again, so the old copies can be deleted.
    pub fn clean(&self, orphans: Vec<Orphan>) {
        self.send(Job::Clean(orphans));
    }

    /// Waits for everything queued so far, for at most two seconds. Call it before exiting, or discarded content will
    /// show up again next time.
    pub fn flush(&self) {
        let (done, wait) = channel();
        self.send(Job::Flush(done));
        let _ = wait.recv_timeout(Duration::from_secs(2));
    }
}

fn run(recovery: &Recovery, queue: &Receiver<Job>, failed: &AtomicBool) {
    for job in queue {
        match job {
            Job::Write(id, draft) => failed.store(recovery.write(id, &draft).is_err(), Ordering::Relaxed),
            Job::Remove(id) => {
                if recovery.remove(id).is_err() {
                    failed.store(true, Ordering::Relaxed);
                }
            }
            // If one of them failed to be written, the old copy is the only one, so keep it
            Job::Clean(orphans) => {
                if !failed.load(Ordering::Relaxed) {
                    for orphan in orphans {
                        let _ = orphan.remove();
                    }
                }
            }
            Job::Flush(done) => {
                let _ = done.send(());
            }
        }
    }
}

/// A path from the state.
pub fn path_from(value: &Value) -> Option<PathBuf> {
    serde_json::from_value(value.clone()).ok()
}
