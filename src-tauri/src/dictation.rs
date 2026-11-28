//! System-wide dictation. Key edges, helper events and ASR replies share one ordered queue.
pub mod macos;

use crate::{asr, audio, capture, Core};
use anyhow::{anyhow, bail, ensure, Result};
use macos::KeyEvent;
use serde_json::{json, Value};
use std::fs::{self, DirBuilder};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio::task::JoinHandle;

// Handy (MIT), transcription_coordinator.rs: classify the physical release, before its grace period.
const DEBOUNCE: Duration = Duration::from_millis(30);
const GRACE: Duration = Duration::from_millis(50);
const HOLD: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    Arming { locked: bool },
    Listening,
    Locked,
    Transcribing,
    Inserting,
}

impl Phase {
    fn recording(self) -> bool {
        matches!(self, Self::Arming { .. } | Self::Listening | Self::Locked)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Action { None, Start, Defer, Lock, Stop, Cancel }

#[derive(Default)]
struct Machine {
    phase: Phase,
    generation: u64,
    pressed: Option<Instant>,
    last_down: Option<Instant>,
    released: Option<Instant>,
}

impl Machine {
    fn key(&mut self, event: KeyEvent, now: Instant) -> Action {
        match event {
            KeyEvent::Down => {
                // A release immediately followed by a press is a synthetic key repeat.
                if self.released.take().is_some() || self.pressed.is_some() { return Action::None; }
                if self.last_down.is_some_and(|last| now.saturating_duration_since(last) < DEBOUNCE) { return Action::None; }
                self.last_down = Some(now);
                self.pressed = Some(now);
                if self.phase == Phase::Idle {
                    self.generation += 1;
                    self.phase = Phase::Arming { locked: false };
                    return Action::Start;
                }
            }
            KeyEvent::Up if self.phase.recording() && self.pressed.is_some() => {
                if self.released.is_none() {
                    self.released = Some(now);
                    return Action::Defer;
                }
            }
            KeyEvent::Up => self.pressed = None,
            KeyEvent::Escape if self.phase.recording() || self.phase == Phase::Transcribing => {
                self.generation += 1;
                self.end();
                return Action::Cancel;
            }
            KeyEvent::Escape => {}
        }
        Action::None
    }

    fn expire(&mut self, now: Instant) -> Action {
        let Some(up) = self.released.filter(|up| *up + GRACE <= now) else { return Action::None };
        self.released = None;
        let down = self.pressed.take().unwrap();
        if matches!(self.phase, Phase::Locked | Phase::Arming { locked: true }) || up.saturating_duration_since(down) >= HOLD {
            self.phase = Phase::Transcribing;
            return Action::Stop;
        }
        if self.phase == Phase::Listening {
            self.phase = Phase::Locked;
            Action::Lock
        } else {
            self.phase = Phase::Arming { locked: true };
            Action::None
        }
    }

    fn started(&mut self) -> Option<&'static str> {
        let Phase::Arming { locked } = self.phase else { return None };
        self.phase = if locked { Phase::Locked } else { Phase::Listening };
        Some(if locked { "locked" } else { "listening" })
    }

    fn insert(&mut self, generation: u64) -> bool {
        if self.generation != generation || self.phase != Phase::Transcribing { return false; }
        self.phase = Phase::Inserting;
        true
    }

    fn end(&mut self) {
        if self.released.take().is_some() { self.pressed = None; }
        self.phase = Phase::Idle;
    }
}

enum Event {
    Key(u64, KeyEvent, Instant),
    Grace(u64, Instant),
    Started(u64),
    Level(u64, f64),
    Audio(u64, Result<Vec<f32>>, PathBuf, Vec<String>),
    Text(u64, Result<String>),
    Pasted(u64, bool),
    Hide(u64),
}

struct Ui {
    app: tauri::AppHandle,
    copy: tauri::menu::MenuItem<tauri::Wry>,
    tx: mpsc::UnboundedSender<Event>,
}

#[derive(Default)]
pub struct Dictation {
    activity: Arc<std::sync::Mutex<Option<Activity>>>,
    state: Mutex<State>,
    ui: OnceLock<Ui>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Activity { Meeting, AudioTest, Deleting, Dictation }

impl Activity {
    pub(crate) fn busy(self) -> anyhow::Error {
        anyhow!(match self {
            Self::Meeting => "A meeting is being recorded.",
            Self::AudioTest => "Finish the audio test first.",
            Self::Deleting => "Grain is deleting data.",
            Self::Dictation => "Finish the dictation first.",
        })
    }
}

pub(crate) struct Reservation(Arc<std::sync::Mutex<Option<Activity>>>);

impl Drop for Reservation {
    fn drop(&mut self) { *self.0.lock().unwrap() = None; }
}

#[derive(Default)]
struct State {
    machine: Machine,
    hotkeys: Option<macos::Hotkeys>,
    registration: u64,
    error: Option<String>,
    last: Option<String>,
    guard: Option<Reservation>,
    target: Option<i32>,
    stop: Option<oneshot::Sender<()>>,
    recorder: Option<JoinHandle<()>>,
    #[cfg(debug_assertions)]
    key_up: Option<Instant>,
}

impl Dictation {
    pub(crate) fn reserve(&self, activity: Activity) -> Result<Reservation, Activity> {
        let mut owner = self.activity.lock().unwrap();
        if let Some(busy) = *owner { return Err(busy); }
        *owner = Some(activity);
        Ok(Reservation(self.activity.clone()))
    }

    /// Grain itself is using the microphone (meeting, dictation or audio test).
    pub(crate) fn busy(&self) -> bool { self.activity.lock().unwrap().is_some() }

    pub async fn clear_last(&self) {
        self.state.lock().await.last = None;
        if let Some(ui) = self.ui.get() { let _ = ui.copy.set_enabled(false); }
    }
}

pub async fn copy(core: &Core, id: Option<i64>) -> Result<()> {
    let text = match id {
        Some(id) => core.db.dictation(id)?.text,
        None => core.dictation.state.lock().await.last.clone().ok_or_else(|| anyhow!("There is no dictation to copy."))?,
    };
    macos::copy_text(&text)
}

pub fn sweep(root: &Path) -> Result<()> {
    let dir = root.join("dictation");
    match fs::remove_dir_all(&dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    DirBuilder::new().mode(0o700).create(dir)?;
    Ok(())
}

pub fn attach(core: Arc<Core>, app: tauri::AppHandle, copy: tauri::menu::MenuItem<tauri::Wry>) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    assert!(core.dictation.ui.set(Ui { app, copy, tx }).is_ok());
    tauri::async_runtime::spawn(async move {
        if core.db.setting_bool("dictationEnabled", false) { let _ = configure(&core, None).await; }
        while let Some(event) = rx.recv().await {
            core.dictation.state.lock().await.event(&core, event).await;
        }
    });
}

fn supported(binding: &str) -> Result<()> {
    ensure!(matches!(binding, "fn" | "option+space" | "control+option+space"), "Choose a supported dictation shortcut.");
    macos::validate_binding(binding)?;
    Ok(())
}

/// A status read also retries registration after the user grants Accessibility in System Settings.
pub async fn configure(core: &Core, change: Option<(bool, Option<String>)>) -> Result<Value> {
    let ui = core.dictation.ui.get().ok_or_else(|| anyhow!("Dictation is not ready."))?;
    let mut s = core.dictation.state.lock().await;
    let mut enabled = core.db.setting_bool("dictationEnabled", false);
    let mut binding = core.db.setting_str("dictationShortcut").unwrap_or_else(|| "fn".into());
    let mut prompt = false;
    if let Some((on, shortcut)) = change {
        let new = shortcut.unwrap_or_else(|| binding.clone());
        supported(&new)?;
        if new != binding || enabled != on {
            core.db.set_dictation_preferences(on, &new)?;
            s.unregister(core).await;
        }
        binding = new;
        enabled = on;
        prompt = on;
    }
    let access = macos::accessibility_trusted(prompt);
    if !enabled {
        s.error = None;
    } else if !access {
        s.error = Some("Allow Accessibility for Grain in System Settings.".into());
        if s.hotkeys.is_some() { s.unregister(core).await; }
    } else if s.hotkeys.is_none() {
        let mut register = |shortcut: &str| {
            supported(shortcut)?;
            let tx = ui.tx.clone();
            s.registration += 1;
            let registration = s.registration;
            macos::Hotkeys::start(shortcut, Box::new(move |key| {
                let _ = tx.send(Event::Key(registration, key, Instant::now()));
            }))
        };
        let mut result = register(&binding);
        if result.is_err() && binding == "fn" {
            result = register("option+space");
            if result.is_ok() {
                binding = "option+space".into();
                core.db.set_setting("dictationShortcut", &json!(binding))?;
            }
        }
        match result {
            Ok(keys) => { s.hotkeys = Some(keys); s.error = None; }
            Err(err) => s.error = Some(format!("Could not register the dictation shortcut: {err}")),
        }
    }
    Ok(json!({"enabled": enabled, "shortcut": binding, "registered": s.hotkeys.is_some(), "accessibility": access,
        "history": core.db.setting_bool("dictationHistory", false), "hasLast": s.last.is_some(), "error": s.error}))
}

impl State {
    async fn unregister(&mut self, core: &Core) {
        if self.machine.key(KeyEvent::Escape, Instant::now()) == Action::Cancel { self.cancel(core).await; }
        self.hotkeys = None;
        self.machine.pressed = None;
        self.machine.last_down = None;
    }

    fn overlay(&self, core: &Core, state: &str) {
        let ui = core.dictation.ui.get().unwrap();
        let theme = core.db.setting_str("theme").filter(|s| matches!(s.as_str(), "light" | "dark"));
        (core.emit)("dictation", json!({"state": state, "theme": theme}));
        match state {
            "idle" | "inserted" | "cancelled" => macos::hide_overlay(&ui.app),
            _ => macos::show_overlay(&ui.app),
        }
        let ms = match state {
            "empty" => 1500,
            "micError" | "asrError" | "blocked" => 2000,
            "noAccess" => 3000,
            "held" => 4000,
            _ => return,
        };
        later(ui, Instant::now() + Duration::from_millis(ms), Event::Hide(self.machine.generation));
    }

    fn finish(&mut self, core: &Core, message: &str) {
        self.machine.end();
        if let Some(keys) = &self.hotkeys { keys.set_escape(false); }
        self.stop = None;
        self.recorder = None;
        self.guard = None;
        self.overlay(core, message);
    }

    async fn cancel(&mut self, core: &Core) {
        self.stop.take();
        let guard = self.guard.take();
        let recorder = self.recorder.take();
        self.finish(core, "cancelled");
        if let Some(task) = recorder { let _ = task.await; }
        drop(guard); // let other microphone users in only after the old helper has exited
    }

    fn start(&mut self, core: &Core, down: Instant) {
        let guard = match core.dictation.reserve(Activity::Dictation) {
            Ok(guard) => guard,
            Err(Activity::Meeting) => return self.finish(core, "blocked"),
            Err(_) => return self.finish(core, "micError"),
        };
        if !macos::accessibility_trusted(false) { return self.finish(core, "noAccess"); }
        self.target = macos::frontmost_pid();
        let (_, model, languages) = match asr::asr_config(core) {
            Ok(cfg) => cfg,
            Err(e) => return self.asr_error(core, e),
        };
        core.asr.preload(&model);
        self.guard = Some(guard);
        if let Some(keys) = &self.hotkeys { keys.set_escape(true); }
        self.overlay(core, "starting");
        let (stop, receive) = oneshot::channel();
        self.stop = Some(stop);
        let generation = self.machine.generation;
        let dir = core.paths.root.join("dictation").join(uuid::Uuid::new_v4().to_string());
        // "none" turns the mic off for meetings only; dictation always needs one.
        let mic = core.db.setting_str("micDevice").filter(|m| m != "none").unwrap_or_else(|| "default".into());
        let Ok(program) = capture::sidecar("grain-capture") else { return self.finish(core, "micError") };
        let mut cmd = Command::new(program);
        cmd.arg("record").arg("--out").arg(&dir).args(["--mic", &mic]);
        let tx = core.dictation.ui.get().unwrap().tx.clone();
        self.recorder = Some(tokio::spawn(async move {
            let pcm = record(&dir, cmd, &tx, generation, down, receive).await;
            let _ = tx.send(Event::Audio(generation, pcm, model, languages));
        }));
    }

    fn asr_error(&mut self, core: &Core, error: anyhow::Error) {
        (core.emit)("transcription-status", json!({"state": "unavailable", "error": error.to_string()}));
        self.finish(core, "asrError");
    }

    fn expire(&mut self, core: &Core, now: Instant) {
        let ready = !matches!(self.machine.phase, Phase::Arming { .. });
        #[cfg(debug_assertions)]
        let released = self.machine.released;
        match self.machine.expire(now) {
            Action::Lock => self.overlay(core, "locked"),
            Action::Stop => {
                #[cfg(debug_assertions)]
                { self.key_up = released; }
                if let Some(stop) = self.stop.take() { let _ = stop.send(()); }
                if ready { self.overlay(core, "transcribing"); }
            }
            _ => {}
        }
    }

    async fn event(&mut self, core: &Arc<Core>, event: Event) {
        let ui = core.dictation.ui.get().unwrap();
        let generation = self.machine.generation;
        match event {
            Event::Key(reg, key, at) if reg == self.registration && self.hotkeys.is_some() => {
                self.expire(core, at);
                match self.machine.key(key, at) {
                    Action::Start => self.start(core, at),
                    Action::Cancel => self.cancel(core).await,
                    Action::Defer => later(ui, at + GRACE, Event::Grace(generation, at)),
                    _ => {}
                }
            }
            Event::Grace(g, up) if g == generation && self.machine.released == Some(up) => self.expire(core, up + GRACE),
            Event::Started(g) if g == generation => {
                if let Some(message) = self.machine.started() { self.overlay(core, message); }
                else if self.machine.phase == Phase::Transcribing { self.overlay(core, "transcribing"); }
            }
            Event::Level(g, level) if g == generation && self.machine.phase.recording() => {
                (core.emit)("dictation-level", json!({"level": level}));
            }
            Event::Audio(g, pcm, path, languages) if g == generation => {
                self.recorder = None;
                let Ok(pcm) = pcm else { return self.finish(core, "micError") };
                if self.machine.phase != Phase::Transcribing { return self.finish(core, "micError"); }
                let Some(pcm) = prepare_audio(pcm) else { return self.finish(core, "empty") };
                let c = core.clone();
                let tx = ui.tx.clone();
                tokio::spawn(async move {
                    let result = async {
                        // Long hands-free clips go in the same pause-cut pieces as meetings.
                        let mut pieces = Vec::new();
                        for (a, b) in audio::plan_chunks(&pcm, 28 * audio::RATE) {
                            pieces.extend(c.asr.transcribe(&path, pcm[a..b].to_vec(), languages.clone()).await?);
                        }
                        let text = pieces.iter().map(|p| p.text.trim()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ");
                        Ok(remove_fillers(&text, pieces.first().and_then(|p| p.language.as_deref())))
                    }.await;
                    let _ = tx.send(Event::Text(g, result));
                });
            }
            Event::Text(g, result) if g == generation && self.machine.phase == Phase::Transcribing => {
                let text = match result {
                    Ok(s) if s.is_empty() => return self.finish(core, "empty"),
                    Ok(s) => s,
                    Err(e) => return self.asr_error(core, e),
                };
                if !self.machine.insert(g) { return; }
                self.last = Some(text.clone());
                let _ = ui.copy.set_enabled(true);
                if core.db.setting_bool("dictationHistory", false) {
                    if let Err(e) = core.db.add_dictation(&text) {
                        (core.emit)("transcription-status", json!({"state": "unavailable", "error": format!("Could not save dictation history: {e}")}));
                    }
                }
                let target = self.target;
                let app = ui.app.clone();
                let tx = ui.tx.clone();
                #[cfg(debug_assertions)]
                let up = self.key_up;
                tokio::task::spawn_blocking(move || {
                    let posted = target.is_some() && macos::frontmost_pid() == target && !macos::secure_input_enabled() && macos::paste(&app, &text).is_ok();
                    #[cfg(debug_assertions)]
                    if let (true, Some(up)) = (posted, up) { eprintln!("Dictation key-up to paste posted: {:?}", up.elapsed()); }
                    let _ = tx.send(Event::Pasted(g, posted));
                });
            }
            Event::Pasted(g, posted) if g == generation && self.machine.phase == Phase::Inserting => self.finish(core, if posted { "inserted" } else { "held" }),
            Event::Hide(g) if g == generation && self.machine.phase == Phase::Idle => self.overlay(core, "idle"),
            _ => {}
        }
    }
}

fn later(ui: &Ui, deadline: Instant, event: Event) {
    let tx = ui.tx.clone();
    tokio::spawn(async move {
        tokio::time::sleep_until(deadline.into()).await;
        let _ = tx.send(event);
    });
}

fn prepare_audio(mut pcm: Vec<f32>) -> Option<Vec<f32>> {
    // Two voiced 30 ms frames are enough for a short "yes".
    if audio::speech_seconds(&pcm) < 0.06 { return None; }
    if pcm.len() < audio::RATE { pcm.resize(audio::RATE * 5 / 4, 0.0); }
    Some(pcm)
}

async fn record(dir: &Path, cmd: Command, tx: &mpsc::UnboundedSender<Event>, generation: u64, down: Instant, stop: oneshot::Receiver<()>) -> Result<Vec<f32>> {
    DirBuilder::new().mode(0o700).create(dir)?;
    let result = read_helper(dir, cmd, tx, generation, down, stop).await;
    fs::remove_dir_all(dir)?;
    result
}

async fn read_helper(dir: &Path, mut cmd: Command, tx: &mpsc::UnboundedSender<Event>, generation: u64, _down: Instant, mut stop: oneshot::Receiver<()>) -> Result<Vec<f32>> {
    // shortcut: per-press helper spawn adds start-up latency; upgrade to a resident "dictate" subcommand (findings/3 §1) if key-down→"started" p95 > 300 ms.
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true).spawn()?;
    let mut stdin = child.stdin.take();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut started = false;
    let mut stopped = false;
    let mut cancelled = false;
    let mut deadline = tokio::time::Instant::now();
    let events: Result<()> = async {
        loop {
            tokio::select! {
                biased;
                result = &mut stop, if stdin.is_some() => {
                    cancelled = result.is_err();
                    stdin.take().unwrap().write_all(b"stop\n").await?;
                    deadline = tokio::time::Instant::now() + Duration::from_secs(5);
                }
                _ = tokio::time::sleep_until(deadline), if stdin.is_none() => bail!("Microphone did not stop."),
                line = lines.next_line() => {
                    let Some(line) = line? else { break };
                    let event: Value = serde_json::from_str(&line)?;
                    match event["event"].as_str() {
                        Some("started") if event["mic"] == true => {
                            started = true;
                            #[cfg(debug_assertions)]
                            eprintln!("Dictation key-down to started: {:?}", _down.elapsed());
                            let _ = tx.send(Event::Started(generation));
                        }
                        Some("started" | "error") => bail!("Microphone unavailable."),
                        Some("level") => if let Some(level) = event["mic"].as_f64() { let _ = tx.send(Event::Level(generation, level)); },
                        Some("stopped") => stopped = true,
                        _ => {}
                    }
                }
            }
        }
        // Stopped before the mic started: the helper exits without events and nothing was captured.
        ensure!(cancelled || stdin.is_none() && (!started || stopped), "Microphone stopped unexpectedly.");
        Ok(())
    }.await;
    if events.is_err() { let _ = child.start_kill(); }
    let status = match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
        Ok(result) => result?,
        Err(_) => { child.kill().await?; bail!("Microphone did not exit."); }
    };
    events?;
    ensure!(status.success(), "Microphone unavailable.");
    if cancelled || !started { return Ok(Vec::new()); }
    let path = dir.join("mic.pcm");
    audio::read_pcm(&path, 0, audio::pcm_samples(&path))
}

// Adapted from Handy (MIT), audio_toolkit/text.rs: universal fillers, plus words safe in a known language.
fn remove_fillers(text: &str, language: Option<&str>) -> String {
    let language = language.unwrap_or("").split(['-', '_']).next().unwrap_or("");
    let gated: &[&str] = match language {
        "en" => &["um", "ah", "eh"],
        "de" => &["äh", "ähm"],
        "fr" => &["euh"],
        _ => &[],
    };
    let universal = ["uh", "uhm", "umm", "uhh", "uhhh", "ehh", "ehm", "ahm", "hmm", "hm", "mmm", "хм", "ммм"];
    let mut out = String::with_capacity(text.len());
    let mut capitalize = false;
    let mut removed = false;
    let mut rest = text.trim();
    while !rest.is_empty() {
        let word_start = rest.trim_start();
        let space = &rest[..rest.len() - word_start.len()];
        let end = word_start.find(char::is_whitespace).unwrap_or(word_start.len());
        let token = &word_start[..end];
        rest = &word_start[end..];
        let bare = token.trim_end_matches([',', '.', '!', '?', '…']);
        let lower = bare.to_lowercase();
        if universal.contains(&lower.as_str()) || gated.contains(&lower.as_str()) {
            removed = true;
            capitalize |= bare.starts_with(char::is_uppercase) && (out.is_empty() || out.ends_with(['.', '?', '!', '…']));
            // Transfer a trailing sentence mark ("ready, um?" → "ready?"). A filler-only clip stays empty.
            if rest.is_empty() && !out.is_empty() && !out.ends_with(['.', '?', '!', '…']) {
                if let Some(mark) = token.chars().last().filter(|c| matches!(c, '.' | '?' | '!' | '…')) {
                    if out.ends_with(',') { out.pop(); }
                    out.push(mark);
                }
            }
        } else if removed && bare.is_empty() {
            if !out.is_empty() {
                if out.ends_with(',') { out.pop(); }
                if !out.ends_with(['.', '?', '!', '…']) { out.push_str(token); }
            }
        } else {
            removed = false;
            if !out.is_empty() { out.push_str(space); }
            if capitalize {
                if let Some((i, c)) = token.char_indices().find(|(_, c)| c.is_alphanumeric()) {
                    out.push_str(&token[..i]);
                    out.extend(c.to_uppercase());
                    out.push_str(&token[i + c.len_utf8()..]);
                    capitalize = false;
                    continue;
                }
            }
            out.push_str(token);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_uses_release_time_and_inserts_once() {
        let mut m = Machine::default();
        let down = Instant::now();
        assert_eq!(m.key(KeyEvent::Down, down), Action::Start);
        let g = m.generation;
        assert_eq!(m.started(), Some("listening"));
        let up = down + HOLD;
        assert_eq!(m.key(KeyEvent::Up, up), Action::Defer);
        assert_eq!(m.expire(up + GRACE - Duration::from_millis(1)), Action::None);
        assert_eq!(m.expire(up + GRACE), Action::Stop);
        assert_eq!(m.key(KeyEvent::Down, up + GRACE), Action::None);
        assert_eq!(m.key(KeyEvent::Up, up + GRACE + HOLD), Action::None);
        assert!(m.insert(g));
        assert!(!m.insert(g));
        assert_eq!(m.key(KeyEvent::Escape, up + HOLD), Action::None);
    }

    #[test]
    fn tap_before_or_after_mic_ready_locks_until_next_release() {
        for early in [true, false] {
            let mut m = Machine::default();
            let down = Instant::now();
            m.key(KeyEvent::Down, down);
            if !early { m.started(); }
            let up = down + HOLD - Duration::from_millis(1);
            m.key(KeyEvent::Up, up);
            if early {
                assert_eq!(m.expire(up + GRACE), Action::None);
                assert_eq!(m.started(), Some("locked"));
            } else {
                assert_eq!(m.expire(up + GRACE), Action::Lock);
            }
            let next = up + HOLD;
            assert_eq!(m.key(KeyEvent::Down, next), Action::None);
            assert_eq!(m.phase, Phase::Locked);
            assert_eq!(m.key(KeyEvent::Up, next + DEBOUNCE), Action::Defer);
            assert_eq!(m.expire(next + DEBOUNCE + GRACE), Action::Stop);
        }
    }

    #[test]
    fn synthetic_releases_and_repeated_presses_do_not_finish_a_hold() {
        let mut m = Machine::default();
        let down = Instant::now();
        m.key(KeyEvent::Down, down);
        m.started();
        let up = down + DEBOUNCE;
        m.key(KeyEvent::Up, up);
        assert_eq!(m.key(KeyEvent::Down, up + Duration::from_millis(2)), Action::None);
        assert_eq!(m.expire(up + GRACE), Action::None);
        assert_eq!(m.key(KeyEvent::Down, down + HOLD), Action::None);
        assert_eq!(m.key(KeyEvent::Up, down + HOLD), Action::Defer);
        assert_eq!(m.expire(down + HOLD + GRACE), Action::Stop);
        // A rejected press (e.g. a blocked meeting) must not retrigger on contact bounce.
        let mut m = Machine::default();
        m.key(KeyEvent::Down, down);
        m.end();
        m.key(KeyEvent::Up, down);
        assert_eq!(m.key(KeyEvent::Down, down + Duration::from_millis(29)), Action::None);
    }

    #[test]
    fn escape_invalidates_arming_listening_locked_and_transcribing() {
        for phase in [Phase::Arming { locked: false }, Phase::Listening, Phase::Locked, Phase::Transcribing] {
            let mut m = Machine { phase, generation: 1, ..Default::default() };
            let down = Instant::now();
            assert_eq!(m.key(KeyEvent::Escape, down), Action::Cancel);
            assert_eq!(m.phase, Phase::Idle);
            assert!(!m.insert(1));
            assert_eq!(m.key(KeyEvent::Down, down + HOLD), Action::Start);
            m.key(KeyEvent::Up, down + HOLD + HOLD);
            assert_eq!(m.expire(down + HOLD + HOLD + GRACE), Action::Stop);
            assert!(!m.insert(1));
            assert!(m.insert(m.generation));
        }
    }

    #[test]
    fn filler_cleanup_preserves_words_languages_and_punctuation() {
        assert_eq!(remove_fillers("Um, so I was, uh, thinking. Um, let’s go.", Some("en-US")), "So I was, thinking. Let’s go.");
        assert_eq!(remove_fillers("Are we ready, um?", Some("en")), "Are we ready?");
        assert_eq!(remove_fillers("Hmm. Um!", Some("en")), "");
        assert_eq!(remove_fillers("Um , uh .", Some("en")), "");
        assert_eq!(remove_fillers("Is it ready, uh ?", Some("en")), "Is it ready?");
        assert_eq!(remove_fillers("Umbrage, hummus, uh-oh, 5 mm, and um's spelling.", Some("en")), "Umbrage, hummus, uh-oh, 5 mm, and um's spelling.");
        assert_eq!(remove_fillers("um gato, uh, pequeno", Some("pt")), "um gato, pequeno");
        assert_eq!(remove_fillers("um fünf, ähm, ja", Some("de")), "um fünf, ja");
        assert_eq!(remove_fillers("um ha mm", None), "um ha mm");
        assert_eq!(remove_fillers("好的，  嗯。 「嗯」 日本語uh、中国。", Some("zh")), "好的，  嗯。 「嗯」 日本語uh、中国。");
    }

    #[test]
    fn silence_is_skipped_and_short_speech_is_padded() {
        assert!(prepare_audio(vec![0.0; audio::RATE / 2]).is_none());
        assert!(prepare_audio(vec![0.02; audio::RATE / 2]).is_none());
        let mut yes = vec![0.0; audio::RATE / 5];
        yes[audio::RATE / 10..].fill(0.02);
        let pcm = prepare_audio(yes.clone()).unwrap();
        assert_eq!(pcm.len(), audio::RATE * 5 / 4);
        assert_eq!(&pcm[..yes.len()], &yes);
        assert!(pcm[yes.len()..].iter().all(|&v| v == 0.0));
    }

    #[tokio::test]
    async fn stops_and_reaps_the_helper_before_reading_and_removing_audio() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("clip");
        let mut helper = Command::new("/bin/sh");
        helper.current_dir(&dir).arg("-c").arg(r#"
            echo '{"event":"started","mic":true}'
            echo '{"event":"level","mic":0.75}'
            read -r command && test "$command" = stop || exit 1
            echo '{"event":"stopped"}'
            printf '\000\100\000\300' >mic.pcm
        "#);
        let (stop, receive) = oneshot::channel();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let control = async {
            assert!(matches!(rx.recv().await, Some(Event::Started(4))));
            assert!(matches!(rx.recv().await, Some(Event::Level(4, 0.75))));
            stop.send(()).unwrap();
        };
        let (pcm, _) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(record(&dir, helper, &tx, 4, Instant::now(), receive), control)
        }).await?;
        assert_eq!(pcm?, [0.5, -0.5]);
        assert!(!dir.exists());
        Ok(())
    }

    #[tokio::test]
    async fn cancel_before_started_and_helper_errors_remove_audio() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("clip");
        let (tx, _) = mpsc::unbounded_channel();
        for (cancel, script) in [
            (true, "touch mic.pcm; read -r command && test \"$command\" = stop"),
            (false, r#"touch mic.pcm; echo '{"event":"started","mic":false}'; read -r command"#),
            (false, r#"touch mic.pcm; echo '{"event":"error"}'; read -r command"#),
            (false, "touch mic.pcm; exit 1"),
        ] {
            let (stop, receive) = oneshot::channel();
            let _keep_open = (!cancel).then_some(stop);
            let mut helper = Command::new("/bin/sh");
            helper.current_dir(&dir).args(["-c", script]);
            let pcm = record(&dir, helper, &tx, 1, Instant::now(), receive).await;
            if cancel { assert!(pcm?.is_empty()); } else { assert!(pcm.is_err()); }
            assert!(!dir.exists());
        }
        Ok(())
    }

    #[tokio::test]
    async fn stop_before_the_mic_started_is_an_empty_clip() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("clip");
        let (tx, _) = mpsc::unbounded_channel();
        let (stop, receive) = oneshot::channel();
        stop.send(()).unwrap();
        let mut helper = Command::new("/bin/sh");
        // The real helper exits 0 with no events when "stop" arrives before its sources start.
        helper.current_dir(&dir).args(["-c", "touch mic.pcm; read -r command && test \"$command\" = stop"]);
        assert!(record(&dir, helper, &tx, 1, Instant::now(), receive).await?.is_empty());
        assert!(!dir.exists());
        Ok(())
    }

    #[tokio::test]
    async fn recording_and_audio_test_refuse_an_active_dictation() -> Result<()> {
        let root = tempfile::tempdir()?;
        let core = Core::new(root.path(), Arc::new(|_, _| {}), Arc::new(|_| {}))?;
        let meeting = core.dictation.reserve(Activity::Meeting).map_err(Activity::busy)?;
        assert!(matches!(core.dictation.reserve(Activity::Dictation), Err(Activity::Meeting)));
        drop(meeting);
        let _active = core.dictation.reserve(Activity::Dictation).map_err(Activity::busy)?;
        let start = capture::start(core.clone(), String::new(), None, false).await;
        let test = capture::audio_test(&core, None, false, 1.0).await;
        assert_eq!(start.unwrap_err().to_string(), "Finish the dictation first.");
        assert_eq!(test.unwrap_err().to_string(), "Finish the dictation first.");
        Ok(())
    }

    #[test]
    fn sweep_removes_abandoned_clips_and_creates_private_directory() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir()?;
        sweep(root.path())?;
        let dir = root.path().join("dictation");
        fs::create_dir(dir.join("old"))?;
        fs::write(dir.join("old/mic.pcm"), [1, 2])?;
        sweep(root.path())?;
        assert!(fs::read_dir(&dir)?.next().is_none());
        assert_eq!(dir.metadata()?.permissions().mode() & 0o777, 0o700);
        Ok(())
    }
}
