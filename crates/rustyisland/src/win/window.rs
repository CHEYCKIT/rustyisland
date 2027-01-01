//! The island's window: frameless overlay subclass, no taskbar button, never takes focus (except during search),
//! rounded region clipping, topmost management, and monitor/pointer queries.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WIN32_ERROR, WPARAM, LRESULT, GetLastError, SetLastError};
use windows::Win32::Graphics::Dwm::{
    DWMNCRP_DISABLED, DWMWA_BORDER_COLOR, DWMWA_CLOAKED, DWMWA_COLOR_NONE, DWMWA_EXCLUDED_FROM_PEEK, DWMWA_NCRENDERING_POLICY,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CreateRectRgn, DeleteObject, GetMonitorInfoW, GetWindowRgnBox, HRGN, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, MonitorFromWindow, SIMPLEREGION, ScreenToClient,
};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DROPSHADOW, CallWindowProcW, DefWindowProcW, GCL_STYLE, GW_HWNDPREV, GWL_EXSTYLE, GWL_STYLE, GWLP_WNDPROC,
    GetClassLongPtrW, GetClassNameW, GetCursorPos, GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowRect,
    HWND_TOPMOST, IsWindow, IsWindowVisible, MA_NOACTIVATE, MINMAXINFO, HTTRANSPARENT, SC_MINIMIZE, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
    SetClassLongPtrW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, WM_GETMINMAXINFO, WM_MOUSEACTIVATE,
    WM_NCCALCSIZE, WM_NCDESTROY, WM_NCHITTEST, WM_SYSCOMMAND, WM_WINDOWPOSCHANGING, WNDPROC, WindowFromPoint,
    WS_CAPTION, WS_CLIPSIBLINGS, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_WINDOWEDGE,
    WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};

use island_core::shape::Shape;

static FOCUSABLE: AtomicBool = AtomicBool::new(false);
static PREV_FG: AtomicIsize = AtomicIsize::new(0);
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
        // Run outbound shelf OLE drag on the UI thread outside GPUI's event borrows.
        m if m == super::shelf::WM_START_SHELF_DRAG => {
            super::shelf::run_pending_drag(hwnd);
            return LRESULT(0);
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

/// Margin (device px) around the shape's own bounding rect for the coarse region `set_shape` still sets (#35): wide
/// enough to clear DirectComposition's own, sub-pixel AA feather with room to spare, so this region, unlike the old
/// pixel-exact one `set_region` used to set, never has to line up with the drawn edge at all.
const REGION_MARGIN_PX: i32 = 6;

/// Sets the island's exact rounded shape (physical px, client coordinates) for hit-testing (#23): what is drawn is
/// never clipped to it — DirectComposition's own, already anti-aliased alpha decides that on its own, and a click
/// outside the shape falls through to whatever is beneath it (`WM_NCHITTEST`, below), unaffected by anything here.
///
/// Also sets a much coarser GDI region: a plain rectangle, `REGION_MARGIN_PX` wider than the shape's own bounding box
/// on every side (`Shape::bounding_rect`), so it is always safely outside the anti-aliased edge and never visibly
/// clips the drawn pixels. Its only job is to keep `GetWindowRgn`/`WindowFromPoint`-based tools — a screenshot
/// utility's "capture this window" detection, `cover_at`'s own dead-zone check — from seeing the window as the whole
/// oversized rectangle it actually is, reserved for the island's fully open size and shadow (#35). The real,
/// pixel-perfect shape stays in `SHAPES` for `WM_NCHITTEST` alone; this region is never relied on for either look or
/// exact click routing. When `ear > 0 && top == 0`, the shape (and so this region) flares wider for the outward
/// concave top-left & top-right notch ears.
pub fn set_shape(hwnd: HWND, x0: i32, y0: i32, x1: i32, y1: i32, top: i32, bottom: i32, ear: i32) {
    let (dx, dy) = client_origin_in_window(hwnd);
    let shape = Shape { x0: x0 + dx, y0: y0 + dy, x1: x1 + dx, y1: y1 + dy, top, bottom, ear };
    let mut shapes = SHAPES.lock().unwrap_or_else(|e| e.into_inner());
    match shapes.iter_mut().find(|(h, _)| *h == hwnd.0 as isize) {
        Some((_, s)) => *s = shape,
        None => shapes.push((hwnd.0 as isize, shape)),
    }
    drop(shapes);
    let mut cr = RECT::default();
    let (max_w, max_h) = unsafe {
        if GetClientRect(hwnd, &mut cr).is_ok() { (cr.right, cr.bottom) } else { (i32::MAX, i32::MAX) }
    };
    let (l, t, r, b) = shape.bounding_rect(REGION_MARGIN_PX, max_w, max_h);
    set_gdi_region(hwnd, l, t, r, b);
}

/// `SetWindowRgn`, handle-leak-safe, with `bRedraw = false` so this never forces a synchronous repaint while
/// animating or typing.
fn set_gdi_region(hwnd: HWND, left: i32, top: i32, right: i32, bottom: i32) {
    unsafe {
        // Avoid redundant SetWindowRgn calls: Windows unhides the cursor ("Hide pointer while typing")
        // whenever a visible window's region is replaced.
        let mut cur = RECT::default();
        if GetWindowRgnBox(hwnd, &mut cur) == SIMPLEREGION
            && cur.left == left
            && cur.top == top
            && cur.right == right
            && cur.bottom == bottom
        {
            return;
        }
        let rgn = CreateRectRgn(left, top, right, bottom);
        let _ = SetLastError(WIN32_ERROR(0));
        let prev = SetWindowRgnReal(hwnd, rgn, 0);
        if prev.0.is_null() {
            if GetLastError().0 != 0 {
                crate::win::log::log("SetWindowRgn failed");
                let _ = DeleteObject(rgn.into());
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

/// Whether the island wants its window out of the window list altogether (#35).
static CONCEALED: AtomicBool = AtomicBool::new(false);

/// Hides (`true`) or shows (`false`) the whole window, not just its pixels (#35). An emptied region (`clear_region`) still
/// leaves a visible, oversized window that screenshot tools find with a plain window list and offer to capture. The wish
/// is stored here at once and applied by `apply_concealed`, so a hide queued behind a show can never win.
pub fn set_concealed(hwnd: HWND, on: bool) {
    wish_concealed(on);
    apply_concealed(hwnd);
}

/// Records the wish only (the render pass must not call `ShowWindow` itself): `apply_concealed` acts on it off the pass.
pub fn wish_concealed(on: bool) {
    CONCEALED.store(on, Ordering::Relaxed);
}

/// Brings the window in line with the last `set_concealed`.
pub fn apply_concealed(hwnd: HWND) {
    let want_hidden = CONCEALED.load(Ordering::Relaxed);
    unsafe {
        let visible = IsWindowVisible(hwnd).as_bool();
        if want_hidden && visible {
            let _ = ShowWindow(hwnd, SW_HIDE);
        } else if !want_hidden && !visible {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }
}

pub fn is_concealed() -> bool {
    CONCEALED.load(Ordering::Relaxed)
}

/// Moves and sizes the window, in physical px.
pub fn place(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
    unsafe {
        let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
    }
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

/// Re-asserts topmost ONLY when `WS_EX_TOPMOST` was cleared or a visible, non-cloaked window
/// actually sits above the island's active rect in Z-order. Avoids periodic `SetWindowPos` calls
/// that otherwise reset Windows' "Hide pointer while typing" (`SPI_GETMOUSEVANISH`) and flash the cursor.
pub fn ensure_topmost(hwnd: HWND) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOPMOST.0 == 0 {
            force_topmost(hwnd);
            return;
        }
        let mut wr = RECT::default();
        if GetWindowRect(hwnd, &mut wr).is_err() {
            return;
        }
        let active = {
            let shapes = SHAPES.lock().unwrap_or_else(|e| e.into_inner());
            shapes.iter().find(|(h, _)| *h == hwnd.0 as isize).map(|(_, s)| {
                let (l, t, r, b) = s.bounding_rect(0, wr.right - wr.left, wr.bottom - wr.top);
                RECT { left: wr.left + l, top: wr.top + t, right: wr.left + r, bottom: wr.top + b }
            })
        }
        .unwrap_or(wr);
        if active.right <= active.left || active.bottom <= active.top {
            return;
        }
        let mut cur = hwnd;
        let mut covered = false;
        while let Ok(prev) = GetWindow(cur, GW_HWNDPREV) {
            if prev.0.is_null() {
                break;
            }
            cur = prev;
            if !IsWindowVisible(prev).as_bool() {
                continue;
            }
            let mut cloaked: u32 = 0;
            let _ = DwmGetWindowAttribute(
                prev,
                DWMWA_CLOAKED,
                &mut cloaked as *mut u32 as *mut _,
                size_of::<u32>() as u32,
            );
            if cloaked != 0 {
                continue;
            }
            let mut pr = RECT::default();
            if GetWindowRect(prev, &mut pr).is_ok()
                && pr.right > pr.left
                && pr.bottom > pr.top
                && pr.left < active.right
                && pr.right > active.left
                && pr.top < active.bottom
                && pr.bottom > active.top
            {
                covered = true;
                break;
            }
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
            let fg = GetForegroundWindow();
            if !fg.0.is_null() && fg != hwnd {
                PREV_FG.store(fg.0 as isize, Ordering::Relaxed);
            }
            let _ = SetForegroundWindow(hwnd);
        } else {
            let prev = HWND(PREV_FG.swap(0, Ordering::Relaxed) as *mut _);
            if GetForegroundWindow() == hwnd && !prev.0.is_null() && IsWindow(Some(prev)).as_bool() {
                let _ = SetForegroundWindow(prev);
            }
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

/// True when Windows Focus Assist / Do Not Disturb is active (Priority only or Alarms only).
fn windows_dnd_active() -> bool {
    #[repr(C)]
    struct WnfStateName {
        data: [u32; 2],
    }
    type NtQueryWnfStateDataFn = unsafe extern "system" fn(
        state_name: *const WnfStateName,
        type_id: *const std::ffi::c_void,
        explicit_scope: *const std::ffi::c_void,
        change_stamp: *mut u32,
        buffer: *mut u8,
        buffer_size: *mut u32,
    ) -> i32;

    // WNF_SHEL_QUIETHOURS_ACTIVE_PROFILE_CHANGED: 0 = Off, 1 = Priority only, 2 = Alarms only.
    const QUIET_HOURS: WnfStateName = WnfStateName { data: [0xA3BF_1C75, 0x0D83_063E] };

    unsafe {
        let Ok(ntdll) = windows::Win32::System::LibraryLoader::GetModuleHandleW(windows::core::w!("ntdll.dll")) else {
            return false;
        };
        let Some(proc) = windows::Win32::System::LibraryLoader::GetProcAddress(
            ntdll,
            windows::core::s!("NtQueryWnfStateData"),
        ) else {
            return false;
        };
        let query: NtQueryWnfStateDataFn = std::mem::transmute(proc);
        let mut stamp: u32 = 0;
        let mut profile: u32 = 0;
        let mut size: u32 = std::mem::size_of::<u32>() as u32;
        let status = query(
            &QUIET_HOURS,
            std::ptr::null(),
            std::ptr::null(),
            &mut stamp,
            (&mut profile as *mut u32).cast::<u8>(),
            &mut size,
        );
        status == 0 && size >= 4 && profile != 0
    }
}

/// True when Windows reports an exclusive D3D fullscreen app (e.g. legacy DX9/DX11 games like DiRT 3)
/// where waking a DWM topmost overlay forces a mode switch or drops the game to windowed mode.
pub fn is_exclusive_d3d_fullscreen() -> bool {
    use windows::Win32::UI::Shell::{QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState};
    matches!(
        unsafe { SHQueryUserNotificationState() },
        Ok(QUNS_RUNNING_D3D_FULL_SCREEN)
    )
}

/// True when Windows reports Do Not Disturb, presentation mode, or an exclusive D3D fullscreen app
/// where showing a topmost toast overlay would interrupt gameplay or respect quiet hours (#63).
pub fn suppress_notification_popup() -> bool {
    use windows::Win32::UI::Shell::{
        QUNS_PRESENTATION_MODE, QUNS_QUIET_TIME, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
    };
    if matches!(
        unsafe { SHQueryUserNotificationState() },
        Ok(QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE | QUNS_QUIET_TIME)
    ) {
        return true;
    }
    windows_dnd_active()
}

/// Hints Windows to reclaim cold startup and idle pages from the process working set.
pub fn trim_working_set() {
    use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}
