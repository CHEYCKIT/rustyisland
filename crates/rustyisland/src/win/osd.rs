//! Hides the shell's own volume / brightness / media OSD while the island runs, so the island's
//! mini OSD is the only one on screen (#36):
//! 1. Intercepts `VK_VOLUME_UP`, `VK_VOLUME_DOWN`, and `VK_VOLUME_MUTE` in `WH_KEYBOARD_LL` and
//!    drives Core Audio directly, so Explorer never opens the native volume flyout at all.
//! 2. Clips untitled small shell OSD hosts (`XamlExplorerHostIslandWindow` on Windows 11,
//!    `NativeHWNDHost` on Windows 10) with an empty `SetWindowRgn` so brightness (and any
//!    non-keyboard volume) changes stay invisible and non-hit-testable even across repeated
//!    `ShowWindow(SW_SHOW)` calls, and restores the region on exit or if the host grows.
//! 3. Watches `EVENT_OBJECT_SHOW` / `EVENT_OBJECT_UNCLOAKED` via `SetWinEventHook` plus a 500 ms
//!    fallback timer and `hide_now()` calls to catch newly created or stuck hosts with `SW_HIDE`.
//!
//! Hidden, not minimized: a "minimized" flyout host stays hit-testable and once sat invisibly on
//! top of the island, eating tab clicks. Undocumented shell internals, so a Windows update can
//! break it.

#![allow(non_snake_case)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject, SetWindowRgn};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_VOLUME_DOWN, VK_VOLUME_MUTE, VK_VOLUME_UP};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED, FindWindowExW,
    GetClassNameW, GetMessageW, GetWindowRect, GetWindowTextLengthW, IsWindow, IsWindowVisible,
    KBDLLHOOKSTRUCT, KillTimer, MSG, OBJID_WINDOW, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
    SW_HIDE, SetTimer, SetWindowsHookExW, ShowWindow, TranslateMessage, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_KEYDOWN, WM_KEYUP, WM_QUIT,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER,
};
use windows::core::w;

use super::log::log;

const FALLBACK_MS: u32 = 500;
const OSD_CLASSES: [&str; 2] = ["XamlExplorerHostIslandWindow", "NativeHWNDHost"];

static STOP: AtomicBool = AtomicBool::new(false);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static THREAD_ID: AtomicU32 = AtomicU32::new(0);
static THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);
static CLIPPED: Mutex<Vec<usize>> = Mutex::new(Vec::new());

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

fn is_osd_class(hwnd: HWND) -> bool {
    let mut buf = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return false;
    }
    let name = String::from_utf16_lossy(&buf[..len as usize]);
    OSD_CLASSES.contains(&name.as_str())
}

fn valid(hwnd: HWND) -> bool {
    hwnd.0 as usize != 0 && unsafe { IsWindow(Some(hwnd)).as_bool() }
}

fn is_small_osd_rect(rect: &RECT) -> bool {
    // Only small hosts are shell OSDs. The same class also hosts interactive flyouts —
    // Task Switching (the touchpad/Alt-Tab switcher) is a fullscreen host; hiding it
    // closed the switcher the moment it opened. Panels like Quick Settings are tall too.
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    w > 0 && h > 0 && w <= 1200 && h <= 350
}

fn clip_osd(hwnd: HWND) {
    let raw = hwnd.0 as usize;
    let mut list = CLIPPED.lock().unwrap_or_else(|e| e.into_inner());
    if list.contains(&raw) {
        return;
    }
    unsafe {
        let rgn = CreateRectRgn(0, 0, 0, 0);
        if rgn.0.is_null() {
            return;
        }
        // On success the OS takes ownership of `rgn`; only delete it on failure.
        if SetWindowRgn(hwnd, Some(rgn), true) == 0 {
            let _ = DeleteObject(rgn.into());
            return;
        }
    }
    list.push(raw);
}

fn restore_if_large(hwnd: HWND, rect: &RECT) {
    if is_small_osd_rect(rect) {
        return;
    }
    let raw = hwnd.0 as usize;
    let mut list = CLIPPED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(pos) = list.iter().position(|&h| h == raw) {
        list.swap_remove(pos);
        drop(list);
        unsafe {
            let _ = SetWindowRgn(hwnd, None, true);
        }
    }
}

fn restore_all_clipped() {
    let hwnds: Vec<usize> = {
        let mut list = CLIPPED.lock().unwrap_or_else(|e| e.into_inner());
        list.drain(..).collect()
    };
    for raw in hwnds {
        let hwnd = HWND(raw as *mut _);
        if valid(hwnd) {
            unsafe {
                let _ = SetWindowRgn(hwnd, None, true);
            }
        }
    }
}

fn hide_if_osd(hwnd: HWND) {
    if !valid(hwnd) {
        return;
    }
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return;
    }
    if !is_small_osd_rect(&rect) {
        restore_if_large(hwnd, &rect);
        return;
    }
    if unsafe { GetWindowTextLengthW(hwnd) } == 0 {
        clip_osd(hwnd);
    }
    if unsafe { IsWindowVisible(hwnd).as_bool() } {
        unsafe {
            // SW_HIDE, not SW_MINIMIZE: these hosts stay hit-testable while "minimized" — a stuck
            // flyout went on eating island clicks invisibly. Windows re-shows the host itself
            // the next time a flyout is needed, so hiding needs no restore on exit.
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

fn hide_all() {
    for (raw, visible, rect) in flyout_hosts() {
        let hwnd = HWND(raw as *mut _);
        if !valid(hwnd) {
            continue;
        }
        if !is_small_osd_rect(&rect) {
            restore_if_large(hwnd, &rect);
            continue;
        }
        if unsafe { GetWindowTextLengthW(hwnd) } == 0 {
            clip_osd(hwnd);
        }
        if visible {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }
}

/// Immediately sweeps, clips, and hides any shell OSD host when volume or brightness changes.
/// No-op when the watchdog is not active.
pub fn hide_now() {
    if ACTIVE.load(Ordering::Relaxed) {
        hide_all();
    }
}

unsafe extern "system" fn on_key(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && lp.0 != 0 {
        let kb = unsafe { &*(lp.0 as *const KBDLLHOOKSTRUCT) };
        let vk = kb.vkCode as u16;
        let msg = wp.0 as u32;
        if vk == VK_VOLUME_UP.0 || vk == VK_VOLUME_DOWN.0 || vk == VK_VOLUME_MUTE.0 {
            match msg {
                WM_KEYDOWN | WM_SYSKEYDOWN => {
                    if vk == VK_VOLUME_UP.0 {
                        super::volume::step_up();
                    } else if vk == VK_VOLUME_DOWN.0 {
                        super::volume::step_down();
                    } else {
                        super::volume::toggle_mute();
                    }
                    return LRESULT(1);
                }
                WM_KEYUP | WM_SYSKEYUP => return LRESULT(1),
                _ => {}
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

unsafe extern "system" fn on_win_event(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if id_object != OBJID_WINDOW.0 || id_child != 0 || hwnd.0.is_null() {
        return;
    }
    if is_osd_class(hwnd) {
        hide_if_osd(hwnd);
    }
}

fn run() {
    let mut msg = MSG::default();
    unsafe {
        // Force creation of this thread's message queue before exposing THREAD_ID to shutdown().
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
    }
    let tid = unsafe { GetCurrentThreadId() };
    THREAD_ID.store(tid, Ordering::SeqCst);
    if STOP.load(Ordering::SeqCst) {
        THREAD_ID.store(0, Ordering::SeqCst);
        return;
    }

    ACTIVE.store(true, Ordering::SeqCst);
    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    let hook_show = unsafe {
        SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, Some(on_win_event), 0, 0, flags)
    };
    let hook_uncloaked = unsafe {
        SetWinEventHook(
            EVENT_OBJECT_UNCLOAKED,
            EVENT_OBJECT_UNCLOAKED,
            None,
            Some(on_win_event),
            0,
            0,
            flags,
        )
    };
    let hook_key = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), None, 0) }.ok();

    hide_all();

    let timer_id = if !STOP.load(Ordering::SeqCst) {
        unsafe { SetTimer(None, 0, FALLBACK_MS, None) }
    } else {
        0
    };

    while !STOP.load(Ordering::SeqCst) {
        let res = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if res.0 <= 0 {
            break;
        }
        if msg.message == WM_TIMER {
            hide_all();
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    unsafe {
        if timer_id != 0 {
            let _ = KillTimer(None, timer_id);
        }
        if let Some(h) = hook_key {
            let _ = UnhookWindowsHookEx(h);
        }
        if !hook_show.0.is_null() {
            let _ = UnhookWinEvent(hook_show);
        }
        if !hook_uncloaked.0.is_null() {
            let _ = UnhookWinEvent(hook_uncloaked);
        }
    }
    restore_all_clipped();
    ACTIVE.store(false, Ordering::SeqCst);
    THREAD_ID.store(0, Ordering::SeqCst);
}

/// Starts the watchdog thread (idempotent).
pub fn spawn() {
    let mut t = THREAD.lock().unwrap();
    if t.is_some() {
        return;
    }
    STOP.store(false, Ordering::SeqCst);
    *t = Some(std::thread::Builder::new().name("ri-osd".into()).spawn(run).unwrap());
    drop(t);
    log("osd watchdog started");
}

/// Stops the thread and restores any clipped shell OSD host regions. Called on exit; safe to call twice.
pub fn shutdown() {
    ACTIVE.store(false, Ordering::SeqCst);
    STOP.store(true, Ordering::SeqCst);
    let tid = THREAD_ID.load(Ordering::SeqCst);
    if tid != 0 {
        unsafe {
            let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
    let t = THREAD.lock().unwrap().take();
    if let Some(t) = t {
        let _ = t.join();
        log("osd watchdog stopped");
    }
    restore_all_clipped();
}
