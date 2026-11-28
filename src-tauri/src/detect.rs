//! Meeting detection: notices a call (a meeting app using the microphone, or a calendar event
//! with a video link about to start) and offers to take notes. It never records by itself:
//! recording starts only when the user clicks "Start notes".
//!
//! The microphone is read in-process through CoreAudio (`detect/macos.rs`, no permission
//! needed). Calendar events come from EventKit in the capture helper (`grain-capture calendar`),
//! only after the user turns on calendar use in Settings and macOS grants access.

pub mod macos;

use crate::Core;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::Manager;

const TICK: Duration = Duration::from_secs(3);
const CALENDAR_EVERY: Duration = Duration::from_secs(60);
/// A call that lets go of the microphone this briefly (a device switch, a rejoin) is the same call.
const GRACE_MS: i64 = 60_000;
/// Calendar-only offers start this long before an event…
const LEAD_MS: i64 = 60_000;
/// …and last until this long after it started.
const LATE_MS: i64 = 5 * 60_000;
/// An event this close to starting can name a call that is already using the microphone.
const TITLE_LEAD_MS: i64 = 5 * 60_000;
/// A call app must hold the microphone this long before it is offered (a device test or a
/// voice-search click is shorter).
const HOLD_MS: i64 = 3_000;
const CALENDAR_TIMEOUT: Duration = Duration::from_secs(5);

/// Meeting apps by bundle id (matched with its helpers, e.g. `com.google.Chrome.helper`): name, title.
const APPS: &[(&str, &str, &str)] = &[
    ("us.zoom.xos", "Zoom", "Zoom meeting"),
    ("com.microsoft.teams", "Teams", "Teams meeting"),
    ("com.microsoft.teams2", "Teams", "Teams meeting"),
    ("cisco-systems.spark", "Webex", "Webex meeting"),
    ("com.webex.meetingmanager", "Webex", "Webex meeting"),
    ("com.tinyspeck.slackmacgap", "Slack", "Slack huddle"),
    ("com.apple.facetime", "FaceTime", "FaceTime call"),
    ("com.apple.avconferenced", "FaceTime", "FaceTime call"),
    ("com.hnc.discord", "Discord", "Discord call"),
    // Browsers: Google Meet, Teams, Zoom and Webex on the web. Safari captures in the WebKit GPU process.
    ("com.google.chrome", "Chrome", "Call in Chrome"),
    ("company.thebrowser.browser", "Arc", "Call in Arc"),
    ("company.thebrowser.dia", "Dia", "Call in Dia"),
    ("com.apple.safari", "Safari", "Call in Safari"),
    ("com.apple.webkit.gpu", "Safari", "Call in Safari"),
    ("com.microsoft.edgemac", "Edge", "Call in Edge"),
    ("org.mozilla.firefox", "Firefox", "Call in Firefox"),
    ("org.mozilla.plugincontainer", "Firefox", "Call in Firefox"),
    ("com.brave.browser", "Brave", "Call in Brave"),
];

/// The meeting app a bundle id belongs to: (name, default title). Anything else, Grain included, is ignored.
pub fn meeting_app(bundle: &str) -> Option<(&'static str, &'static str)> {
    let b = bundle.to_ascii_lowercase();
    APPS.iter().find(|(id, _, _)| b.strip_prefix(id).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))).map(|&(_, name, title)| (name, title))
}

const VIDEO_HOSTS: &[&str] = &["zoom.us/", "zoomgov.com/", "meet.google.com/", "teams.microsoft.com/", "teams.live.com/", "webex.com/", "facetime.apple.com/", "app.slack.com/huddle", "whereby.com/", "discord.gg/"];

pub fn has_video_link(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    VIDEO_HOSTS.iter().any(|h| t.contains(h))
}

/// A calendar event as `grain-capture calendar` reports it (times in ms). `place` is the event's
/// URL, location and notes, read only to look for a video link and never stored.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub id: String,
    pub title: String,
    pub start: i64,
    pub end: i64,
    #[serde(default)]
    pub all_day: bool,
    #[serde(default, rename = "where")]
    pub place: String,
    /// Has other people invited. Only events with a video link or attendees name a call.
    #[serde(default)]
    pub attendees: bool,
}

fn key(e: &Event) -> String {
    format!("cal:{}:{}", e.id, e.start)
}

/// The meeting a call happening now belongs to: on now or about to start, video links first.
/// A "Focus time" block (no link, nobody invited) never names a call.
pub fn current_event(events: &[Event], now: i64) -> Option<&Event> {
    events.iter().filter(|e| !e.all_day && (e.attendees || has_video_link(&e.place)) && e.start <= now + TITLE_LEAD_MS && e.end > now).min_by_key(|e| (!has_video_link(&e.place), (e.start - now).abs()))
}

/// An event with a video link starting within a minute (or a few minutes ago): worth an offer on its own.
pub fn starting_event(events: &[Event], now: i64) -> Option<&Event> {
    events.iter().filter(|e| !e.all_day && has_video_link(&e.place) && e.start <= now + LEAD_MS && e.start >= now - LATE_MS && e.end > now).min_by_key(|e| (e.start - now).abs())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Prompt {
    pub title: String,
    /// The app using the microphone; None for a calendar-only offer.
    pub app: Option<String>,
}

/// Debounce: each call (mic session per app) and each calendar event is offered once.
/// Dismissing, accepting or recording marks everything going on as handled; a mic session
/// is forgotten once the app has let go of the microphone for `GRACE_MS`.
#[derive(Default)]
pub struct Debounce {
    prompt: Option<Prompt>,
    seen: HashMap<&'static str, i64>,
    /// When each app present this tick started holding the microphone (for `HOLD_MS`).
    first: HashMap<&'static str, i64>,
    handled: HashSet<String>,
    active: Vec<String>,
}

impl Debounce {
    /// One detection pass. Returns the new offer when it changes (`Some(None)` hides it).
    pub fn tick(&mut self, now: i64, recording: bool, apps: &[(&'static str, &'static str)], events: &[Event]) -> Option<Option<Prompt>> {
        let before = self.prompt.clone();
        for (name, _) in apps {
            self.seen.insert(name, now);
            self.first.entry(name).or_insert(now);
        }
        self.first.retain(|a, _| apps.iter().any(|(name, _)| name == a));
        let ended: Vec<&'static str> = self.seen.iter().filter(|(_, t)| now - **t > GRACE_MS).map(|(a, _)| *a).collect();
        for a in ended {
            self.seen.remove(a);
            self.handled.remove(&format!("mic:{a}"));
        }
        let current = current_event(events, now);
        let starting = starting_event(events, now);
        let mut live: Vec<String> = self.seen.keys().map(|a| format!("mic:{a}")).collect();
        live.extend(starting.map(key));
        self.active = live.iter().cloned().chain(current.map(key)).collect();

        if recording {
            self.handled.extend(self.active.iter().cloned());
            self.prompt = None;
        } else if live.is_empty() {
            self.prompt = None;
        } else if self.prompt.is_none() {
            let app = apps.iter().find(|(name, _)| !self.handled.contains(&format!("mic:{name}")) && now - self.first[name] >= HOLD_MS);
            let event = starting.filter(|e| !self.handled.contains(&key(e)));
            if app.is_some() || event.is_some() {
                let title = current.or(event).map(|e| e.title.trim().to_string()).filter(|t| !t.is_empty());
                self.prompt = Some(Prompt { title: title.unwrap_or_else(|| app.map_or("Meeting", |a| a.1).to_string()), app: app.map(|a| a.0.to_string()) });
            }
        }
        (self.prompt != before).then(|| self.prompt.clone())
    }

    /// Detection turned off: forget everything. True when an offer was showing.
    pub fn clear(&mut self) -> bool {
        std::mem::take(self).prompt.is_some()
    }

    /// The user clicked Start notes or dismissed: don't offer anything going on now again.
    pub fn respond(&mut self) -> Option<Prompt> {
        let p = self.prompt.take()?;
        self.handled.extend(self.active.iter().cloned());
        Some(p)
    }
}

#[derive(Default)]
pub struct Detector(Mutex<Debounce>);

impl Detector {
    pub fn current(&self) -> Option<Prompt> {
        self.0.lock().unwrap().prompt.clone()
    }
}

/// What the prompt windows render. The theme lets the floating window match Grain's appearance.
pub fn payload(core: &Core, prompt: Option<&Prompt>) -> Value {
    let theme = core.db.setting_str("theme").filter(|s| matches!(s.as_str(), "light" | "dark"));
    prompt.map_or(Value::Null, |p| json!({"title": p.title, "app": p.app, "theme": theme}))
}

fn show(core: &Core, app: &tauri::AppHandle, prompt: Option<&Prompt>) {
    (core.emit)("meeting-detected", payload(core, prompt));
    let focused = app.get_webview_window("main").and_then(|w| w.is_focused().ok()).unwrap_or(false);
    place(app, prompt.is_some(), focused);
}

/// Grain's main window gained or lost focus: move the offer between the in-app card and the floating one.
pub fn main_focused(core: &Core, app: &tauri::AppHandle, focused: bool) {
    place(app, core.detect.current().is_some(), focused);
}

fn place(app: &tauri::AppHandle, offer: bool, main_focused: bool) {
    // Inside Grain the in-app card is enough; the floating one is for when you're in the call app.
    if offer && !main_focused {
        macos::show_prompt(app);
    } else {
        macos::hide_prompt(app);
    }
}

/// Start notes (the main window creates the meeting and runs its usual permission checks) or dismiss.
pub fn respond(core: &Core, app: &tauri::AppHandle, start: bool) {
    let Some(p) = core.detect.0.lock().unwrap().respond() else { return };
    show(core, app, None);
    if start {
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.show();
            let _ = w.set_focus();
        }
        (core.emit)("meeting-start", json!({"title": p.title}));
    }
}

/// Polls every few seconds off the main thread. Off until onboarding is done.
pub fn attach(core: Arc<Core>, app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut events: Vec<Event> = Vec::new();
        let mut fetched: Option<Instant> = None;
        let mut tick = tokio::time::interval(TICK);
        loop {
            tick.tick().await;
            let db = &core.db;
            let on = db.setting_bool("meetingDetection", true) && db.setting_bool("onboardingDone", false);
            if on && db.setting_bool("meetingCalendar", false) {
                if fetched.is_none_or(|t| t.elapsed() >= CALENDAR_EVERY) {
                    // A slow EventKit must not hold up mic detection.
                    events = tokio::time::timeout(CALENDAR_TIMEOUT, crate::capture::calendar_events()).await.ok().and_then(Result::ok).unwrap_or_default();
                    fetched = Some(Instant::now());
                }
            } else {
                events.clear();
                fetched = None;
            }
            if !on {
                if core.detect.0.lock().unwrap().clear() {
                    show(&core, &app, None);
                }
                continue;
            }
            let grain_busy = core.dictation.busy();
            let bundles = tokio::task::spawn_blocking(move || macos::mic_users(grain_busy)).await.unwrap_or_default();
            let apps: Vec<(&str, &str)> = bundles.iter().filter_map(|b| meeting_app(b)).collect();
            let recording = core.capture.lock().await.is_some();
            let changed = core.detect.0.lock().unwrap().tick(chrono::Utc::now().timestamp_millis(), recording, &apps, &events);
            if let Some(p) = changed {
                show(&core, &app, p.as_ref());
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(id: &str, start: i64, end: i64, place: &str) -> Event {
        Event { id: id.into(), title: format!("Event {id}"), start, end, all_day: false, place: place.into(), attendees: false }
    }

    #[test]
    fn matches_meeting_apps_and_their_helpers_only() {
        assert_eq!(meeting_app("us.zoom.xos"), Some(("Zoom", "Zoom meeting")));
        assert_eq!(meeting_app("com.google.Chrome.helper").map(|a| a.0), Some("Chrome"));
        assert_eq!(meeting_app("company.thebrowser.browser.helper").map(|a| a.0), Some("Arc"), "as CoreAudio reports Arc");
        assert_eq!(meeting_app("com.apple.WebKit.GPU").map(|a| a.0), Some("Safari"));
        assert_eq!(meeting_app("com.microsoft.teams2").map(|a| a.0), Some("Teams"));
        assert_eq!(meeting_app("com.tinyspeck.slackmacgap.helper").map(|a| a.1), Some("Slack huddle"));
        assert_eq!(meeting_app("com.google.chromecast"), None, "prefix must end at a dot");
        assert_eq!(meeting_app("computer.grain.capture"), None, "Grain's own capture and dictation never count");
        assert_eq!(meeting_app("computer.grain.app"), None);
        assert_eq!(meeting_app("com.apple.VoiceMemos"), None);
    }

    #[test]
    fn video_links() {
        assert!(has_video_link("https://us02web.zoom.us/j/123"));
        assert!(has_video_link("Join: https://meet.google.com/abc-defg-hij"));
        assert!(has_video_link("https://teams.microsoft.com/l/meetup-join/x"));
        assert!(!has_video_link("Room 4B, second floor"));
    }

    #[test]
    fn picks_events_happening_now_and_starting_soon() {
        let now = 10 * 60_000;
        let events = vec![
            ev("lunch", now - 30 * 60_000, now + 30 * 60_000, "Cafe"),
            ev("sync", now + 30_000, now + 30 * 60_000, "https://meet.google.com/x"),
            ev("later", now + 20 * 60_000, now + 50 * 60_000, "https://zoom.us/j/1"),
            Event { all_day: true, ..ev("holiday", 0, now * 10, "https://zoom.us/j/2") },
        ];
        assert_eq!(current_event(&events, now).map(|e| e.id.as_str()), Some("sync"), "video link first");
        assert_eq!(starting_event(&events, now).map(|e| e.id.as_str()), Some("sync"));
        assert_eq!(starting_event(&events, now - 2 * 60_000).map(|e| e.id.as_str()), None, "too early to offer");
        assert_eq!(starting_event(&events, now + 6 * 60_000).map(|e| e.id.as_str()), None, "too late to offer");
        assert_eq!(current_event(&events[..1], now).map(|e| e.id.as_str()), None, "no link, nobody invited: never names a call");
        let invited = [Event { attendees: true, ..events[0].clone() }];
        assert_eq!(current_event(&invited, now).map(|e| e.id.as_str()), Some("lunch"));
        assert!(current_event(&events[3..], now).is_none(), "all-day events never name a call");
    }

    const ZOOM: (&str, &str) = ("Zoom", "Zoom meeting");

    #[test]
    fn offers_a_call_once_and_again_after_it_ends() {
        let mut d = Debounce::default();
        assert_eq!(d.tick(0, false, &[], &[]), None);
        assert_eq!(d.tick(3_000, false, &[ZOOM], &[]), None, "held for less than HOLD_MS");
        let shown = d.tick(6_000, false, &[ZOOM], &[]).flatten().unwrap();
        assert_eq!(shown, Prompt { title: "Zoom meeting".into(), app: Some("Zoom".into()) });
        assert_eq!(d.tick(6_000, false, &[ZOOM], &[]), None, "no change while shown");
        assert!(d.respond().is_some());
        assert_eq!(d.tick(9_000, false, &[ZOOM], &[]), None, "dismissed: same call is not offered again");
        // A short drop (mute, rejoin) is the same call.
        assert_eq!(d.tick(40_000, false, &[], &[]), None);
        assert_eq!(d.tick(50_000, false, &[ZOOM], &[]), None);
        // The call ends; the next one is offered.
        assert_eq!(d.tick(200_000, false, &[], &[]), None);
        assert_eq!(d.tick(203_000, false, &[ZOOM], &[]), None);
        assert!(d.tick(206_000, false, &[ZOOM], &[]).flatten().is_some());
    }

    #[test]
    fn a_quick_mic_probe_is_not_a_call() {
        let mut d = Debounce::default();
        assert_eq!(d.tick(0, false, &[ZOOM], &[]), None);
        assert_eq!(d.tick(3_000, false, &[], &[]), None, "let go within one tick");
        assert_eq!(d.tick(6_000, false, &[ZOOM], &[]), None, "the hold starts again");
        assert!(d.tick(9_000, false, &[ZOOM], &[]).flatten().is_some());
        assert!(d.clear(), "turning detection off drops the offer");
        assert_eq!(d.tick(12_000, false, &[ZOOM], &[]), None, "and the hold starts again after it");
    }

    #[test]
    fn hides_when_the_call_ends_or_recording_starts() {
        let mut d = Debounce::default();
        d.tick(0, false, &[ZOOM], &[]);
        assert!(d.tick(3_000, false, &[ZOOM], &[]).flatten().is_some());
        assert_eq!(d.tick(70_000, false, &[], &[]), Some(None), "mic released past the grace period");
        d.tick(73_000, false, &[ZOOM], &[]);
        assert!(d.tick(76_000, false, &[ZOOM], &[]).flatten().is_some());
        assert_eq!(d.tick(79_000, true, &[ZOOM], &[]), Some(None), "recording hides it");
        assert_eq!(d.tick(82_000, false, &[ZOOM], &[]), None, "stopping a recording mid-call does not offer it again");
    }

    #[test]
    fn calendar_names_the_call_and_offers_once() {
        let now = 10 * 60_000;
        let events = vec![ev("sync", now + 30_000, now + 30 * 60_000, "https://zoom.us/j/9")];
        let mut d = Debounce::default();
        let p = d.tick(now, false, &[], &events).flatten().unwrap();
        assert_eq!(p, Prompt { title: "Event sync".into(), app: None });
        assert_eq!(d.tick(now + 60_000, false, &[ZOOM], &events), None, "joining the call keeps the same offer");
        d.respond();
        assert_eq!(d.tick(now + 63_000, false, &[ZOOM], &events), None, "neither the call nor the event is offered again");
        // A call during an event without a video link is still named after it.
        let mut d = Debounce::default();
        let busy = vec![Event { attendees: true, ..ev("1:1", now - 60_000, now + 60_000 * 30, "Room 2") }];
        assert_eq!(d.tick(now, false, &[], &busy), None, "no video link: not offered on its own");
        assert_eq!(d.tick(now + 3_000, false, &[ZOOM], &busy), None);
        assert_eq!(d.tick(now + 6_000, false, &[ZOOM], &busy).flatten().unwrap().title, "Event 1:1");
    }
}
