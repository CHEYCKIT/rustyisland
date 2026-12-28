//! Caps Lock / Num Lock / Scroll Lock toggle-state watcher (#34), plus best-effort event-driven
//! Raw Input HID Fn Lock detection (standard USB HID `0x01:0x80` usages `0x98`/`0x99` and ASUS `0xFF31:0x76` `0x4E`).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDP_CAPS, HIDP_STATUS_SUCCESS, HidP_GetCaps, HidP_GetUsageValue, HidP_GetUsages, HidP_Input, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::{
    GetRawInputData, GetRawInputDeviceInfoW, HRAWINPUT, RAWHID, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT,
    RIDEV_INPUTSINK, RIDI_PREPARSEDDATA, RIM_TYPEHID, RegisterRawInputDevices,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VIRTUAL_KEY, VK_CAPITAL, VK_NUMLOCK, VK_SCROLL};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG, RegisterClassW,
    TranslateMessage, WM_INPUT, WNDCLASSW,
};
use windows::core::w;

use super::{Event, Tx};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LockKeys {
    pub caps: bool,
    pub num: bool,
    pub scroll: bool,
}

fn toggled(vk: VIRTUAL_KEY) -> bool {
    (unsafe { GetKeyState(i32::from(vk.0)) } & 1) != 0
}

fn read() -> LockKeys {
    LockKeys { caps: toggled(VK_CAPITAL), num: toggled(VK_NUMLOCK), scroll: toggled(VK_SCROLL) }
}

/// The lock keys' current state, for the view's own startup snapshot (mirrors `sysinfo::read_now`).
pub fn read_now() -> LockKeys {
    read()
}

pub fn spawn(tx: Tx) {
    let tx_fn = tx.clone();
    let _ = std::thread::Builder::new().name("ri-lockkeys".into()).spawn(move || {
        let mut last = read();
        loop {
            let now = read();
            if now != last {
                last = now;
                if !tx.send(Event::LockKeys(now)) {
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(160));
        }
    });
    let _ = std::thread::Builder::new().name("ri-fnlock".into()).spawn(move || run_fn_lock_hid(tx_fn));
}

struct FnHidState {
    tx: Tx,
    last_indicator: Option<bool>,
    last_pulse: Instant,
}

static FN_STATE: Mutex<Option<FnHidState>> = Mutex::new(None);

unsafe extern "system" fn fn_wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_INPUT {
        unsafe { handle_raw_hid(HRAWINPUT(lp.0 as *mut _)) };
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

unsafe fn handle_raw_hid(handle: HRAWINPUT) {
    let hdr_sz = size_of::<RAWINPUTHEADER>() as u32;
    let mut size: u32 = 0;
    if unsafe { GetRawInputData(handle, RID_INPUT, None, &mut size, hdr_sz) } != 0 || size < hdr_sz {
        return;
    }
    let mut buf = vec![0u8; size as usize];
    if unsafe { GetRawInputData(handle, RID_INPUT, Some(buf.as_mut_ptr() as *mut _), &mut size, hdr_sz) } == u32::MAX {
        return;
    }
    let header = unsafe { &*(buf.as_ptr() as *const RAWINPUTHEADER) };
    if header.dwType != RIM_TYPEHID.0 {
        return;
    }
    let hid_offset = std::mem::offset_of!(RAWINPUT, data);
    let raw_offset = hid_offset + std::mem::offset_of!(RAWHID, bRawData);
    if buf.len() < raw_offset {
        return;
    }
    let raw_hid = unsafe { &*(buf.as_ptr().add(hid_offset) as *const RAWHID) };
    let rep_size = raw_hid.dwSizeHid as usize;
    let rep_count = raw_hid.dwCount as usize;
    if rep_size == 0 || rep_count == 0 || raw_offset + rep_size > buf.len() {
        return;
    }

    let mut pp_size: u32 = 0;
    if unsafe { GetRawInputDeviceInfoW(Some(header.hDevice), RIDI_PREPARSEDDATA, None, &mut pp_size) } != 0
        || pp_size == 0
    {
        return;
    }
    let mut pp_buf = vec![0u8; pp_size as usize];
    if unsafe {
        GetRawInputDeviceInfoW(
            Some(header.hDevice),
            RIDI_PREPARSEDDATA,
            Some(pp_buf.as_mut_ptr() as *mut _),
            &mut pp_size,
        )
    } == u32::MAX
    {
        return;
    }
    let preparsed = PHIDP_PREPARSED_DATA(pp_buf.as_mut_ptr() as isize);
    let mut caps = HIDP_CAPS::default();
    if unsafe { HidP_GetCaps(preparsed, &mut caps) } != HIDP_STATUS_SUCCESS {
        return;
    }

    let mut guard = FN_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = guard.as_mut() else { return };

    for idx in 0..rep_count {
        let start = raw_offset + idx * rep_size;
        let Some(report) = buf.get_mut(start..start + rep_size) else { break };

        // Standard USB HID Generic Desktop (0x01) / System Control (0x80):
        // Usage 0x99 = System Function Shift Lock Indicator (exact boolean), Usage 0x98 = toggle.
        if caps.UsagePage == 0x01 && caps.Usage == 0x80 {
            let mut val: u32 = 0;
            if unsafe { HidP_GetUsageValue(HidP_Input, 0x01, Some(0), 0x99, &mut val, preparsed, &*report) }
                == HIDP_STATUS_SUCCESS
            {
                let on = val != 0;
                if st.last_indicator != Some(on) {
                    let had_prev = st.last_indicator.is_some();
                    st.last_indicator = Some(on);
                    if had_prev {
                        let _ = st.tx.send(Event::FnLock(Some(on)));
                    }
                }
                continue;
            }
            let mut usages = [0u16; 16];
            let mut count = usages.len() as u32;
            if unsafe {
                HidP_GetUsages(
                    HidP_Input,
                    0x01,
                    Some(0),
                    usages.as_mut_ptr(),
                    &mut count,
                    preparsed,
                    report,
                )
            } == HIDP_STATUS_SUCCESS
            {
                if usages[..(count as usize).min(usages.len())].contains(&0x98)
                    && st.last_pulse.elapsed() > Duration::from_millis(220)
                {
                    st.last_pulse = Instant::now();
                    let _ = st.tx.send(Event::FnLock(None));
                }
            }
        } else if caps.UsagePage == 0xFF31 && caps.Usage == 0x76 {
            // ASUS vendor HID hotkey collection: 0x4E is ASUS's Fn+Esc Fn-Lock event code.
            let is_fn_lock = (report.len() >= 2 && report[0] == 0x5A && report[1] == 0x4E)
                || (report.len() == 1 && report[0] == 0x4E);
            if is_fn_lock && st.last_pulse.elapsed() > Duration::from_millis(220) {
                st.last_pulse = Instant::now();
                let _ = st.tx.send(Event::FnLock(None));
            }
        }
    }
}

fn run_fn_lock_hid(tx: Tx) {
    *FN_STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(FnHidState {
        tx,
        last_indicator: None,
        last_pulse: Instant::now() - Duration::from_secs(1),
    });
    unsafe {
        let cls = w!("RustyIslandFnHid");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(fn_wnd_proc),
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            Default::default(),
            cls,
            w!(""),
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        ) else {
            return;
        };
        let devices = [
            RAWINPUTDEVICE {
                usUsagePage: 0x01,
                usUsage: 0x80,
                dwFlags: RIDEV_INPUTSINK,
                hwndTarget: hwnd,
            },
            RAWINPUTDEVICE {
                usUsagePage: 0xFF31,
                usUsage: 0x76,
                dwFlags: RIDEV_INPUTSINK,
                hwndTarget: hwnd,
            },
        ];
        if RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32).is_err() {
            let _ = DestroyWindow(hwnd);
            return;
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = DestroyWindow(hwnd);
    }
}
