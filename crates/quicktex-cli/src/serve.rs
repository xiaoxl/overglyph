//! Builds for an editor that runs this program and talks to it over standard input and output, see
//! [`message`](crate::message). Ends, together with all its engines, as soon as the input is closed.
//!
//! Nothing is built just because a file is open: updating a document while typing begins once the user has saved or
//! built it.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use overglyph_quarto::{Later, Live};
use quicktex::latexmk::Failure;
use quicktex::notes::{self, note};
use quicktex::queue::{LOOK, Next, PAUSE, Queue, Turn, Waiting, What, Work};
use quicktex::{Job, Keep, Mode, Output, Refusal, Session, Unsaved, rc, target};
use runner::process::Cancel;
use runner::urgency::{self, Load};

use crate::message::{Event, Fault, Place, Request, Settings, why};
use crate::quarto::{Documents, Wanted};

/// Engines stand by for this many documents at most.
const MOST: usize = 2;

/// Engines get this long to end. An editor that is closing waits no longer than a few seconds either.
const ENDING: Duration = Duration::from_secs(3);

/// What wakes the main loop.
enum Wake {
    Asked(Request),
    /// A line that makes no sense.
    Odd(String),
    /// The editor is gone.
    Closed,
    Ended(Turn),
}

/// What the main loop and the work share.
#[derive(Default)]
struct State {
    queue: Queue,
    settings: Settings,
    /// Texts that aren't saved.
    texts: HashMap<PathBuf, String>,
    /// One for each document, the latest last.
    sessions: Vec<Session>,
    /// The main file of the last build.
    last: Option<PathBuf>,
    /// The documents the user has saved or built.
    begun: HashSet<PathBuf>,
}

struct Shared {
    state: Mutex<State>,
    output: Mutex<Box<dyn Write + Send>>,
    quarto: Documents,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn say(&self, event: &Event) {
        let Ok(mut line) = serde_json::to_vec(event) else { return };
        line.push(b'\n');
        let mut output = self.output.lock().unwrap();
        // If the editor is gone, the input ends too
        let _ = output.write_all(&line).and_then(|()| output.flush());
    }
}

struct Server {
    shared: Arc<Shared>,
    wake: Sender<Wake>,
    worker: Option<JoinHandle<()>>,
    /// Typesets for Quarto, which has files of its own and doesn't wait for the others.
    quarto: Option<JoinHandle<()>>,
    /// Where the user typed last, and what to build next.
    place: Option<Place>,
    next: Option<(Place, Mode)>,
    /// When to typeset what was typed.
    pause: Option<Instant>,
    /// When to see how busy the machine is.
    look: Option<Instant>,
    load: Load,
    /// What was last said to take long.
    waiting: Option<What>,
}

/// Runs until `input` ends.
pub fn serve(input: impl BufRead + Send + 'static, output: impl Write + Send + 'static) {
    let (wake, woken) = channel();
    let reader = wake.clone();
    std::thread::spawn(move || {
        for line in input.split(b'\n') {
            let Ok(line) = line else { break };
            if line.trim_ascii().is_empty() {
                continue;
            }
            let wake = serde_json::from_slice(&line).map_or_else(|e| Wake::Odd(e.to_string()), Wake::Asked);
            if reader.send(wake).is_err() {
                return;
            }
        }
        let _ = reader.send(Wake::Closed);
    });
    let shared = Shared { state: Mutex::default(), output: Mutex::new(Box::new(output)), quarto: Documents::default() };
    shared.say(&Event::Ready { version: env!("CARGO_PKG_VERSION") });
    let mut server = Server {
        shared: Arc::new(shared),
        wake,
        worker: None,
        quarto: None,
        place: None,
        next: None,
        pause: None,
        look: None,
        load: Load::default(),
        waiting: None,
    };
    server.run(&woken);
    server.shared.state().queue.stop();
    server.shared.quarto.cancel.cancel();
    for worker in server.worker.take().into_iter().chain(server.quarto.take()) {
        let _ = worker.join();
    }
    server.shared.state().sessions.clear();
    server.shared.quarto.clear();
    quicktex::wait_ended(ENDING);
}

impl Server {
    fn run(&mut self, woken: &Receiver<Wake>) {
        loop {
            let wake = match self.pause.into_iter().chain(self.look).min() {
                Some(time) => woken.recv_timeout(time.saturating_duration_since(Instant::now())),
                None => woken.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match wake {
                Ok(Wake::Asked(request)) => self.answer(request),
                Ok(Wake::Odd(message)) => self.shared.say(&Event::Failed { why: "request", message: &message }),
                Ok(Wake::Ended(turn)) => self.ended(turn),
                Ok(Wake::Closed) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
            let past = |time: &mut Option<Instant>| time.take_if(|time| *time <= Instant::now()).is_some();
            if past(&mut self.look) {
                self.watch();
            }
            if past(&mut self.pause) {
                self.update();
            }
        }
    }

    fn answer(&mut self, request: Request) {
        let mut state = self.shared.state();
        match request {
            Request::Settings(settings) => {
                if !settings.standby {
                    state.sessions.clear();
                    self.shared.quarto.clear();
                }
                state.settings = settings;
            }
            Request::Changed { place, text } => {
                urgency::typed();
                state.queue.typed();
                if is_quarto(&place.path) {
                    self.shared.quarto.typed(place.path.clone(), text);
                } else {
                    state.texts.insert(place.path.clone(), text);
                }
                self.place = Some(place);
                self.pause = Some(Instant::now() + PAUSE);
            }
            Request::Discarded { path } => {
                if is_quarto(&path) {
                    self.shared.quarto.discarded(&path);
                }
                if state.texts.remove(&path).is_some() || is_quarto(&path) {
                    state.queue.typed();
                    self.pause = Some(Instant::now() + PAUSE);
                }
            }
            Request::Saved { place, .. } if is_quarto(&place.path) => self.shared.quarto.saved(),
            Request::Saved { place, auto } => {
                state.texts.remove(&place.path);
                if auto {
                    // The text is the same as before, so there is usually nothing to do
                    return;
                }
                state.queue.hurry();
                let now = state.queue.saved();
                drop(state);
                self.place = Some(place.clone());
                // A build the user asked for, and that is still waiting, stays one
                let mode = self.next.take().map_or(Mode::Quick, |(_, mode)| mode);
                self.next = Some((place, mode));
                if now {
                    self.build();
                }
            }
            Request::Build { place, full } => {
                state.queue.hurry();
                drop(state);
                self.place = Some(place.clone());
                self.next = Some((place, if full { Mode::Full } else { Mode::Quick }));
                self.build();
            }
            Request::Stop {} => {
                self.shared.quarto.forget();
                state.queue.stop();
                (self.next, self.pause) = (None, None);
            }
            Request::Typeset { id, wanted } => {
                let (keep, standby) = (state.keeps(), state.settings.standby);
                drop(state);
                let written = self.shared.quarto.comes(&wanted);
                let (previous, shared) = (self.quarto.take(), self.shared.clone());
                self.quarto = Some(std::thread::spawn(move || {
                    if let Some(previous) = previous {
                        let _ = previous.join();
                    }
                    quarto(&shared, id, &wanted, written.as_deref(), standby.then_some(keep));
                    shared.quarto.went();
                }));
            }
            Request::Report {} => {
                let mut lines = vec![
                    format!("quicktex {}, {}", env!("CARGO_PKG_VERSION"), std::env::consts::OS),
                    format!("{:?}", state.settings),
                    format!("main file {:?}, unsaved {:?}", state.last, state.texts.keys()),
                ];
                if let Some(main) = &state.last {
                    lines.push(format!("latexmkrc {:?} {:?}", rc::files(main), rc::Settings::of(main)));
                }
                lines.push(format!("cpu {:.0}%, usual {:?}", state.queue.cpu(), state.queue.usual()));
                lines.extend(notes::all());
                drop(state);
                self.shared.say(&Event::Report { text: &lines.join("\n") });
            }
        }
    }

    /// Looks at how busy the machine is, and says so if the user has to wait.
    fn watch(&mut self) {
        let cpu = self.load.look();
        let mut state = self.shared.state();
        state.queue.look(cpu);
        if state.queue.watches() {
            self.look = Some(Instant::now() + LOOK);
        }
        let waiting = state.queue.waiting();
        drop(state);
        self.waits(waiting);
    }

    fn waits(&mut self, waiting: Option<Waiting>) {
        let what = waiting.as_ref().map(|waiting| waiting.what);
        if what.is_some() || self.waiting.is_some() {
            self.shared.say(&Event::waiting(waiting));
        }
        self.waiting = what;
    }

    fn ended(&mut self, turn: Turn) {
        let next = self.shared.state().queue.finish(turn);
        match next {
            Some(Next::Build) => self.build(),
            Some(Next::Live) => self.update(),
            None if self.shared.state().queue.work() == Work::Idle => {
                self.waits(None);
                self.shared.say(&Event::Idle);
            }
            // Newer work has begun
            None => {}
        }
    }

    /// Does this work once the previous one has stopped completely: two programs must not write to one folder at the
    /// same time.
    fn start(&mut self, work: Work, run: impl FnOnce(&Shared, &Cancel) + Send + 'static) {
        let (cancel, turn) = self.shared.state().queue.start(work);
        if self.look.is_none() {
            // The first look only sets where to measure from
            self.load.look();
            self.look = Some(Instant::now() + LOOK);
        }
        let (previous, shared, wake) = (self.worker.take(), self.shared.clone(), self.wake.clone());
        self.worker = Some(std::thread::spawn(move || {
            if let Some(previous) = previous {
                let _ = previous.join();
            }
            run(&shared, &cancel);
            let _ = wake.send(Wake::Ended(turn));
        }));
    }

    fn build(&mut self) {
        let Some((place, mode)) = self.next.take().or_else(|| Some((self.place.clone()?, Mode::Quick))) else { return };
        self.start(Work::Build, move |shared, cancel| build(shared, &place, mode, cancel));
    }

    /// Typesets what is in the editor, if possible now; otherwise later.
    fn update(&mut self) {
        let Some(place) = self.place.clone() else { return };
        let mut state = self.shared.state();
        if !state.settings.live || !state.settings.standby {
            return;
        }
        let quarto = is_quarto(&place.path);
        if quarto && self.shared.quarto.holds() {
            self.pause = Some(Instant::now() + PAUSE);
            return;
        }
        if !state.queue.may_update() {
            return;
        }
        if let Some(left) = state.queue.rest() {
            self.pause = Some(Instant::now() + left);
            return;
        }
        drop(state);
        let update = if quarto { update_quarto } else { update };
        self.start(Work::Live { fresh: quarto }, move |shared, cancel| update(shared, &place, cancel));
    }
}

/// LaTeX doesn't read these; Quarto makes a `.tex` from them.
fn is_quarto(path: &Path) -> bool {
    path.extension().is_some_and(|end| end.eq_ignore_ascii_case("qmd") || end.eq_ignore_ascii_case("rmd"))
}

/// The document being written and how to build it.
fn job(shared: &Shared, place: &Place) -> Option<(Job, Settings)> {
    let state = shared.state();
    let (settings, last) = (state.settings.clone(), state.last.clone());
    drop(state);
    let main = target::main_file(place.main.as_deref(), Some(&place.path), place.root.as_deref(), last.as_deref())?;
    let engine = target::engine(&main, None, settings.engine());
    let out = rc::Settings::of(&main).out.unwrap_or_else(|| settings.out.clone());
    let path = (!settings.tex.is_empty()).then(|| with_folder(&settings.tex)).flatten();
    Some((Job::new(main, engine).with_out(&out).with_path(path), settings))
}

/// This program's `PATH` with one more folder in front.
fn with_folder(folder: &str) -> Option<OsString> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths([PathBuf::from(folder)].into_iter().chain(std::env::split_paths(&path))).ok()
}

impl State {
    fn take(&mut self, main: &Path) -> Option<Session> {
        let at = self.sessions.iter().position(|session| session.job().main == main)?;
        Some(self.sessions.remove(at))
    }

    /// Keeps it for the next time, and lets go of the one unused for longest.
    fn give_back(&mut self, session: Session) -> Option<Session> {
        if !self.settings.standby {
            return Some(session);
        }
        self.sessions.push(session);
        (self.sessions.len() > MOST).then(|| self.sessions.remove(0))
    }

    fn keeps(&self) -> Keep {
        self.queue.keep(Keep {
            near: self.settings.standby_edit,
            saving: self.settings.standby_save,
            busy: false,
            rest: Duration::from_secs(u64::from(self.settings.standby_minutes) * 60),
        })
    }
}

fn result<'a>(main: &'a Path, output: &'a Output, live: bool, time: Duration, usual: Option<Duration>) -> Event<'a> {
    Event::Result {
        main,
        live,
        ok: output.ok,
        last: output.last,
        pdf: output.pdf.as_deref(),
        log: output.log.as_deref(),
        problems: output.problems.iter().map(Fault::from).collect(),
        seconds: time.as_secs_f64(),
        why: output.why.map(why),
        usual: usual.map(|usual| usual.as_secs_f64()),
    }
}

/// Builds what is saved.
fn build(shared: &Shared, place: &Place, mode: Mode, cancel: &Cancel) {
    let Some((job, settings)) = job(shared, place).filter(|_| !cancel.cancelled()) else {
        if !cancel.cancelled() {
            shared.say(&Event::Failed { why: "no_main", message: "no file with \\documentclass was found" });
        }
        return;
    };
    let main = job.main.clone();
    let (kept, keeps) = {
        let mut state = shared.state();
        state.last = Some(main.clone());
        state.begun.insert(main.clone());
        (state.take(&main), state.keeps())
    };
    shared.say(&Event::Started { main: &main, live: false });
    let begun = Instant::now();
    let new = if settings.standby && mode == Mode::Quick { Session::resume } else { Session::new };
    let mut session = kept.filter(|session| *session.job() == job).unwrap_or_else(|| new(job));
    session.keep(keeps);
    let mut each = |output: Output| {
        if cancel.cancelled() {
            return;
        }
        if output.last {
            // What follows only prepares for later
            shared.state().queue.hurry_ends();
        }
        shared.say(&result(&main, &output, false, begun.elapsed(), None));
    };
    match session.build(mode, settings.standby, cancel, &mut each) {
        Ok(()) | Err(Failure::Cancelled) => {}
        Err(Failure::NoLatexmk) => shared.say(&Event::Failed { why: "no_latexmk", message: "latexmk was not found" }),
        Err(Failure::NoPerl) => shared.say(&Event::Failed { why: "no_perl", message: "latexmk needs Perl" }),
        Err(Failure::Io(e)) => shared.say(&Event::Failed { why: "other", message: &e.to_string() }),
    }
    let mut state = shared.state();
    let old = state.give_back(session);
    // Other files are still unsaved, and what was just typeset was their saved version
    if !state.texts.is_empty() {
        state.queue.update_later();
    }
    drop(state);
    drop(old);
}

/// Typesets what is in the editor.
fn update(shared: &Shared, place: &Place, cancel: &Cancel) {
    let off = |main: Option<&Path>, why: &'static str| shared.say(&Event::Off { main, why, file: None, line: None });
    let Some((job, _)) = job(shared, place) else { return off(None, "no_main") };
    let main = job.main.clone();
    let kept = {
        let mut state = shared.state();
        if !state.begun.contains(&main) {
            drop(state);
            return off(Some(&main), "not_built");
        }
        state.queue.prepares();
        state.take(&main)
    };
    let mut session = Session::go_on(kept, job);
    // Look at the text only once the engine is ready, so anything typed in the meantime is typeset too
    session.wait_ready(cancel);
    match session.refuses().filter(|_| !cancel.cancelled()) {
        None => typeset(shared, &mut session, cancel),
        Some(Refusal::Settings(odd)) => {
            note(format!("while typing: only latexmk can build this: {odd:?}"));
            let (file, line) = (odd.as_ref().map(|odd| odd.file.as_path()), odd.as_ref().map(|odd| odd.line));
            shared.say(&Event::Off { main: Some(&main), why: "settings", file, line });
        }
        Some(Refusal::First) => off(Some(&main), "first"),
        Some(Refusal::Elsewhere) => off(Some(&main), "elsewhere"),
    }
    let old = shared.state().give_back(session);
    drop(old);
}

fn typeset(shared: &Shared, session: &mut Session, cancel: &Cancel) {
    let texts = {
        let mut state = shared.state();
        state.queue.took_text();
        session.keep(state.keeps());
        state.texts.clone()
    };
    if cancel.cancelled() {
        return;
    }
    let main = session.job().main.clone();
    shared.say(&Event::Started { main: &main, live: true });
    let begun = Instant::now();
    let unsaved = session.build_unsaved(texts, cancel);
    if cancel.cancelled() {
        return;
    }
    let off = |why| shared.say(&Event::Off { main: Some(&main), why, file: None, line: None });
    match unsaved {
        Ok(Unsaved::Made(output)) => {
            let time = begun.elapsed();
            let usual = {
                let mut state = shared.state();
                let usual = state.queue.learn(&main, time);
                state.queue.updated(&main, session.ready_time());
                usual
            };
            shared.say(&result(&main, &output, true, time, usual));
        }
        Ok(Unsaved::Held(held)) => shared.say(&Event::held(&main, held.as_ref())),
        Ok(Unsaved::Unable) => off("engine"),
        Ok(Unsaved::Runs) => off("runs"),
        Ok(Unsaved::Same) | Err(_) => {}
    }
}

/// Typesets a Quarto document as it is in the editor.
fn update_quarto(shared: &Shared, place: &Place, cancel: &Cancel) {
    let (cache, keep) = {
        let mut state = shared.state();
        state.queue.took_text();
        (state.settings.cache.clone(), state.keeps())
    };
    let Some(cache) = cache else { return };
    shared.say(&Event::Started { main: &place.path, live: true });
    let begun = Instant::now();
    let Some((main, live, pdf)) = shared.quarto.live(&cache, keep, cancel).filter(|_| !cancel.cancelled()) else {
        if shared.quarto.pending() {
            // Quarto came first
            shared.state().queue.update_later();
        }
        return;
    };
    let off = |why| shared.say(&Event::Off { main: Some(&main), why, file: None, line: None });
    match live {
        Live::Made { problems, .. } => {
            let time = begun.elapsed();
            let usual = {
                let mut state = shared.state();
                let usual = state.queue.learn(&main, time);
                state.queue.updated(&main, None);
                usual
            };
            let (ok, pdf) = (problems.is_empty(), Some(pdf));
            shared.say(&result(
                &main,
                &Output { ok, pdf, problems, last: true, log: None, why: None },
                true,
                time,
                usual,
            ));
        }
        Live::Held(held) => shared.say(&Event::held(&main, held.as_ref())),
        Live::Later(Later::First) => off("rendered"),
        Live::Later(Later::Save) => off("code"),
        Live::Later(Later::Never) => off("quarto"),
        Live::Same | Live::Cancelled => {}
    }
}

/// Typesets what Quarto wants, unless no engines may stand by.
fn quarto(shared: &Shared, id: u64, wanted: &Wanted, written: Option<&[u8]>, keep: Option<Keep>) {
    let begun = Instant::now();
    let done = keep.and_then(|keep| shared.quarto.typeset(wanted, written, keep));
    let seconds = begun.elapsed().as_secs_f64();
    if let Some(done) = done.as_ref().filter(|done| !done.again) {
        done.write_lines();
    }
    note(format!("for Quarto: {wanted}, done {}, {seconds:.2} s", done.is_some()));
    shared.say(&Event::Typeset {
        id,
        done: done.is_some(),
        again: done.as_ref().is_some_and(|done| done.again),
        document: done.as_ref().and_then(|done| done.document.as_deref()),
        pdf: done.as_ref().map(|done| done.pdf.as_path()),
        seconds,
        why: done.as_ref().and_then(|done| done.why).map(why),
    });
}
