//! 整个程序共用的东西：程序状态、崩溃恢复、打开着的窗口。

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

/// 记住多少个项目。
const MAX_PROJECTS: usize = 50;

/// 整个程序共用的东西。
pub struct Session {
    state: Option<State>,
    /// 崩溃恢复；文件夹用不了时是 `None`。
    pub recovery: Option<Drafts>,
    /// 打开着的窗口。
    pub windows: Vec<(AnyWindowHandle, WeakEntity<Workspace>)>,
    settings: Settings,
    /// 设置文件；没有就只在这次运行里有效。
    settings_file: Option<PathBuf>,
    /// 上次读到或写下的设置文件内容。
    settings_text: Option<String>,
    /// 打开过的项目，最近的在前。
    projects: Vec<Project>,
    /// 盯着打开的文件夹，自动发现变化。测试里不开。
    pub watch: bool,
    /// 打开文件夹时问要不要信任。测试里不开。
    pub ask: bool,
    next_id: u64,
    /// 正在运行的实时预览，退出时要结束。
    previews: Vec<Weak<Preview>>,
}

impl Global for Session {}

impl Session {
    /// 记下一个实时预览，退出程序时一起结束。
    pub fn watch_preview(&mut self, preview: &Rc<Preview>) {
        self.previews.retain(|one| one.strong_count() > 0);
        self.previews.push(Rc::downgrade(preview));
    }

    /// 结束所有实时预览。
    pub fn stop_previews(&mut self) {
        self.previews.drain(..).filter_map(|one| one.upgrade()).for_each(|one| one.stop());
    }

    /// `state` 和 `recovery` 可以没有，那时不记住状态、不能恢复。
    pub fn new(state: Option<State>, recovery: Option<Recovery>) -> Session {
        let settings = state.as_ref().map(old_settings).unwrap_or_default();
        // 有一条读不懂，不影响其他的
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

    /// 现在的设置。
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// 设置文件在哪里。
    pub fn settings_file(&self) -> Option<&Path> {
        self.settings_file.as_deref()
    }

    /// 从这个文件读设置，以后也存在这里；返回里面的问题。
    pub fn use_settings(&mut self, file: PathBuf) -> Vec<Problem> {
        self.settings_file = Some(file);
        self.load_settings().unwrap_or_default()
    }

    /// 重新读设置文件，返回里面的问题；读不到或者没有变时是 `None`。
    pub fn load_settings(&mut self) -> Option<Vec<Problem>> {
        let text = file::load(self.settings_file.as_deref()?).ok()?.text;
        if self.settings_text.as_ref() == Some(&text) {
            return None;
        }
        let (settings, problems) = self.settings.read(&text);
        (self.settings, self.settings_text) = (settings, Some(text));
        Some(problems)
    }

    /// 改几项设置并存进文件。没存成时，这次运行里仍然有效。
    pub fn change_settings(&mut self, keys: &[Key], change: impl FnOnce(&mut Settings)) -> io::Result<()> {
        // 用户可能刚在别处改过，先读进来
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

    /// 文档的编号，一次运行内不重复。
    pub fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// 读一项状态。
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.state.as_ref()?.get(key)
    }

    /// 记住一项状态。
    pub fn set(&mut self, key: &str, value: impl Serialize) -> io::Result<()> {
        // 不是 UTF-8 的路径存不进 JSON
        let value = serde_json::to_value(value).map_err(io::Error::other)?;
        self.state.as_mut().map_or(Ok(()), |s| s.set(key, value))
    }

    /// 打开过的项目，最近的在前。
    pub fn projects(&self) -> &[Project] {
        &self.projects
    }

    /// 以前记住的一个项目。
    pub fn project(&self, path: &Path) -> Option<&Project> {
        self.projects.iter().find(|p| p.path == path)
    }

    /// 记住一个项目；`opened` 表示刚打开，排到最前面。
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

    /// 用户信任这个文件所在的文件夹，可以编译。
    pub fn trusts(&self, file: &Path) -> bool {
        self.folders("trusted").iter().any(|folder| project::contains(folder, file))
    }

    /// 记住用户信任这个文件夹。
    pub fn trust(&mut self, folder: &Path) -> io::Result<()> {
        let mut trusted = self.get("trusted").and_then(Value::as_array).cloned().unwrap_or_default();
        trusted.push(serde_json::to_value(folder).map_err(io::Error::other)?);
        self.set("trusted", trusted)
    }

    /// 刚打开这个文件夹，要不要问信不信任。说过不信任的不再问；
    /// 用户的主文件夹和整个磁盘范围太大，也不主动问。
    pub fn should_ask_trust(&self, folder: &Path) -> bool {
        let wide = folder.parent().is_none() || std::env::home_dir().is_some_and(|home| home == folder);
        self.ask && !wide && !self.trusts(folder) && !self.folders("declined").iter().any(|other| other == folder)
    }

    /// 记住用户不信任这个文件夹，下次打开不再问。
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

    /// 能不能在一个仓库里运行 Git。可以单独允许，不必连里面的代码也信任；信任编译的当然也可以。
    pub fn allows_git(&self) -> impl Fn(&Path) -> bool + Send + use<> {
        let (repos, trusted) = (self.folders("git"), self.folders("trusted"));
        move |repo| {
            repos.iter().any(|other| other == repo) || trusted.iter().any(|folder| project::contains(folder, repo))
        }
    }

    /// 记住用户允许在这个仓库里运行 Git。
    pub fn allow_git(&mut self, folder: &Path) -> io::Result<()> {
        let mut folders = self.folders("git");
        if !folders.iter().any(|other| other == folder) {
            folders.push(folder.to_owned());
        }
        self.set("git", folders)
    }

    /// 恢复功能现在是不是好的。
    pub fn recovery_works(&self) -> bool {
        self.recovery.as_ref().is_some_and(|r| !r.failed.load(Ordering::Relaxed))
    }
}

/// 以前的版本把这些选择记在程序状态里。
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

/// 写恢复文件的线程。所有写和删都排在一个队列里，所以先写后删不会颠倒。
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

    /// 存一份没保存的内容。
    pub fn write(&self, id: u64, draft: Draft) {
        self.send(Job::Write(id, draft));
    }

    /// 已经保存或放弃。
    pub fn remove(&self, id: u64) {
        self.send(Job::Remove(id));
    }

    /// 以前留下的内容已经重新存好，可以删掉旧的了。
    pub fn clean(&self, orphans: Vec<Orphan>) {
        self.send(Job::Clean(orphans));
    }

    /// 等前面的都做完，最多等两秒。退出前调用，否则已经放弃的内容下次又会冒出来。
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
            // 有一份没写成功时，旧的就是唯一的一份，留着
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

/// 状态里的一个路径。
pub fn path_from(value: &Value) -> Option<PathBuf> {
    serde_json::from_value(value.clone()).ok()
}
