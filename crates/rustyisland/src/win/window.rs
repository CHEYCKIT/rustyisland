//! The island's window: frameless overlay subclass, no taskbar button, never takes focus (except during search),
//! rounded region clipping, topmost management, and monitor/pointer queries.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WIN32_ERROR, WPARAM, LRESULT, GetLastError, SetLastError};
use windows::Win32::Graphics::Dwm::{
    DWMNCRP_DISABLED, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_EXCLUDED_FROM_PEEK, DWMWA_NCRENDERING_POLICY,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CreateRectRgn, DeleteObject, GetMonitorInfoW, HRGN, IntersectRect, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, MonitorFromWindow, ScreenToClient,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DROPSHADOW, CallWindowProcW, DefWindowProcW, GCL_STYLE, GW_HWNDPREV, GWL_EXSTYLE, GWL_STYLE, GWLP_WNDPROC,
    GetClassLongPtrW, GetClassNameW, GetCursorPos, GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId,
    HWND_TOPMOST, HTTRANSPARENT, IsIconic, IsWindowVisible, MA_NOACTIVATE, MINMAXINFO, SC_MINIMIZE, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
    SetClassLongPtrW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, WM_GETMINMAXINFO, WM_MOUSEACTIVATE,
    WM_NCCALCSIZE, WM_NCDESTROY, WM_NCHITTEST, WM_SYSCOMMAND, WM_WINDOWPOSCHANGING, WNDPROC, WindowFromPoint, WS_CAPTION,
    WS_CLIPSIBLINGS, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_WINDOWEDGE,
    WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};

use island_core::shape::Shape;

static FOCUSABLE: AtomicBool = AtomicBool::new(false);
static PREV_PROCS: Mutex<Vec<(isize, isize)>> = Mutex::new(Vec::new());

/// The island's shape in client px, for hit-testing only (#23): what is actually drawn is the DirectComposition swap
/// chain's own alpha, already anti-aliased by the GPU, and never clipped by a 1-bit GDI region again. A click on a
/// transparent pixel outside this shape must still reach the window below, so `WM_NCHITTEST` answers `HTTRANSPARENT`
/// for it there instead. The point-in-shape math itself lives in `island-core::shape`, where it is tested on Linux.
static SHAPES: Mutex<Vec<(isize, Shape)>> = Mutex::new(Vec::new());

// windows-rs binds SetWindowRgn as returning i32, truncating the previous region's HRGN — the
// handle the caller owns and must delete. Declared correctly here: a leaked HRGN per call
// exhausts the GDI table over days of animating, after which region updates fail and the island
// keeps a stale clip (dead click spots) until restart.
#[link(name = "user32")]
unsafe extern "system" {
    #[link_name = "SetWindowRgn"]
    fn SetWindowRgnReal(hwnd: HWND, hrgn: HRGN, bredraw: i32) -> HRGN;
}

fn prev_proc(hwnd: isize) -> Option<isize> {
    PREV_PROCS.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(h, _)| *h == hwnd).map(|(_, p)| *p)
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // Frameless: the client area is the entire window (removes the invisible 8px resize frame rf-gpui leaves on PopUp).
        WM_NCCALCSIZE => return LRESULT(0),
        // Allow compact shapes below SM_CXMINTRACK / SM_CYMINTRACK.
        WM_GETMINMAXINFO if lp.0 != 0 => {
            unsafe {
                let info = &mut *(lp.0 as *mut MINMAXINFO);
                info.ptMinTrackSize.x = 1;
                info.ptMinTrackSize.y = 1;
            }
            return LRESULT(0);
        }
        // Prevent DefWindowProcW from clamping window size/position.
        WM_WINDOWPOSCHANGING => return LRESULT(0),
        // Prevent the overlay from being minimized into a stub.
        WM_SYSCOMMAND if (wp.0 & 0xFFF0) == SC_MINIMIZE as usize => return LRESULT(0),
        // A click outside the island's own rounded shape (its transparent corners and, between notch ears, the
        // gap above it) falls through to whatever is beneath it (#23): nothing but DirectComposition's own alpha
        // clips what is drawn any more, so this is now the only thing standing in for the old region's edge.
        WM_NCHITTEST => {
            let mut pt = POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 };
            let inside = unsafe {
                let _ = ScreenToClient(hwnd, &mut pt);
                SHAPES.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(h, _)| *h == hwnd.0 as isize).is_some_and(
                    |(_, s)| s.contains(pt.x, pt.y),
                )
            };
            if !inside {
                return LRESULT(HTTRANSPARENT as isize);
            }
        }
        // Keep clicks from stealing focus from the foreground app (except while typing in clipboard search).
        WM_MOUSEACTIVATE if !FOCUSABLE.load(Ordering::Relaxed) => {
            return LRESULT(MA_NOACTIVATE as isize);
        }
        _ => {}
    }
    let key = hwnd.0 as isize;
    let Some(prev) = prev_proc(key) else {
        return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    };
    if msg == WM_NCDESTROY {
        PREV_PROCS.lock().unwrap_or_else(|e| e.into_inner()).retain(|(h, _)| *h != key);
        SHAPES.lock().unwrap_or_else(|e| e.into_inner()).retain(|(h, _)| *h != key);
    }
    unsafe { CallWindowProcW(std::mem::transmute::<isize, WNDPROC>(prev), hwnd, msg, wp, lp) }
}

pub fn hwnd(window: &Window) -> Option<HWND> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// Turns the GPUI window into a frameless, topmost, non-activating tool overlay with no DWM border/rounding/shadow.
pub fn make_overlay(hwnd: HWND) {
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let frame_bits = WS_CAPTION.0 | WS_THICKFRAME.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0;
        let new_style = (style & !frame_bits) | WS_POPUP.0 | WS_CLIPSIBLINGS.0;
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let new_ex = (ex | WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0 | WS_EX_NOACTIVATE.0) & !(WS_EX_APPWINDOW.0 | WS_EX_WINDOWEDGE.0);
        if new_style != style || new_ex != ex {
            // Windows only updates taskbar/Alt+Tab membership when hidden and shown again.
            let was_visible = IsWindowVisible(hwnd).as_bool();
            if was_visible {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            if new_style != style {
                SetWindowLongPtrW(hwnd, GWL_STYLE, new_style as isize);
            }
            if new_ex != ex {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex as isize);
            }
            let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            if was_visible {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        }
        let class_style = GetClassLongPtrW(hwnd, GCL_STYLE);
        let drop_bit = CS_DROPSHADOW.0 as usize;
        if class_style & drop_bit != 0 {
            SetClassLongPtrW(hwnd, GCL_STYLE, (class_style & !drop_bit) as isize);
        }
        disable_dwm_frame(hwnd);

        let key = hwnd.0 as isize;
        if prev_proc(key).is_none() {
            let old = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, overlay_proc as *const () as usize as isize);
            if old != 0 {
                PREV_PROCS.lock().unwrap_or_else(|e| e.into_inner()).push((key, old));
            }
        }
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER | SWP_NOACTIVATE,
        );
    }
}

/// DWM draws no border, rounding, shadow, or Aero Peek outline around the oversized overlay window.
pub fn disable_dwm_frame(hwnd: HWND) {
    unsafe {
        let set = |attr, val: u32| {
            let _ = DwmSetWindowAttribute(hwnd, attr, &val as *const u32 as *const _, size_of::<u32>() as u32);
        };
        set(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND.0 as u32);
        set(DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE);
        set(DWMWA_NCRENDERING_POLICY, DWMNCRP_DISABLED.0 as u32);
        set(DWMWA_EXCLUDED_FROM_PEEK, 1);
    }
}

/// Where the client area's top-left corner sits inside the window rectangle, device px ((0, 0) once frameless).
pub fn client_origin_in_window(hwnd: HWND) -> (i32, i32) {
    let mut wr = RECT::default();
    let mut pt = POINT::default();
    unsafe {
        if GetWindowRect(hwnd, &mut wr).is_err() || !ClientToScreen(hwnd, &mut pt).as_bool() {
            return (0, 0);
        }
    }
    (pt.x - wr.left, pt.y - wr.top)
}

/// The pointer in physical screen pixels.
pub fn cursor() -> Option<(i32, i32)> {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p).ok()? };
    Some((p.x, p.y))
}

/// What Windows would hand a click at a physical screen point to, when it is not `own`: the window,
/// its class name and whether it is topmost. Used to name the culprit behind a "dead zone" over
/// the island — something else sitting on top eats the clicks.
pub fn cover_at(x: i32, y: i32, own: HWND) -> Option<(HWND, String, bool)> {
    unsafe {
        let hit = WindowFromPoint(POINT { x, y });
        if hit.0 as usize == 0 || hit == own {
            return None;
        }
        let mut buf = [0u16; 128];
        let n = GetClassNameW(hit, &mut buf);
        let name = if n > 0 {
            String::from_utf16_lossy(&buf[..n as usize])
        } else {
            "?".to_string()
        };
        let topmost = GetWindowLongPtrW(hit, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0;
        Some((hit, name, topmost))
    }
}

/// Sets the island's exact rounded shape (physical px, client coordinates) for hit-testing (#23): what is drawn is
/// never clipped to it — DirectComposition's own, already anti-aliased alpha decides that on its own. Clears any
/// GDI region `clear_region` may have left, so the drawn pixels are shown exactly as rendered, right up to the
/// transparent edge. When `ear > 0 && top == 0`, the shape flares into outward concave top-left & top-right notch
/// ears.
pub fn set_shape(hwnd: HWND, x0: i32, y0: i32, x1: i32, y1: i32, top: i32, bottom: i32, ear: i32) {
    let (dx, dy) = client_origin_in_window(hwnd);
    let shape = Shape { x0: x0 + dx, y0: y0 + dy, x1: x1 + dx, y1: y1 + dy, top, bottom, ear };
    let mut shapes = SHAPES.lock().unwrap_or_else(|e| e.into_inner());
    match shapes.iter_mut().find(|(h, _)| *h == hwnd.0 as isize) {
        Some((_, s)) => *s = shape,
        None => shapes.push((hwnd.0 as isize, shape)),
    }
    drop(shapes);
    clear_gdi_region(hwnd);
}

/// `SetWindowRgn(hwnd, None, ...)`: nothing left clipping the window but what it draws itself.
/// Uses `bRedraw = false` so this never forces a synchronous repaint while animating or typing.
fn clear_gdi_region(hwnd: HWND) {
    unsafe {
        let _ = SetLastError(WIN32_ERROR(0));
        let prev = SetWindowRgnReal(hwnd, HRGN::default(), 0);
        if prev.0.is_null() {
            if GetLastError().0 != 0 {
                crate::win::log::log("SetWindowRgn (clear) failed");
            }
        } else {
            let _ = DeleteObject(prev.into());
        }
    }
}

/// Nothing of the window is shown (hidden in full screen or maximized).
pub fn clear_region(hwnd: HWND) {
    unsafe {
        let empty = CreateRectRgn(0, 0, 0, 0);
        let _ = SetLastError(WIN32_ERROR(0));
        let prev = SetWindowRgnReal(hwnd, empty, 0);
        if prev.0.is_null() {
            if GetLastError().0 != 0 {
                let _ = DeleteObject(empty.into());
            }
        } else {
            let _ = DeleteObject(prev.into());
        }
    }
}

/// Moves and sizes the window, in physical px.
pub fn place(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
    unsafe {
        let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
    }
}

/// True for Windows shell surfaces (Start menu, tray, OSDs, popup menus, tooltips) that should stay above overlays.
pub fn is_shell_window(hwnd: HWND) -> bool {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    if n <= 0 {
        return true;
    }
    let cls = String::from_utf16_lossy(&buf[..n as usize]);
    matches!(
        cls.as_str(),
        "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Windows.UI.Core.CoreWindow"
            | "DV2ControlHost"
            | "MultitaskingViewFrame"
            | "ForegroundStaging"
            | "NotifyIconOverflowWindow"
            | "TopLevelWindowForOverflowXamlIsland"
            | "Progman"
            | "WorkerW"
            | "#32768"
            | "tooltips_class32"
            | "Xaml_WindowedPopupClass"
            | "SysShadow"
            | "DropDown"
    )
}

/// Raises the window to topmost unconditionally (used on reveal, open, and monitor changes).
pub fn force_topmost(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
        // SetWindowPos fixes the z-order band; if the WS_EX_TOPMOST style bit itself was cleared the
        // next window can still settle above us, so keep the bit set too.
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOPMOST.0 == 0 {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex | WS_EX_TOPMOST.0) as isize);
        }
    }
}

/// Re-asserts topmost only when demoted or covered by a foreign non-shell topmost window.
/// Checks the visible pill/island area (`shape_screen_rect`: `[x0, y0, x1, y1]` in physical screen px) if provided.
pub fn ensure_topmost(hwnd: HWND, shape_screen_rect: Option<[i32; 4]>) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOPMOST.0 == 0 {
            force_topmost(hwnd);
            return;
        }
        let target = match shape_screen_rect {
            Some([l, t, r, b]) if r > l && b > t => RECT { left: l, top: t, right: r, bottom: b },
            _ => {
                let mut wr = RECT::default();
                if GetWindowRect(hwnd, &mut wr).is_err() {
                    return;
                }
                wr
            }
        };
        let self_pid = GetCurrentProcessId();
        let mut above = GetWindow(hwnd, GW_HWNDPREV).ok();
        let mut covered = false;
        while let Some(w) = above {
            if w.0.is_null() {
                break;
            }
            if w != hwnd {
                if (GetWindowLongPtrW(w, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) == 0 {
                    break;
                }
                if IsWindowVisible(w).as_bool() && !IsIconic(w).as_bool() && !is_shell_window(w) {
                    let mut apid = 0u32;
                    GetWindowThreadProcessId(w, Some(&mut apid));
                    if apid != self_pid {
                        let mut wr = RECT::default();
                        let mut inter = RECT::default();
                        if GetWindowRect(w, &mut wr).is_ok() && IntersectRect(&mut inter, &target, &wr).as_bool() {
                            if (inter.right - inter.left) * (inter.bottom - inter.top) >= 256 {
                                covered = true;
                                break;
                            }
                        }
                    }
                }
            }
            above = GetWindow(w, GW_HWNDPREV).ok();
        }
        if covered {
            force_topmost(hwnd);
        }
    }
}

/// The island takes keyboard focus while a text field is in use (the clipboard search), and gives it back after.
pub fn set_focusable(hwnd: HWND, focusable: bool) {
    FOCUSABLE.store(focusable, Ordering::Relaxed);
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let bit = WS_EX_NOACTIVATE.0 as isize;
        let new = if focusable { ex & !bit } else { ex | bit };
        if new != ex {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new);
        }
        if focusable {
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

/// The monitor containing a window (physical px): its rectangle and its scale (1.0 = 96 dpi).
pub fn monitor_for_window(hwnd: HWND) -> Option<((i32, i32, i32, i32), f32)> {
    unsafe {
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return None;
        }
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let r = mi.rcMonitor;
        Some(((r.left, r.top, r.right, r.bottom), dx as f32 / 96.0))
    }
}

/// The monitor under a point (physical px): its rectangle and its scale (1.0 = 96 dpi).
pub fn monitor_at(x: i32, y: i32) -> Option<((i32, i32, i32, i32), f32)> {
    unsafe {
        let mon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return None;
        }
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let r = mi.rcMonitor;
        Some(((r.left, r.top, r.right, r.bottom), dx as f32 / 96.0))
    }
}

/// Where the window is, physical px: (x, y, w, h).
pub fn placement(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut r).ok()? };
    Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
}

use windows::Win32::UI::WindowsAndMessaging::ShowWindow;

/// A native popup menu at the pointer (it can leave the island's shape, which clips everything we draw). `items` are
/// `(id, label)`, id 0 is a separator; `done` gets the chosen id, `None` when dismissed. A menu runs its own message
/// loop, so it lives on its own thread with its own hidden owner window: run from the island's event handlers it
/// re-entered GPUI and crashed.
pub fn popup_menu(items: Vec<(u32, String)>, done: impl FnOnce(Option<u32>) + Send + 'static) {
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DestroyMenu, DestroyWindow, GetCursorPos, MF_SEPARATOR, MF_STRING,
        PostMessageW, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_NULL, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };
    std::thread::spawn(move || unsafe {
        let Ok(owner) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            windows::core::w!("STATIC"),
            windows::core::w!(""),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        ) else {
            done(None);
            return;
        };
        let mut chosen = None;
        if let Ok(menu) = CreatePopupMenu() {
            for (id, label) in &items {
                if *id == 0 {
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, windows::core::PCWSTR::null());
                    continue;
                }
                let wide: Vec<u16> = label.encode_utf16().chain(std::iter::once(0)).collect();
                let _ = AppendMenuW(menu, MF_STRING, *id as usize, windows::core::PCWSTR(wide.as_ptr()));
            }
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            // A menu closes on an outside click or Esc only if its owner is the foreground window.
            let _ = SetForegroundWindow(owner);
            let cmd = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, pt.x, pt.y, owner, None);
            let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            chosen = (cmd.0 != 0).then_some(cmd.0 as u32);
        }
        let _ = DestroyWindow(owner);
        done(chosen);
    });
}
