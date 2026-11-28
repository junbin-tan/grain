//! Which apps are using the microphone (CoreAudio, no permission needed) and the floating
//! "Start notes" window, shown over other apps without taking focus.

use crate::dictation::macos::with_window;
use core_foundation::base::TCFType;
use core_foundation::string::{CFString, CFStringRef};
use objc2_app_kit::{NSEvent, NSScreen, NSStatusWindowLevel, NSWindowCollectionBehavior, NSWorkspace};
use objc2_foundation::{NSPoint, NSPointInRect};
use std::ffi::c_void;
use std::ptr::null;

#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

#[link(name = "CoreAudio", kind = "framework")]
extern "C" {
    fn AudioObjectGetPropertyDataSize(id: u32, address: *const Address, qualifier_size: u32, qualifier: *const c_void, size: *mut u32) -> i32;
    fn AudioObjectGetPropertyData(id: u32, address: *const Address, qualifier_size: u32, qualifier: *const c_void, size: *mut u32, data: *mut c_void) -> i32;
}

const fn fourcc(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}
const SYSTEM_OBJECT: u32 = 1;
const fn global(selector: u32) -> Address {
    Address { selector, scope: fourcc(b"glob"), element: 0 }
}

/// Read a fixed-size property. `T` is a plain number or a pointer-sized value.
fn get<T: Copy + Default>(object: u32, selector: u32) -> Option<T> {
    let mut value = T::default();
    let mut size = std::mem::size_of::<T>() as u32;
    let status = unsafe { AudioObjectGetPropertyData(object, &global(selector), 0, null(), &mut size, (&mut value as *mut T).cast()) };
    (status == 0).then_some(value)
}

/// kAudioDevicePropertyDeviceIsRunningSomewhere on the default input: one cheap read per tick.
fn default_input_running() -> bool {
    get::<u32>(SYSTEM_OBJECT, fourcc(b"dIn ")).filter(|&d| d != 0).and_then(|d| get::<u32>(d, fourcc(b"gone"))).is_some_and(|r| r != 0)
}

/// Bundle ids of processes with an active input stream (process objects, macOS 14.2+).
/// None when this macOS has no process objects.
fn input_processes() -> Option<Vec<String>> {
    let address = global(fourcc(b"prs#"));
    let mut size = 0u32;
    if unsafe { AudioObjectGetPropertyDataSize(SYSTEM_OBJECT, &address, 0, null(), &mut size) } != 0 {
        return None;
    }
    let mut ids = vec![0u32; size as usize / 4];
    if unsafe { AudioObjectGetPropertyData(SYSTEM_OBJECT, &address, 0, null(), &mut size, ids.as_mut_ptr().cast()) } != 0 {
        return None;
    }
    ids.truncate(size as usize / 4);
    Some(
        ids.into_iter()
            .filter(|&p| get::<u32>(p, fourcc(b"piri")) == Some(1))
            .filter_map(|p| {
                let s = get::<usize>(p, fourcc(b"pbid")).filter(|&s| s != 0)? as CFStringRef;
                // The caller owns the returned CFString.
                Some(unsafe { CFString::wrap_under_create_rule(s) }.to_string())
            })
            .collect(),
    )
}

/// Bundle ids of whatever is capturing from any microphone now. Grain's own helper shows up as
/// `computer.grain.capture`, which is not a meeting app. Before macOS 14.2 there are no process
/// objects: when the default input is busy the frontmost app is assumed, unless Grain holds it.
pub fn mic_users(grain_busy: bool) -> Vec<String> {
    // Process objects cover every input device, so a call on a headset mic is seen too.
    if let Some(list) = input_processes() {
        return list;
    }
    if grain_busy || !default_input_running() {
        return vec![];
    }
    NSWorkspace::sharedWorkspace().frontmostApplication().and_then(|a| a.bundleIdentifier()).map(|b| b.to_string()).into_iter().collect()
}

/// Top right of the display under the mouse, like a notification, without activating Grain.
pub fn show_prompt(app: &tauri::AppHandle) {
    with_window(app, "prompt", |window, mtm| {
        let mouse = NSEvent::mouseLocation();
        let screens = NSScreen::screens(mtm);
        if let Some(screen) = screens.iter().find(|s| NSPointInRect(mouse, s.frame())).or_else(|| NSScreen::mainScreen(mtm)) {
            let (frame, size) = (screen.visibleFrame(), window.frame().size);
            window.setFrameOrigin(NSPoint::new(frame.origin.x + frame.size.width - size.width - 8.0, frame.origin.y + frame.size.height - size.height - 8.0));
        }
        window.setCollectionBehavior(NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary | NSWindowCollectionBehavior::Stationary);
        window.setLevel(NSStatusWindowLevel);
        window.orderFrontRegardless();
    });
}

pub fn hide_prompt(app: &tauri::AppHandle) {
    with_window(app, "prompt", |window, _| window.orderOut(None));
}

#[cfg(test)]
mod tests {
    /// Smoke test on the real CoreAudio of this Mac: must not crash, whatever is using the mic.
    #[test]
    fn reads_microphone_users() {
        let users = super::mic_users(false);
        eprintln!("default input running: {}, users: {users:?}", super::default_input_running());
    }
}
