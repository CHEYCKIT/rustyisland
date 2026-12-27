//! Display brightness watcher via `GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS`
//! (adapted from rustyfiles' `rf-win/src/sysstatus/hyperwatch.rs`).

use std::cell::RefCell;

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{POWERBROADCAST_SETTING, RegisterPowerSettingNotification, UnregisterPowerSettingNotification};
use windows::Win32::System::SystemServices::GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_MESSAGE,
    MSG, PBT_POWERSETTINGCHANGE, PostQuitMessage, RegisterClassW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_DESTROY,
    WM_POWERBROADCAST, WNDCLASSW,
};
use windows::core::w;

use super::{Event, Tx};

struct State {
    tx: Tx,
    last: Option<u32>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn brightness_of(data: &[u8]) -> Option<u32> {
    let b: [u8; 4] = data.get(..4)?.try_into().ok()?;
    let v = u32::from_le_bytes(b);
    (v <= 100).then_some(v)
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_POWERBROADCAST if wp.0 as u32 == PBT_POWERSETTINGCHANGE && lp.0 != 0 => {
            let s = unsafe { &*(lp.0 as *const POWERBROADCAST_SETTING) };
            let data = unsafe { std::slice::from_raw_parts(s.Data.as_ptr(), s.DataLength as usize) };
            if let Some(pct) = brightness_of(data) {
                let mut alive = true;
                STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        // First delivery right after registration is the baseline — never flash OSD at startup.
                        match st.last {
                            None => st.last = Some(pct),
                            Some(prev) if prev != pct => {
                                st.last = Some(pct);
                                super::osd::hide_now();
                                if !st.tx.send(Event::Brightness(pct as f32 / 100.0)) {
                                    alive = false;
                                }
                            }
                            _ => {}
                        }
                    }
                });
                if !alive {
                    unsafe { let _ = DestroyWindow(hwnd); }
                }
            }
            LRESULT(1)
        }
        WM_CLOSE => {
            unsafe { let _ = DestroyWindow(hwnd); }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0); }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

pub fn spawn(tx: Tx) {
    let _ = std::thread::Builder::new().name("ri-brightness".into()).spawn(move || {
        STATE.with(|cell| *cell.borrow_mut() = Some(State { tx, last: None }));
        unsafe {
            let instance = GetModuleHandleW(None).unwrap_or_default();
            let class = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: instance.into(),
                lpszClassName: w!("rustyisland-brightness"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let Ok(hwnd) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("rustyisland-brightness"),
                w!(""),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(instance.into()),
                None,
            ) else {
                STATE.with(|cell| *cell.borrow_mut() = None);
                return;
            };
            let reg = RegisterPowerSettingNotification(
                HANDLE(hwnd.0),
                &GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS,
                DEVICE_NOTIFY_WINDOW_HANDLE,
            );
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                DispatchMessageW(&msg);
            }
            if let Ok(handle) = reg {
                let _ = UnregisterPowerSettingNotification(handle);
            }
        }
        STATE.with(|cell| *cell.borrow_mut() = None);
    });
}
