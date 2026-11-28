//! macOS dictation shortcuts, pasteboard transactions and the nonactivating overlay.
//! The manager loop, Command–V layout lookup and receipt timing are adapted from
//! Handy (https://github.com/cjpais/Handy, MIT, copyright 2025 CJ Pais).
//!
//! Permission is hereby granted, free of charge, to any person obtaining a copy
//! of this software and associated documentation files (the "Software"), to deal
//! in the Software without restriction, including without limitation the rights
//! to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
//! copies of the Software, and to permit persons to whom the Software is
//! furnished to do so, subject to the following conditions:
//!
//! The above copyright notice and this permission notice shall be included in all
//! copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
//! AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//! LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
//! OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
//! SOFTWARE.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{anyhow, ensure, Context, Result};
use core_foundation::{
    base::{CFType, CFTypeRef, TCFType},
    boolean::CFBoolean,
    data::{CFDataGetBytePtr, CFDataGetLength, CFDataRef},
    dictionary::{CFDictionary, CFDictionaryRef},
    string::{CFString, CFStringRef},
};
use core_graphics::{
    event::{CGEvent, CGEventFlags, CGEventTapLocation},
    event_source::{CGEventSource, CGEventSourceStateID},
};
use dispatch2::MainThreadBound;
use handy_keys::{Hotkey, HotkeyId, HotkeyManager, HotkeyState, Key, Modifiers};
use objc2::{
    define_class, msg_send, rc::Retained, runtime::ProtocolObject, AnyThread, DefinedClass,
    MainThreadMarker,
};
use objc2_app_kit::{
    NSEvent, NSPasteboard, NSPasteboardContentsOptions, NSPasteboardItem,
    NSPasteboardItemDataProvider, NSPasteboardTypeString, NSPasteboardWriting, NSScreen,
    NSStatusWindowLevel, NSWindow, NSWindowCollectionBehavior, NSWorkspace,
};
use objc2_foundation::{
    NSArray, NSData, NSObject, NSObjectProtocol, NSPoint, NSPointInRect, NSString,
};
use tauri::Manager;

/// Raw shortcut edges. The dictation state machine timestamps and interprets them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEvent {
    Down,
    Up,
    Escape,
}

enum Command {
    Escape(bool),
    Stop,
}

/// Owns the blocking tap. Only the manager thread registers and unregisters bindings.
pub struct Hotkeys {
    commands: mpsc::Sender<Command>,
    thread: Option<JoinHandle<()>>,
}

impl Hotkeys {
    /// Register the blocking shortcut. The callback runs on the manager thread.
    pub fn start(
        binding: &str,
        on_event: Box<dyn Fn(KeyEvent) + Send + 'static>,
    ) -> Result<Hotkeys> {
        let binding: Hotkey = binding.parse()?;
        ensure!(
            binding.key != Some(Key::Escape),
            "Escape is reserved for cancelling dictation."
        );
        let manager = HotkeyManager::new_with_blocking()?;
        let id = manager.register(binding)?;
        let (commands, rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("dictation-keys".into())
            .spawn(move || {
                let mut escape = None;
                let mut held = false;
                let mut armed = false;
                loop {
                    while let Some(event) = manager.try_recv() {
                        if event.id == id {
                            held = event.state == HotkeyState::Pressed;
                            arm_escape(&manager, &mut escape, armed, held, binding);
                            on_event(if held { KeyEvent::Down } else { KeyEvent::Up });
                        } else if escape.is_some_and(|(_, id)| event.id == id)
                            && event.state == HotkeyState::Pressed
                        {
                            on_event(KeyEvent::Escape);
                        }
                    }
                    match rx.recv_timeout(Duration::from_millis(10)) {
                        Ok(Command::Escape(value)) => {
                            armed = value;
                            arm_escape(&manager, &mut escape, armed, held, binding);
                        }
                        Ok(Command::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                }
                arm_escape(&manager, &mut escape, false, held, binding);
                let _ = manager.unregister(id);
            })?;
        Ok(Hotkeys {
            commands,
            thread: Some(thread),
        })
    }

    /// Arm Escape for the active dictation, or release it back to the focused app.
    pub fn set_escape(&self, armed: bool) {
        let _ = self.commands.send(Command::Escape(armed));
    }
}

fn arm_escape(
    manager: &HotkeyManager,
    current: &mut Option<(Hotkey, HotkeyId)>,
    armed: bool,
    held: bool,
    binding: Hotkey,
) {
    // handy-keys matches modifiers exactly, including Fn while the dictation key is held.
    let modifiers = if held {
        binding.modifiers
    } else {
        Modifiers::empty()
    };
    let wanted = armed.then_some(Hotkey {
        modifiers,
        key: Some(Key::Escape),
    });
    if current.map(|(key, _)| key) == wanted {
        return;
    }
    if let Some((_, id)) = current.take() {
        let _ = manager.unregister(id);
    }
    if let Some(key) = wanted {
        match manager.register(key) {
            Ok(id) => *current = Some((key, id)),
            Err(err) => eprintln!("Could not register dictation Escape shortcut: {err}"),
        }
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Stop);
        if let Some(thread) = self.thread.take() {
            if thread.thread().id() != thread::current().id() {
                let _ = thread.join();
            }
        }
    }
}

/// Parse a handy-keys binding and return the spelling used by Settings.
pub fn validate_binding(binding: &str) -> Result<String> {
    let hotkey: Hotkey = binding.parse()?;
    Ok(hotkey.to_handy_string().replace("ctrl", "control"))
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    static kAXTrustedCheckOptionPrompt: CFStringRef;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> u8;
}

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
    fn TISCopyCurrentKeyboardLayoutInputSource() -> CFTypeRef;
    static kTISPropertyUnicodeKeyLayoutData: CFStringRef;
    fn TISGetInputSourceProperty(source: CFTypeRef, key: CFStringRef) -> CFDataRef;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        layout: *const u8,
        key: u16,
        action: u16,
        modifiers: u32,
        keyboard: u32,
        options: u32,
        dead_key: *mut u32,
        capacity: usize,
        length: *mut usize,
        chars: *mut u16,
    ) -> i32;
}

/// Check Accessibility trust and optionally ask macOS to prompt the user.
pub fn accessibility_trusted(prompt: bool) -> bool {
    // ApplicationServices owns this constant. The dictionary stays alive through the call.
    let key = unsafe { CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt) };
    let options = CFDictionary::from_CFType_pairs(&[(key, CFBoolean::from(prompt))]);
    unsafe { AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef()) != 0 }
}

/// PID of the frontmost application according to NSWorkspace.
pub fn frontmost_pid() -> Option<i32> {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map(|app| app.processIdentifier())
        .filter(|&pid| pid > 0)
}

/// Secure Input suppresses tap-based keyed shortcuts (including Esc). Fn changes can still arrive.
pub fn secure_input_enabled() -> bool {
    unsafe { IsSecureEventInputEnabled() != 0 }
}

/// TIS is main-thread-only. Command-modified translation also handles Dvorak–QWERTY ⌘.
fn paste_keycode(_mtm: MainThreadMarker) -> Result<u16> {
    let source = unsafe { TISCopyCurrentKeyboardLayoutInputSource() };
    ensure!(!source.is_null(), "The keyboard layout is unavailable.");
    let source = unsafe { CFType::wrap_under_create_rule(source) };
    let data = unsafe {
        TISGetInputSourceProperty(source.as_CFTypeRef(), kTISPropertyUnicodeKeyLayoutData)
    };
    ensure!(
        !data.is_null() && unsafe { CFDataGetLength(data) } > 0,
        "The keyboard layout has no key map."
    );
    // The retained input source owns the layout bytes throughout the scan.
    let layout = unsafe { CFDataGetBytePtr(data) };
    let keyboard_type = u32::from(unsafe { LMGetKbdType() });
    const DISPLAY: u16 = 3;
    const COMMAND: u32 = 1; // Carbon cmdKey shifted right by eight bits.
    const NO_DEAD_KEYS: u32 = 1;
    Ok((0..128)
        .find(|&key| {
            let mut chars = [0u16; 4];
            let mut length = 0;
            let status = unsafe {
                UCKeyTranslate(
                    layout,
                    key,
                    DISPLAY,
                    COMMAND,
                    keyboard_type,
                    NO_DEAD_KEYS,
                    &mut 0,
                    chars.len(),
                    &mut length,
                    chars.as_mut_ptr(),
                )
            };
            status == 0 && length == 1 && chars[0] == u16::from(b'v')
        })
        .unwrap_or(9)) // kVK_ANSI_V, Handy's fallback when the layout has no "v"
}

const COMMAND_KEY: u16 = 55; // kVK_Command
const CHORD_HOLD: Duration = Duration::from_millis(100);

/// Keyboard events carry only the flags given, so a modifier still held for the shortcut can't join the chord.
fn key_event(code: u16, down: bool, flags: CGEventFlags) -> Result<CGEvent> {
    let source = CGEventSource::new(CGEventSourceStateID::Private)
        .map_err(|_| anyhow!("Could not create a keyboard event source."))?;
    let key = CGEvent::new_keyboard_event(source, code, down)
        .map_err(|_| anyhow!("Could not create the paste shortcut."))?;
    key.set_flags(flags);
    Ok(key)
}

const QUIET_PERIOD: Duration = Duration::from_millis(200);
const RESTORE_TIMEOUT: Duration = Duration::from_secs(8);
const FAILED_INJECTION_TIMEOUT: Duration = Duration::from_millis(500);

struct TxState {
    published_at: Instant,
    injected_at: Option<Instant>,
    last_receipt: Option<Instant>,
    injection_failed: bool,
    ownership_lost: bool,
}

impl TxState {
    fn new() -> Self {
        Self {
            published_at: Instant::now(),
            injected_at: None,
            last_receipt: None,
            injection_failed: false,
            ownership_lost: false,
        }
    }
    fn receipt_after_injection(&self) -> Option<Instant> {
        let injected = self.injected_at?;
        self.last_receipt.filter(|&at| at >= injected)
    }
    fn may_restore(&self) -> bool {
        !self.ownership_lost && (self.injection_failed || self.receipt_after_injection().is_some())
    }
}

#[derive(Debug, PartialEq)]
enum WaitDecision {
    KeepWaiting,
    Finish,
}

// Handy's deadline ends the wait. A successful injection still requires a read to restore.
fn evaluate(state: &TxState, now: Instant) -> WaitDecision {
    let timeout = if state.injection_failed {
        FAILED_INJECTION_TIMEOUT
    } else {
        RESTORE_TIMEOUT
    };
    if state.ownership_lost
        || now.duration_since(state.published_at) >= timeout
        || state
            .receipt_after_injection()
            .is_some_and(|at| now.duration_since(at) >= QUIET_PERIOD)
    {
        WaitDecision::Finish
    } else {
        WaitDecision::KeepWaiting
    }
}

struct ProviderIvars {
    text: String,
    state: Arc<Mutex<TxState>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "GrainDictationPasteProvider"]
    #[ivars = ProviderIvars]
    struct PasteProvider;

    unsafe impl NSObjectProtocol for PasteProvider {}
    unsafe impl NSPasteboardItemDataProvider for PasteProvider {
        #[unsafe(method(pasteboard:item:provideDataForType:))]
        fn provide(&self, _board: Option<&NSPasteboard>, item: &NSPasteboardItem, kind: &NSString) {
            let ivars = self.ivars();
            ivars.state.lock().unwrap().last_receipt = Some(Instant::now());
            if !item.setString_forType(&NSString::from_str(&ivars.text), kind) {
                ivars.state.lock().unwrap().last_receipt = None;
            }
        }

        #[unsafe(method(pasteboardFinishedWithDataProvider:))]
        fn finished(&self, _board: &NSPasteboard) {
            // An unread promise was withdrawn. Calling changeCount here re-enters this callback.
            let mut state = self.ivars().state.lock().unwrap();
            if state.last_receipt.is_none() {
                state.ownership_lost = true;
            }
        }
    }
);

type Items = NSArray<ProtocolObject<dyn NSPasteboardWriting>>;

fn snapshot(board: &NSPasteboard) -> Result<Retained<Items>> {
    let items = board
        .pasteboardItems()
        .context("Could not read the clipboard.")?;
    let mut copies = Vec::with_capacity(items.len());
    for item in items.iter() {
        // AppKit forbids writing an item that was already bound to a pasteboard.
        let copy = NSPasteboardItem::new();
        for kind in item.types().iter() {
            // A format its owner can no longer provide is skipped, so one stale promise can't block dictation.
            if let Some(data) = item.dataForType(&kind) {
                copy.setData_forType(&data, &kind);
            }
        }
        if !copy.types().is_empty() {
            copies.push(ProtocolObject::from_retained(copy));
        }
    }
    Ok(Items::from_retained_slice(&copies))
}

fn prepare(board: &NSPasteboard) -> isize {
    board.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly)
}

fn restore(board: &NSPasteboard, count: isize, saved: &Items) -> Result<()> {
    if board.changeCount() == count {
        prepare(board);
        ensure!(
            saved.is_empty() || board.writeObjects(saved),
            "Could not restore the clipboard."
        );
    }
    Ok(())
}

fn promised_text(text: String, state: Arc<Mutex<TxState>>) -> Result<Retained<Items>> {
    let provider = PasteProvider::alloc().set_ivars(ProviderIvars { text, state });
    let provider: Retained<PasteProvider> = unsafe { msg_send![super(provider), init] };
    let item = NSPasteboardItem::new();
    let types = NSArray::from_slice(&[unsafe { NSPasteboardTypeString }]);
    ensure!(
        item.setDataProvider_forTypes(ProtocolObject::from_ref(&*provider), &types),
        "Could not prepare the dictated text."
    );
    // Well-behaved clipboard managers skip these markers. Only the text type is lazy.
    for marker in [
        "org.nspasteboard.TransientType",
        "org.nspasteboard.ConcealedType",
        "org.nspasteboard.AutoGeneratedType",
    ] {
        ensure!(
            item.setData_forType(&NSData::new(), &NSString::from_str(marker)),
            "Could not mark the dictated text as transient."
        );
    }
    Ok(Items::from_slice(&[ProtocolObject::from_ref(&*item)]))
}

fn check_target(target: i32) -> Result<()> {
    ensure!(
        accessibility_trusted(false) && !secure_input_enabled() && frontmost_pid() == Some(target),
        "The dictation destination is unavailable."
    );
    Ok(())
}

struct Pending {
    saved: MainThreadBound<Retained<Items>>,
    count: isize,
    state: Arc<Mutex<TxState>>,
}

fn publish_and_post(
    mtm: MainThreadMarker,
    target: i32,
    text: String,
) -> Result<(Pending, Result<()>)> {
    check_target(target)?;
    let code = paste_keycode(mtm)?;
    let (command, down, up) = (
        key_event(COMMAND_KEY, true, CGEventFlags::CGEventFlagCommand)?,
        key_event(code, true, CGEventFlags::CGEventFlagCommand)?,
        key_event(code, false, CGEventFlags::CGEventFlagCommand)?,
    );
    let board = NSPasteboard::generalPasteboard();
    let original = board.changeCount();
    let saved = snapshot(&board)?;
    let state = Arc::new(Mutex::new(TxState::new()));
    let promise = promised_text(text, state.clone())?;
    // Materializing another app's promised formats may take time or prompt the user.
    check_target(target)?;
    ensure!(
        board.changeCount() == original,
        "The clipboard changed during dictation."
    );
    let count = prepare(&board);
    if !board.writeObjects(&promise) {
        restore(&board, count, &saved)?;
        anyhow::bail!("Could not publish the dictated text.");
    }
    let result = check_target(target).and_then(|()| {
        ensure!(
            board.changeCount() == count,
            "The clipboard changed before paste."
        );
        // Like Handy: a real ⌘ press through the HID stream; ⌘ is released after CHORD_HOLD (see `paste`).
        command.post(CGEventTapLocation::HID);
        state.lock().unwrap().injected_at = Some(Instant::now());
        down.post(CGEventTapLocation::HID);
        up.post(CGEventTapLocation::HID);
        Ok(())
    });
    state.lock().unwrap().injection_failed = result.is_err();
    Ok((
        Pending {
            saved: MainThreadBound::new(saved, mtm),
            count,
            state,
        },
        result,
    ))
}

fn on_main<T: Send + 'static>(
    app: &tauri::AppHandle,
    f: impl FnOnce(MainThreadMarker) -> Result<T> + Send + 'static,
) -> Result<T> {
    let (tx, rx) = mpsc::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(f(MainThreadMarker::new().expect("Tauri main thread")));
    })?;
    rx.recv()?
}

/// Post one Command–V. Call from spawn_blocking. The clipboard restore finishes asynchronously.
pub fn paste(app: &tauri::AppHandle, text: &str) -> Result<()> {
    ensure!(
        MainThreadMarker::new().is_none(),
        "Paste must run on a worker thread."
    );
    let target = frontmost_pid().context("There is no frontmost application.")?;
    let app = app.clone();
    let text = text.to_owned();
    let (posted, result) = mpsc::channel();
    thread::Builder::new()
        .name("dictation-paste".into())
        .spawn(move || {
            // A second dictation must not snapshot or replace the first one's unread promise.
            static TRANSACTION: Mutex<()> = Mutex::new(());
            static QUEUED: AtomicUsize = AtomicUsize::new(0);
            QUEUED.fetch_add(1, Ordering::SeqCst);
            let _transaction = TRANSACTION.lock().unwrap();
            QUEUED.fetch_sub(1, Ordering::SeqCst);
            let pending = match on_main(&app, move |mtm| publish_and_post(mtm, target, text)) {
                Ok((pending, status)) => {
                    if status.is_ok() {
                        // Handy #165: some apps poll the global modifier state and miss a chord released at once.
                        thread::sleep(CHORD_HOLD);
                        if let Ok(release) = key_event(COMMAND_KEY, false, CGEventFlags::CGEventFlagNull) {
                            release.post(CGEventTapLocation::HID);
                        }
                    }
                    let _ = posted.send(status);
                    pending
                }
                Err(err) => {
                    let _ = posted.send(Err(err));
                    return;
                }
            };
            // Unread and another paste waiting: stop now, since no restore follows without a read.
            while evaluate(&pending.state.lock().unwrap(), Instant::now()) == WaitDecision::KeepWaiting
                && !(QUEUED.load(Ordering::SeqCst) > 0 && pending.state.lock().unwrap().receipt_after_injection().is_none())
            {
                thread::sleep(Duration::from_millis(15));
            }
            if let Err(err) = on_main(&app, move |mtm| {
                if pending.state.lock().unwrap().may_restore() {
                    restore(
                        &NSPasteboard::generalPasteboard(),
                        pending.count,
                        pending.saved.get(mtm),
                    )?;
                }
                Ok(())
            }) {
                eprintln!("Dictation clipboard restore failed: {err}");
            }
        })?;
    result.recv()?
}

/// Put text on the current host's clipboard. The main queue serializes this with paste and restore.
pub fn copy_text(text: &str) -> Result<()> {
    dispatch2::run_on_main(|_| {
        let board = NSPasteboard::generalPasteboard();
        let item = NSPasteboardItem::new();
        ensure!(
            item.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString }),
            "Could not prepare the dictated text."
        );
        prepare(&board);
        ensure!(
            board.writeObjects(&Items::from_slice(&[ProtocolObject::from_ref(&*item)])),
            "Could not copy the dictated text."
        );
        Ok(())
    })
}

/// Run `f` on the main thread with the native window behind a Tauri window label.
pub(crate) fn with_window(
    app: &tauri::AppHandle,
    label: &str,
    f: impl FnOnce(&NSWindow, MainThreadMarker) + Send + 'static,
) {
    let Some(window) = app.get_webview_window(label) else {
        return;
    };
    let _ = app.run_on_main_thread(move || {
        if let Ok(ptr) = window.ns_window() {
            // Tauri owns this NSWindow for the duration of the main-thread closure.
            if let Some(native) = unsafe { ptr.cast::<NSWindow>().as_ref() } {
                f(native, MainThreadMarker::new().expect("Tauri main thread"));
            }
        }
    });
}

/// Order the click-through overlay front on the mouse's display without taking focus.
pub fn show_overlay(app: &tauri::AppHandle) {
    with_window(app, "dictation", |window, mtm| {
        let mouse = NSEvent::mouseLocation();
        let screens = NSScreen::screens(mtm);
        if let Some(screen) = screens
            .iter()
            .find(|s| NSPointInRect(mouse, s.frame()))
            .or_else(|| NSScreen::mainScreen(mtm))
        {
            let frame = screen.visibleFrame();
            window.setFrameOrigin(NSPoint::new(
                frame.origin.x + (frame.size.width - window.frame().size.width) / 2.0,
                frame.origin.y + 72.0,
            ));
        }
        window.setIgnoresMouseEvents(true);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary,
        );
        window.setLevel(NSStatusWindowLevel);
        window.orderFrontRegardless();
    });
}

/// Order the overlay out on the main thread.
pub fn hide_overlay(app: &tauri::AppHandle) {
    with_window(app, "dictation", |window, _| window.orderOut(None));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_shortcuts_round_trip() {
        for binding in ["fn", "option+space", "control+option+space"] {
            assert_eq!(validate_binding(binding).unwrap(), binding);
        }
        assert!(validate_binding("not-a-shortcut").is_err());
    }

    fn state_after_publish(published_ago: Duration) -> TxState {
        TxState {
            published_at: Instant::now() - published_ago,
            ..TxState::new()
        }
    }

    #[test]
    fn keeps_waiting_without_receipt_within_timeout() {
        let s = state_after_publish(Duration::from_millis(100));
        assert_eq!(evaluate(&s, Instant::now()), WaitDecision::KeepWaiting);
    }

    #[test]
    fn finishes_after_quiet_period_once_read() {
        let mut s = state_after_publish(Duration::from_millis(300));
        s.injected_at = Some(Instant::now() - Duration::from_millis(250));
        s.last_receipt = Some(Instant::now() - QUIET_PERIOD);
        assert_eq!(evaluate(&s, Instant::now()), WaitDecision::Finish);
        assert!(s.may_restore());
    }

    #[test]
    fn waits_through_quiet_period_after_recent_read() {
        let mut s = state_after_publish(Duration::from_millis(300));
        s.injected_at = Some(Instant::now() - Duration::from_millis(100));
        s.last_receipt = Some(Instant::now() - Duration::from_millis(50));
        assert_eq!(evaluate(&s, Instant::now()), WaitDecision::KeepWaiting);
    }

    #[test]
    fn pre_injection_receipt_does_not_count() {
        let mut s = state_after_publish(Duration::from_millis(300));
        s.last_receipt = Some(Instant::now() - Duration::from_millis(200));
        s.injected_at = Some(Instant::now() - Duration::from_millis(100));
        assert!(!s.may_restore());
        assert_eq!(evaluate(&s, Instant::now()), WaitDecision::KeepWaiting);
    }

    #[test]
    fn finishes_on_timeout_without_receipt() {
        let mut s = state_after_publish(RESTORE_TIMEOUT);
        s.injected_at = Some(s.published_at);
        assert_eq!(evaluate(&s, Instant::now()), WaitDecision::Finish);
        assert!(!s.may_restore());
    }

    #[test]
    fn failed_injection_uses_short_timeout() {
        let mut s = state_after_publish(FAILED_INJECTION_TIMEOUT);
        s.injection_failed = true;
        assert_eq!(evaluate(&s, Instant::now()), WaitDecision::Finish);
        assert!(s.may_restore());
    }

    #[test]
    fn ownership_loss_finishes_immediately() {
        let mut s = state_after_publish(Duration::from_millis(10));
        s.ownership_lost = true;
        assert_eq!(evaluate(&s, Instant::now()), WaitDecision::Finish);
        assert!(!s.may_restore());
    }

    #[test]
    fn private_pasteboard_round_trips_all_items_and_respects_a_new_owner() {
        objc2::rc::autoreleasepool(|_| {
            let board = NSPasteboard::pasteboardWithUniqueName();
            let plain = unsafe { NSPasteboardTypeString };
            let custom = NSString::from_str("computer.grain.test");
            let first = NSPasteboardItem::new();
            assert!(first.setString_forType(&NSString::from_str("one"), plain));
            assert!(first.setData_forType(&NSData::with_bytes(&[0, 255, 42]), &custom));
            let second = NSPasteboardItem::new();
            assert!(second.setString_forType(&NSString::from_str("two"), plain));
            prepare(&board);
            assert!(board.writeObjects(&Items::from_slice(&[
                ProtocolObject::from_ref(&*first),
                ProtocolObject::from_ref(&*second),
            ])));
            let saved = snapshot(&board).unwrap();
            let state = Arc::new(Mutex::new(TxState::new()));
            let promise = promised_text("dictation".into(), state.clone()).unwrap();
            let count = prepare(&board);
            assert!(board.writeObjects(&promise));
            drop(promise);
            assert!(state.lock().unwrap().last_receipt.is_none());
            restore(&board, count, &saved).unwrap();
            assert!(state.lock().unwrap().ownership_lost);
            let items = board.pasteboardItems().unwrap();
            assert_eq!(items.len(), 2);
            let one = items.objectAtIndex(0);
            assert_eq!(one.stringForType(plain).unwrap().to_string(), "one");
            assert_eq!(one.dataForType(&custom).unwrap().to_vec(), [0, 255, 42]);
            assert_eq!(
                items
                    .objectAtIndex(1)
                    .stringForType(plain)
                    .unwrap()
                    .to_string(),
                "two"
            );

            prepare(&board);
            assert!(board.setString_forType(&NSString::from_str("new copy"), plain));
            restore(&board, count, &saved).unwrap();
            assert_eq!(board.stringForType(plain).unwrap().to_string(), "new copy");
            // objc2 omits this oneway method. Release only the test's unique pasteboard.
            let _: () = unsafe { msg_send![&*board, releaseGlobally] };
        });
    }
}
