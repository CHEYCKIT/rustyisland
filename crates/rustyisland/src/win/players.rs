//! Desktop video/media players that do not register with Windows GSMTC (VLC, MPC-HC, MPC-BE, PotPlayer, mpv, ...).
//! Detects them via top-level window titles plus Core Audio session activity, and sends async `WM_APPCOMMAND` controls.

use std::collections::HashMap;

use island_core::media::{self, DesktopPlayer};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
    MMDeviceEnumerator, eMultimedia, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, SendNotifyMessageW, WM_APPCOMMAND, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, Interface, PWSTR};

// Standard Win32 `WM_APPCOMMAND` values from `winuser.h` (not exported by `windows` 0.62).
const APPCOMMAND_MEDIA_NEXTTRACK: isize = 11;
const APPCOMMAND_MEDIA_PREVIOUSTRACK: isize = 12;
const APPCOMMAND_MEDIA_PLAY_PAUSE: isize = 14;
const APPCOMMAND_MEDIA_PAUSE: isize = 47;

#[derive(Clone, Debug)]
pub struct Detected {
    pub app: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub hwnd: HWND,
}

#[derive(Clone, Copy, Debug)]
pub enum Transport {
    Toggle,
    Pause,
    Next,
    Previous,
}

fn collect_sessions_from_device(device: &windows::Win32::Media::Audio::IMMDevice, out: &mut HashMap<u32, bool>) {
    let Ok(mgr) = (unsafe { device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) }) else {
        return;
    };
    let Ok(en) = (unsafe { mgr.GetSessionEnumerator() }) else {
        return;
    };
    let Ok(count) = (unsafe { en.GetCount() }) else {
        return;
    };
    for i in 0..count {
        let Ok(ctl) = (unsafe { en.GetSession(i) }) else {
            continue;
        };
        let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else {
            continue;
        };
        let Ok(pid) = (unsafe { ctl2.GetProcessId() }) else {
            continue;
        };
        if pid == 0 {
            continue;
        }
        let active = unsafe { ctl2.GetState() }.is_ok_and(|st| st == AudioSessionStateActive);
        let entry = out.entry(pid).or_insert(false);
        *entry |= active;
    }
}

/// Maps running process IDs that have Core Audio render sessions to whether any of their sessions is currently active.
fn active_audio_pids() -> HashMap<u32, bool> {
    let mut out = HashMap::new();
    let Ok(en) = (unsafe { CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) }) else {
        return out;
    };
    let mut any_device = false;
    if let Ok(col) = unsafe { en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) } {
        if let Ok(count) = unsafe { col.GetCount() } {
            for i in 0..count {
                if let Ok(dev) = unsafe { col.Item(i) } {
                    any_device = true;
                    collect_sessions_from_device(&dev, &mut out);
                }
            }
        }
    }
    if !any_device {
        if let Ok(dev) = unsafe { en.GetDefaultAudioEndpoint(eRender, eMultimedia) } {
            collect_sessions_from_device(&dev, &mut out);
        }
    }
    out
}

fn process_exe_basename(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        let base = path.rsplit(['\\', '/']).next().unwrap_or(&path).to_lowercase();
        if base.is_empty() { None } else { Some(base) }
    }
}

fn window_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = GetWindowTextW(hwnd, &mut buf);
        if got <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..got as usize])
    }
}

struct Candidate {
    player: &'static DesktopPlayer,
    parsed_title: Option<String>,
    playing: bool,
    visible_or_iconic: bool,
    hwnd: HWND,
}

struct ScanCtx<'a> {
    gsmtc_apps: &'a [String],
    audio_pids: &'a HashMap<u32, bool>,
    exe_cache: HashMap<u32, Option<String>>,
    best: HashMap<&'static str, Candidate>,
}

fn is_better(cand: &Candidate, cur: &Candidate) -> bool {
    (cand.playing, cand.visible_or_iconic, cand.parsed_title.is_some())
        > (cur.playing, cur.visible_or_iconic, cur.parsed_title.is_some())
}

unsafe extern "system" fn enum_players(hwnd: HWND, lp: LPARAM) -> BOOL {
    let ctx = unsafe { &mut *(lp.0 as *mut ScanCtx<'_>) };
    unsafe {
        if GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.0.is_null()) {
            return BOOL(1);
        }
        if (GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return BOOL(1);
        }
        let visible_or_iconic = IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool();
        let audio_active = ctx.audio_pids.get(&pid).copied().unwrap_or(false);
        if !visible_or_iconic && !audio_active {
            return BOOL(1);
        }
        let exe = ctx.exe_cache.entry(pid).or_insert_with(|| process_exe_basename(pid));
        let Some(exe) = exe.as_deref() else {
            return BOOL(1);
        };
        let Some(player) = media::desktop_player(exe) else {
            return BOOL(1);
        };
        if media::matches_gsmtc(player, ctx.gsmtc_apps) {
            return BOOL(1);
        }
        let raw_title = window_text(hwnd);
        let parsed_title = media::parse_desktop_title(player, &raw_title);
        if parsed_title.is_none() && !audio_active {
            return BOOL(1);
        }
        let cand = Candidate { player, parsed_title, playing: audio_active, visible_or_iconic, hwnd };
        match ctx.best.get(player.exe) {
            Some(cur) if !is_better(&cand, cur) => {}
            _ => {
                ctx.best.insert(player.exe, cand);
            }
        }
    }
    BOOL(1)
}

/// Scans top-level windows for known desktop video players not already exposed via Windows GSMTC.
pub fn scan(gsmtc_apps: &[String]) -> Vec<Detected> {
    let audio_pids = active_audio_pids();
    let mut ctx = ScanCtx {
        gsmtc_apps,
        audio_pids: &audio_pids,
        exe_cache: HashMap::new(),
        best: HashMap::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_players), LPARAM(&mut ctx as *mut _ as isize));
    }
    let mut out: Vec<Detected> = ctx
        .best
        .into_values()
        .map(|c| {
            let has_title = c.parsed_title.is_some();
            let title = c.parsed_title.unwrap_or_else(|| c.player.display_name.to_string());
            let artist = if has_title { c.player.display_name.to_string() } else { String::new() };
            Detected { app: c.player.exe.to_string(), title, artist, playing: c.playing, hwnd: c.hwnd }
        })
        .collect();
    out.sort_by(|a, b| a.app.cmp(&b.app));
    out
}

/// Sends a media transport command via `SendNotifyMessageW` (`WM_APPCOMMAND`): non-blocking across processes, and routed through `WndProc` rather than the posted queue (avoids VLC Qt #30070 crash on posted `WM_APPCOMMAND`).
pub fn send_command(hwnd: HWND, cmd: Transport) {
    let app_cmd = match cmd {
        Transport::Toggle => APPCOMMAND_MEDIA_PLAY_PAUSE,
        Transport::Pause => APPCOMMAND_MEDIA_PAUSE,
        Transport::Next => APPCOMMAND_MEDIA_NEXTTRACK,
        Transport::Previous => APPCOMMAND_MEDIA_PREVIOUSTRACK,
    };
    let lparam = LPARAM(app_cmd << 16);
    unsafe {
        let _ = SendNotifyMessageW(hwnd, WM_APPCOMMAND, WPARAM(hwnd.0 as usize), lparam);
    }
}
