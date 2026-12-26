//! Reads the foreground window from Windows and tells `island_core::cover` what it covers.

use island_core::cover::{Cover, Foreground, Rect, classify};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::{
    QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetClassNameW, WS_POPUP, WS_THICKFRAME, GetForegroundWindow, GetWindowLongPtrW, WS_CAPTION, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible, IsZoomed,
};

/// Windows that are the shell itself: the desktop, the taskbar. Full screen over them means nothing.
const SHELL_CLASSES: &[&str] = &["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"];

fn rect(r: RECT) -> Rect {
    Rect::new(r.left, r.top, r.right, r.bottom)
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn is_cloaked(hwnd: HWND) -> bool {
    // Windows 10/11 keep windows of other virtual desktops (and suspended UWP apps) "visible" but cloaked
    let mut cloaked = 0u32;
    let res = unsafe {
        DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, size_of::<u32>() as u32)
    };
    res.is_ok() && cloaked != 0
}

/// What the foreground window covers right now. `None` when there is nothing to judge.
///
/// `island_monitor` is the island's monitor rectangle; a window on another monitor does not hide the island.
pub fn current(island_monitor: Option<Rect>) -> Cover {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return Cover::None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let ignored = pid == GetCurrentProcessId()
            || !IsWindowVisible(hwnd).as_bool()
            || is_cloaked(hwnd)
            || SHELL_CLASSES.contains(&class_name(hwnd).as_str());

        let mut wr = RECT::default();
        if GetWindowRect(hwnd, &mut wr).is_err() {
            return Cover::None;
        }
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return Cover::None;
        }
        let monitor = rect(mi.rcMonitor);
        if island_monitor.is_some_and(|m| m != monitor) {
            return Cover::None;
        }

        // The shell's answer is about the whole session, not a monitor: use it only for the island's own monitor, which is
        // where the foreground window is by now.
        let shell_says_full_screen = SHQueryUserNotificationState()
            .map(|s| s == QUNS_BUSY || s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_PRESENTATION_MODE)
            .unwrap_or(false);

        classify(&Foreground {
            window: rect(wr),
            monitor,
            zoomed: IsZoomed(hwnd).as_bool(),
            ignored,
            shell_says_full_screen,
            has_caption: (GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_CAPTION.0) == WS_CAPTION.0,
            borderless_popup: {
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
                style & WS_POPUP.0 != 0 && style & WS_THICKFRAME.0 == 0
            },
        })
    }
}

/// Polls foreground coverage off the UI thread every 350 ms and reports only transitions.
/// Goes to the one view's own channel: each monitor's island hides for its own foreground window.
pub fn spawn(tx: std::sync::mpsc::Sender<super::Event>, mon: std::sync::Arc<std::sync::Mutex<Rect>>) {
    std::thread::spawn(move || {
        let mut last: Option<Cover> = None;
        loop {
            let m = *mon.lock().unwrap_or_else(|e| e.into_inner());
            let c = current(Some(m));
            if last != Some(c) {
                last = Some(c);
                if tx.send(super::Event::Cover(c)).is_err() {
                    return;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(350));
        }
    });
}
