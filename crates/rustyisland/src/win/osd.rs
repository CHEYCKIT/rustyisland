//! Hides the shell's own volume / brightness / media OSD while the island runs, so the island's
//! mini OSD is the only one on screen. Windows keeps those popups in dedicated host windows —
//! `XamlExplorerHostIslandWindow` on Windows 11, `NativeHWNDHost` on Windows 10 — which we find by
//! class and keep hidden on a timer (hidden, not minimized: a "minimized" flyout host stays
//! hit-testable and once sat invisibly on top of the island, eating tab clicks). Same approach as
//! HideVolumeOSD and FluentFlyout; undocumented internals, so a Windows update can break it.

#![allow(non_snake_case)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{KEYEVENTF_KEYUP, VK_VOLUME_MUTE, keybd_event};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowRect, IsWindow, IsWindowVisible, ShowWindow, SW_HIDE,
};
use windows::core::w;

use super::log::log;

const TICK: Duration = Duration::from_millis(250);

static STOP: AtomicUsize = AtomicUsize::new(0);
static THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

/// Every shell flyout host `(hwnd, visible, rect)` — handles as `usize` for the same reason:
/// `XamlExplorerHostIslandWindow` on Windows 11 (volume, brightness, media, and whatever else
/// Explorer hosts — including the stuck empty one that caused dead clicks), `NativeHWNDHost` on
/// Windows 10. `FindWindowExW`, not `EnumWindows`: the stuck flyout is skipped by `EnumWindows`
/// but found this way. Only the class is checked: flyouts that lack the composition bridge
/// children used to slip past `find_osd` and stay on top of the island forever.
fn flyout_hosts() -> Vec<(usize, bool, RECT)> {
    let mut out = Vec::new();
    unsafe {
        for cls in [w!("XamlExplorerHostIslandWindow"), w!("NativeHWNDHost")] {
            let mut after = None;
            while let Ok(hwnd) = FindWindowExW(None, after, cls, None) {
                after = Some(hwnd);
                let mut rect = RECT::default();
                let _ = GetWindowRect(hwnd, &mut rect);
                out.push((hwnd.0 as usize, IsWindowVisible(hwnd).as_bool(), rect));
            }
        }
    }
    out
}

/// The host only exists once Windows has shown an OSD; two mute presses create it (mute on, then
/// off again) so the very first volume change doesn't flash the real popup.
fn trigger_creation() {
    unsafe {
        for _ in 0..2 {
            keybd_event(VK_VOLUME_MUTE.0 as u8, 0, Default::default(), 0);
            keybd_event(VK_VOLUME_MUTE.0 as u8, 0, KEYEVENTF_KEYUP, 0);
            std::thread::sleep(Duration::from_millis(60));
        }
    }
}

fn valid(hwnd: HWND) -> bool {
    hwnd.0 as usize != 0 && unsafe { IsWindow(Some(hwnd)).as_bool() }
}

fn run() {
    let mut triggered = false;
    loop {
        if STOP.load(Ordering::Relaxed) != 0 {
            break;
        }
        let hosts = flyout_hosts();
        if hosts.is_empty() && !triggered {
            triggered = true;
            trigger_creation();
        }
        for (raw, visible, rect) in hosts {
            let hwnd = HWND(raw as *mut _);
            // Only small hosts are shell OSDs. The same class also hosts interactive flyouts —
            // Task Switching (the touchpad/Alt-Tab switcher) is a fullscreen host; hiding it
            // closed the switcher the moment it opened. Panels like Quick Settings are tall too.
            let w = rect.right - rect.left;
            let h = rect.bottom - rect.top;
            if !visible || !valid(hwnd) || w > 1200 || h > 350 {
                continue;
            }
            unsafe {
                // SW_HIDE, not SW_MINIMIZE: these hosts stay hit-testable while "minimized" — a stuck
                // flyout went on eating island clicks invisibly. Windows re-shows the host itself
                // the next time a flyout is needed, so hiding needs no restore on exit.
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
        std::thread::sleep(TICK);
    }
}

/// Starts the watchdog thread (idempotent).
pub fn spawn() {
    let mut t = THREAD.lock().unwrap();
    if t.is_some() {
        return;
    }
    STOP.store(0, Ordering::Relaxed);
    *t = Some(std::thread::Builder::new().name("ri-osd".into()).spawn(run).unwrap());
    drop(t);
    log("osd watchdog started");
}

/// Stops the thread. Called on exit; safe to call twice. Hidden flyout hosts are left hidden —
/// Windows shows them again the next time it needs one.
pub fn shutdown() {
    STOP.store(1, Ordering::Relaxed);
    let t = THREAD.lock().unwrap().take();
    if let Some(t) = t {
        let _ = t.join();
        log("osd watchdog stopped");
    }
}
