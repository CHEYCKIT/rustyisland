//! Active microphone watcher and call/deafen controls via Windows Core Audio:
//! - Monitors active `eCapture` audio sessions to detect which app(s) are using the mic.
//! - Watches default capture endpoint mute via `IAudioEndpointVolumeCallback` (instant Mic Mute/Unmute indicator).
//! - Controls Windows default mic mute, per-app render audio mute (matching PID + exe basename for multi-process apps
//!   like Discord/Chrome/Teams), and Deafen (both at once).

#![allow(non_snake_case)]

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, PROPERTYKEY, S_OK};
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    AUDIO_VOLUME_NOTIFICATION_DATA, AudioSessionStateActive, DEVICE_STATE, EDataFlow, ERole, IAudioSessionControl2,
    IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl,
    ISimpleAudioVolume, MMDeviceEnumerator, eCapture, eCommunications, eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::{GUID, Interface, PCWSTR, PWSTR, implement};

use super::image::Raw;
use super::{Event, Tx};

#[derive(Clone, Debug)]
pub struct MicApp {
    pub pid: u32,
    /// Lowercase executable basename (e.g. `"discord.exe"`), empty if unknown.
    pub exe: String,
    pub name: String,
    pub app_muted: bool,
    pub icon: Option<Arc<Raw>>,
}

#[derive(Clone, Debug, Default)]
pub struct MicState {
    pub mic_muted: bool,
    pub apps: Vec<MicApp>,
}

#[derive(Clone, Debug)]
pub enum MicNotice {
    MicMute(bool),
    AppMute { app: String, muted: bool },
    Deafen(bool),
}

enum Msg {
    Devices,
    MicMuteChanged(bool),
    SetMicMute(bool),
    SetAppMute { pid: u32, exe: String, name: String, muted: bool },
    SetDeafen { pid: u32, exe: String, deafen: bool },
}

static CMD_TX: OnceLock<Mutex<Option<Sender<Msg>>>> = OnceLock::new();

fn send_msg(m: Msg) {
    if let Some(lock) = CMD_TX.get() {
        if let Ok(guard) = lock.try_lock() {
            if let Some(tx) = guard.as_ref() {
                let _ = tx.send(m);
            }
        }
    }
}

pub fn set_mic_mute(muted: bool) {
    send_msg(Msg::SetMicMute(muted));
}

pub fn set_app_mute(pid: u32, exe: String, name: String, muted: bool) {
    send_msg(Msg::SetAppMute { pid, exe, name, muted });
}

pub fn set_deafen(pid: u32, exe: String, deafen: bool) {
    send_msg(Msg::SetDeafen { pid, exe, deafen });
}

#[implement(IMMNotificationClient)]
struct CaptureDeviceEvents {
    tx: Sender<Msg>,
}

impl IMMNotificationClient_Impl for CaptureDeviceEvents_Impl {
    fn OnDeviceStateChanged(&self, _id: &PCWSTR, _state: DEVICE_STATE) -> windows::core::Result<()> {
        let _ = self.tx.send(Msg::Devices);
        Ok(())
    }
    fn OnDeviceAdded(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        let _ = self.tx.send(Msg::Devices);
        Ok(())
    }
    fn OnDeviceRemoved(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        let _ = self.tx.send(Msg::Devices);
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, _role: ERole, _id: &PCWSTR) -> windows::core::Result<()> {
        if flow == eCapture {
            let _ = self.tx.send(Msg::Devices);
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _id: &PCWSTR, _key: &PROPERTYKEY) -> windows::core::Result<()> {
        Ok(())
    }
}

#[implement(IAudioEndpointVolumeCallback)]
struct MicMuteEvents {
    tx: Sender<Msg>,
}

impl IAudioEndpointVolumeCallback_Impl for MicMuteEvents_Impl {
    fn OnNotify(&self, notify: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        if !notify.is_null() {
            let muted = unsafe { (*notify).bMuted.as_bool() };
            let _ = self.tx.send(Msg::MicMuteChanged(muted));
        }
        Ok(())
    }
}

struct AttachedCapture {
    ep: IAudioEndpointVolume,
    cb: IAudioEndpointVolumeCallback,
}

impl AttachedCapture {
    fn open(en: &IMMDeviceEnumerator, tx: &Sender<Msg>) -> Option<Self> {
        unsafe {
            let dev = en
                .GetDefaultAudioEndpoint(eCapture, eCommunications)
                .or_else(|_| en.GetDefaultAudioEndpoint(eCapture, eConsole))
                .ok()?;
            let ep = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()?;
            let cb: IAudioEndpointVolumeCallback = MicMuteEvents { tx: tx.clone() }.into();
            let _ = ep.RegisterControlChangeNotify(&cb);
            Some(Self { ep, cb })
        }
    }

    fn muted(&self) -> bool {
        unsafe { self.ep.GetMute().map(|b| b.as_bool()).unwrap_or(false) }
    }
}

impl Drop for AttachedCapture {
    fn drop(&mut self) {
        unsafe {
            let _ = self.ep.UnregisterControlChangeNotify(&self.cb);
        }
    }
}

fn device_id(dev: &IMMDevice) -> Option<String> {
    unsafe {
        let pw = dev.GetId().ok()?;
        let s = pw.to_string().ok();
        CoTaskMemFree(Some(pw.0 as *const _));
        s
    }
}

fn unique_endpoints(en: &IMMDeviceEnumerator, flow: EDataFlow) -> Vec<IMMDevice> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for role in [eCommunications, eMultimedia, eConsole] {
        if let Ok(dev) = unsafe { en.GetDefaultAudioEndpoint(flow, role) } {
            let key = device_id(&dev).unwrap_or_default();
            if key.is_empty() || seen.insert(key) {
                out.push(dev);
            }
        }
    }
    out
}

fn pid_exe_path(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 520];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(proc, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n).is_ok();
        let _ = CloseHandle(proc);
        ok.then(|| String::from_utf16_lossy(&buf[..n as usize]))
    }
}

fn exe_basename(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_lowercase()
}

fn friendly_name(exe: &str, session_name: &str) -> String {
    let clean = session_name.trim();
    if !clean.is_empty() && !clean.starts_with('@') {
        return clean.to_string();
    }
    let stem = exe.strip_suffix(".exe").unwrap_or(exe).trim();
    if stem.is_empty() {
        return "App".to_string();
    }
    let mut chars = stem.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
        None => "App".to_string(),
    }
}

fn is_generic_host(exe: &str) -> bool {
    matches!(exe, "" | "svchost.exe" | "audiodg.exe" | "applicationframehost.exe")
}

fn render_matches(r_pid: u32, r_exe: &str, target_pid: u32, target_exe: &str) -> bool {
    r_pid == target_pid || (!is_generic_host(target_exe) && r_exe == target_exe)
}

fn set_windows_mic_mute(en: &IMMDeviceEnumerator, muted: bool) {
    let zero = GUID::zeroed();
    for dev in unique_endpoints(en, eCapture) {
        unsafe {
            if let Ok(ep) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                let _ = ep.SetMute(muted, &zero);
            }
        }
    }
}

fn set_render_app_mute(en: &IMMDeviceEnumerator, target_pid: u32, target_exe: &str, muted: bool) {
    let zero = GUID::zeroed();
    for dev in unique_endpoints(en, eRender) {
        unsafe {
            let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let Ok(iter) = mgr.GetSessionEnumerator() else { continue };
            let count = iter.GetCount().unwrap_or(0);
            for i in 0..count {
                let Ok(ctrl) = iter.GetSession(i) else { continue };
                let Ok(c2) = ctrl.cast::<IAudioSessionControl2>() else { continue };
                if c2.IsSystemSoundsSession() == S_OK {
                    continue;
                }
                let Ok(r_pid) = c2.GetProcessId() else { continue };
                if r_pid == 0 {
                    continue;
                }
                let r_exe = pid_exe_path(r_pid).map(|p| exe_basename(&p)).unwrap_or_default();
                if render_matches(r_pid, &r_exe, target_pid, target_exe) {
                    if let Ok(vol) = ctrl.cast::<ISimpleAudioVolume>() {
                        let _ = vol.SetMute(muted, &zero);
                    }
                }
            }
        }
    }
}

fn read_render_mute_map(en: &IMMDeviceEnumerator) -> Vec<(u32, String, bool)> {
    let mut out = Vec::new();
    for dev in unique_endpoints(en, eRender) {
        unsafe {
            let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let Ok(iter) = mgr.GetSessionEnumerator() else { continue };
            let count = iter.GetCount().unwrap_or(0);
            for i in 0..count {
                let Ok(ctrl) = iter.GetSession(i) else { continue };
                let Ok(c2) = ctrl.cast::<IAudioSessionControl2>() else { continue };
                if c2.IsSystemSoundsSession() == S_OK {
                    continue;
                }
                let Ok(pid) = c2.GetProcessId() else { continue };
                if pid == 0 {
                    continue;
                }
                let muted = ctrl
                    .cast::<ISimpleAudioVolume>()
                    .and_then(|v| v.GetMute())
                    .map(|b| b.as_bool())
                    .unwrap_or(false);
                let exe = pid_exe_path(pid).map(|p| exe_basename(&p)).unwrap_or_default();
                out.push((pid, exe, muted));
            }
        }
    }
    out
}

fn scan_active_mic_apps(
    en: &IMMDeviceEnumerator,
    icon_cache: &mut HashMap<String, Option<Arc<Raw>>>,
    desired_mute: &mut HashMap<String, bool>,
) -> Vec<MicApp> {
    let mut found: Vec<(u32, String, String, Option<String>)> = Vec::new();
    let mut seen_key = HashSet::new();
    let own_pid = std::process::id();

    for dev in unique_endpoints(en, eCapture) {
        unsafe {
            let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let Ok(iter) = mgr.GetSessionEnumerator() else { continue };
            let count = iter.GetCount().unwrap_or(0);
            for i in 0..count {
                let Ok(ctrl) = iter.GetSession(i) else { continue };
                if ctrl.GetState().ok() != Some(AudioSessionStateActive) {
                    continue;
                }
                let Ok(c2) = ctrl.cast::<IAudioSessionControl2>() else { continue };
                if c2.IsSystemSoundsSession() == S_OK {
                    continue;
                }
                let Ok(pid) = c2.GetProcessId() else { continue };
                if pid == 0 || pid == own_pid {
                    continue;
                }
                let path = pid_exe_path(pid);
                let exe = path.as_deref().map(exe_basename).unwrap_or_default();
                if exe == "audiodg.exe" {
                    continue;
                }
                let dedup = if !is_generic_host(&exe) { exe.clone() } else { format!("pid:{pid}") };
                if !seen_key.insert(dedup) {
                    continue;
                }
                let disp = ctrl
                    .GetDisplayName()
                    .ok()
                    .and_then(|pw| {
                        let s = pw.to_string().ok();
                        CoTaskMemFree(Some(pw.0 as *const _));
                        s
                    })
                    .unwrap_or_default();
                let name = friendly_name(&exe, &disp);
                found.push((pid, exe, name, path));
            }
        }
    }

    if found.is_empty() {
        desired_mute.clear();
        return Vec::new();
    }

    let render_sessions = read_render_mute_map(en);
    let mut apps = Vec::with_capacity(found.len());
    for (pid, exe, name, path) in found {
        let mut matched_any = false;
        let mut all_muted = true;
        for (r_pid, r_exe, r_muted) in &render_sessions {
            if render_matches(*r_pid, r_exe, pid, &exe) {
                matched_any = true;
                if !*r_muted {
                    all_muted = false;
                }
            }
        }
        let app_muted = if matched_any {
            if let Some(&want) = desired_mute.get(&exe) {
                if want != all_muted {
                    set_render_app_mute(en, pid, &exe, want);
                    want
                } else {
                    all_muted
                }
            } else {
                all_muted
            }
        } else {
            desired_mute.get(&exe).copied().unwrap_or(false)
        };
        let icon = if let Some(p) = path.as_deref() {
            icon_cache
                .entry(p.to_lowercase())
                .or_insert_with(|| super::appicon::for_exe_path(p))
                .clone()
        } else {
            None
        };
        apps.push(MicApp { pid, exe, name, app_muted, icon });
    }
    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.pid.cmp(&b.pid)));
    let live_exes: HashSet<&str> = apps.iter().map(|a| a.exe.as_str()).collect();
    desired_mute.retain(|k, _| live_exes.contains(k.as_str()));
    if icon_cache.len() > 24 {
        icon_cache.clear();
    }
    apps
}

fn state_differs(a: &MicState, b: &MicState) -> bool {
    if a.mic_muted != b.mic_muted || a.apps.len() != b.apps.len() {
        return true;
    }
    a.apps
        .iter()
        .zip(b.apps.iter())
        .any(|(x, y)| x.pid != y.pid || x.exe != y.exe || x.name != y.name || x.app_muted != y.app_muted)
}

pub fn spawn(tx: Tx) {
    let _ = std::thread::Builder::new().name("ri-mic".into()).spawn(move || run(tx));
}

fn run(out: Tx) {
    super::init_com();
    let Ok(en) = (unsafe { CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) }) else {
        return;
    };
    let (tx, rx): (Sender<Msg>, Receiver<Msg>) = mpsc::channel();
    *CMD_TX
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(tx.clone());
    let events: IMMNotificationClient = CaptureDeviceEvents { tx: tx.clone() }.into();
    let _ = unsafe { en.RegisterEndpointNotificationCallback(&events) };

    let mut attached = AttachedCapture::open(&en, &tx);
    let mut icon_cache: HashMap<String, Option<Arc<Raw>>> = HashMap::new();
    let mut desired_mute: HashMap<String, bool> = HashMap::new();
    let mut suppress_mic_notice_until = Instant::now();

    let mut last_state = MicState {
        mic_muted: attached.as_ref().is_some_and(|a| a.muted()),
        apps: scan_active_mic_apps(&en, &mut icon_cache, &mut desired_mute),
    };
    let _ = out.send(Event::Mic { state: last_state.clone(), notice: None });

    loop {
        let timeout = if last_state.apps.is_empty() {
            Duration::from_millis(1200)
        } else {
            Duration::from_millis(650)
        };
        let msg = rx.recv_timeout(timeout);
        let mut notice: Option<MicNotice> = None;
        match msg {
            Ok(Msg::Devices) => {
                while rx.recv_timeout(Duration::from_millis(150)).is_ok() {}
                drop(attached.take());
                attached = AttachedCapture::open(&en, &tx);
            }
            Ok(Msg::MicMuteChanged(muted)) => {
                if muted != last_state.mic_muted && Instant::now() >= suppress_mic_notice_until {
                    notice = Some(MicNotice::MicMute(muted));
                }
            }
            Ok(Msg::SetMicMute(muted)) => {
                set_windows_mic_mute(&en, muted);
                // If callback hasn't fired yet (or different endpoint role), still emit notice once.
                suppress_mic_notice_until = Instant::now() + Duration::from_millis(300);
                notice = Some(MicNotice::MicMute(muted));
            }
            Ok(Msg::SetAppMute { pid, exe, name, muted }) => {
                desired_mute.insert(exe.clone(), muted);
                set_render_app_mute(&en, pid, &exe, muted);
                notice = Some(MicNotice::AppMute { app: name, muted });
            }
            Ok(Msg::SetDeafen { pid, exe, deafen }) => {
                suppress_mic_notice_until = Instant::now() + Duration::from_millis(350);
                desired_mute.insert(exe.clone(), deafen);
                set_windows_mic_mute(&en, deafen);
                set_render_app_mute(&en, pid, &exe, deafen);
                notice = Some(MicNotice::Deafen(deafen));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if attached.is_none() {
                    attached = AttachedCapture::open(&en, &tx);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        let next = MicState {
            mic_muted: attached.as_ref().is_some_and(|a| a.muted()),
            apps: scan_active_mic_apps(&en, &mut icon_cache, &mut desired_mute),
        };
        if notice.is_some() || state_differs(&last_state, &next) {
            last_state = next.clone();
            if !out.send(Event::Mic { state: next, notice }) {
                break;
            }
        }
    }

    if let Some(m) = CMD_TX.get() {
        *m.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    drop(attached.take());
    unsafe {
        let _ = en.UnregisterEndpointNotificationCallback(&events);
    }
}
