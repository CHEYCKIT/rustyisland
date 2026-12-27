//! Windows' own notification banners and sounds, off while the island shows the notifications instead.
//!
//! Windows keeps "Show notification banners" per app as the DWORD `ShowBanner` (0 off, missing or 1 on) under
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\<AppUserModelId>`, where an unpackaged
//! program's id with backslashes is stored as nested keys. "Allow notifications to play sounds" is the DWORD
//! `NOC_GLOBAL_SETTING_ALLOW_NOTIFICATION_SOUND` (0 off, missing on) at the root of the same key. Neither stops the
//! notification itself: it still reaches the Action Center, where `toasts.rs` reads it.
//!
//! The switches `hide_windows_banners` and `mute_windows_sounds` ask for these to be 0 while the island runs. A
//! background thread (`ri-windows-quiet`) applies them, watches the key for apps that notify for the first time, and
//! puts every value it changed back when a switch goes off or the island exits. `island_core::quiet` keeps the record
//! of the originals, stored in `windows-quiet.json` beside the settings, so a crash or a newer version taking over
//! still restores them (the newer version applies its settings again right after). The 0 is written only after the
//! record is saved.
//!
//! Limits: a brand-new app gets its key when it shows its first notification, so that very first banner can still show
//! once before the watcher turns it off (like Windows Settings, which also cannot set an app before it exists). Apps
//! that already have a key, and every later notification, are covered. A non-DWORD value is left alone.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Mutex;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use island_core::quiet::{Backup, Restore, restore};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE, WAIT_OBJECT_0, WIN32_ERROR,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD, REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME, REG_VALUE_TYPE, RegCloseKey,
    RegEnumKeyExW, RegNotifyChangeKeyValue, RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW, RegSetKeyValueW,
};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

use super::log::log;

const SETTINGS_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings";
const SHOW_BANNER: PCWSTR = w!("ShowBanner");
const SOUND_VALUE: PCWSTR = w!("NOC_GLOBAL_SETTING_ALLOW_NOTIFICATION_SOUND");
const BACKUP_FILE: &str = "windows-quiet.json";
/// Desktop apps without a registered AppUserModelId use `{known folder}\path\to.exe`: a few levels of nested keys.
const MAX_DEPTH: u32 = 12;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Desired {
    banners: bool,
    sounds: bool,
}

/// A registry value as far as the island cares about it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Dword {
    /// No such value (Windows reads that as on).
    Missing,
    Value(u32),
    /// Another type or an unreadable value: left alone.
    Other,
}

enum Cmd {
    Set { banners: bool, sounds: bool },
    Stop,
}

/// The thread's command channel; `None` before [`spawn`] and after [`shutdown`].
static CMD_TX: Mutex<Option<Sender<Cmd>>> = Mutex::new(None);
static THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);
/// The auto-reset event that wakes the thread for a command, as a raw handle (0 when there is none).
static CMD_EVENT: AtomicIsize = AtomicIsize::new(0);

/// Starts the worker once (idempotent), with the two switches as they are in Settings now.
pub fn spawn(banners: bool, sounds: bool) {
    let mut slot = THREAD.lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_some() {
        drop(slot);
        set(banners, sounds);
        return;
    }
    let cmd_event = match unsafe { CreateEventW(None, false, false, PCWSTR::null()) } {
        Ok(h) => h,
        Err(e) => {
            log(&format!("windows quiet: event not created ({e})"));
            return;
        }
    };
    let reg_event = match unsafe { CreateEventW(None, false, false, PCWSTR::null()) } {
        Ok(h) => h,
        Err(e) => {
            unsafe {
                let _ = CloseHandle(cmd_event);
            }
            log(&format!("windows quiet: event not created ({e})"));
            return;
        }
    };
    let (tx, rx) = mpsc::channel();
    // The first command carries the switches at startup; the thread starts by applying them (and restores any backup
    // a previous run left behind even when both are off).
    let _ = tx.send(Cmd::Set { banners, sounds });
    *CMD_TX.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    CMD_EVENT.store(cmd_event.0 as isize, Ordering::SeqCst);
    let (cmd_raw, reg_raw) = (cmd_event.0 as isize, reg_event.0 as isize);
    match thread::Builder::new()
        .name("ri-windows-quiet".into())
        .spawn(move || run(rx, cmd_raw, reg_raw))
    {
        Ok(h) => *slot = Some(h),
        Err(e) => {
            log(&format!("windows quiet: thread not started ({e})"));
            CMD_TX.lock().unwrap_or_else(|e| e.into_inner()).take();
            CMD_EVENT.store(0, Ordering::SeqCst);
            unsafe {
                let _ = CloseHandle(cmd_event);
                let _ = CloseHandle(reg_event);
            }
        }
    }
}

/// The two switches changed in Settings. Does nothing if the worker never started or already stopped.
pub fn set(banners: bool, sounds: bool) {
    let sent = match CMD_TX.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        Some(tx) => tx.send(Cmd::Set { banners, sounds }).is_ok(),
        None => false,
    };
    if sent {
        signal_command();
    }
}

/// Stops the worker and puts every Windows value it changed back. Called on exit; safe to call twice.
pub fn shutdown() {
    let tx = CMD_TX.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(tx) = tx {
        let _ = tx.send(Cmd::Stop);
        signal_command();
    }
    let handle = THREAD.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(h) = handle {
        let _ = h.join();
        log("windows quiet stopped");
    }
}

fn signal_command() {
    let raw = CMD_EVENT.load(Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = SetEvent(HANDLE(raw as *mut _));
        }
    }
}

fn run(rx: Receiver<Cmd>, cmd_raw: isize, reg_raw: isize) {
    let cmd_event = HANDLE(cmd_raw as *mut _);
    let reg_event = HANDLE(reg_raw as *mut _);
    let settings = HSTRING::from(SETTINGS_KEY);
    let mut notify_key = HKEY(std::ptr::null_mut());
    let key_open = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &settings, None, KEY_READ, &mut notify_key) } == ERROR_SUCCESS;
    if !key_open {
        log("windows quiet: notification settings key not found");
    }
    let mut backup = load_backup();
    let mut desired = Desired::default();
    // Apply once before the first wait: the startup command (already queued) and any backup from an earlier run.
    let mut apply = true;
    loop {
        let mut stop = false;
        let mut changed = false;
        loop {
            match rx.try_recv() {
                Ok(Cmd::Set { banners, sounds }) => {
                    let next = Desired { banners, sounds };
                    changed |= next != desired;
                    desired = next;
                }
                Ok(Cmd::Stop) => stop = true,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    stop = true;
                    break;
                }
            }
        }
        if stop {
            break;
        }
        // Arm the registry watch before applying, so a change made while a pass runs triggers another pass.
        let watch = key_open && (desired.banners || desired.sounds || !backup.is_empty());
        let armed = watch
            && unsafe {
                // A change under the key (an app holding a value added or altered) or a new value at the root (the sound
                // switch) both signal the event.
                RegNotifyChangeKeyValue(
                    notify_key,
                    true,
                    REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET,
                    Some(reg_event),
                    true,
                ) == ERROR_SUCCESS
            };
        if apply || changed {
            reconcile(&mut backup, desired);
            apply = false;
        }
        let woken = if armed {
            unsafe { WaitForMultipleObjects(&[cmd_event, reg_event], false, INFINITE) }
        } else {
            unsafe { WaitForSingleObject(cmd_event, INFINITE) }
        };
        if armed && woken.0 == WAIT_OBJECT_0.0 + 1 {
            // Let Windows finish writing a batch of values before looking at the key.
            thread::sleep(Duration::from_millis(80));
            apply = true;
        }
    }
    if key_open {
        unsafe {
            let _ = RegCloseKey(notify_key);
        }
    }
    // Leaving (or stopping): put back everything this run, or an interrupted earlier one, changed.
    reconcile(&mut backup, Desired::default());
    unsafe {
        let _ = CloseHandle(cmd_event);
        let _ = CloseHandle(reg_event);
    }
}

fn reconcile(backup: &mut Backup, desired: Desired) {
    reconcile_banners(backup, desired.banners);
    reconcile_sound(backup, desired.sounds);
}

fn reconcile_banners(backup: &mut Backup, hide: bool) {
    if hide {
        let mut dirty = false;
        let mut to_hide = Vec::new();
        for (app, value) in scan_banners() {
            let current = match value {
                Dword::Missing => None,
                Dword::Value(v) => Some(v),
                Dword::Other => {
                    log(&format!("windows quiet: ShowBanner of {app} is not a DWORD; left alone"));
                    continue;
                }
            };
            if current != Some(0) {
                // Record the original before writing 0; an app already recorded keeps its first original.
                dirty |= backup.remember_banner(&app, current);
                to_hide.push(app);
            }
        }
        if dirty && !save_backup(backup) {
            log("windows quiet: backup not saved; banners left alone");
            return;
        }
        let mut hidden = 0;
        for app in &to_hide {
            let key = HSTRING::from(format!("{SETTINGS_KEY}\\{app}"));
            if set_dword(&key, SHOW_BANNER, 0) == ERROR_SUCCESS {
                hidden += 1;
            } else {
                log(&format!("windows quiet: could not hide the banners of {app}"));
            }
        }
        if hidden > 0 {
            log(&format!("windows banners off: {hidden} app(s)"));
        }
    } else if !backup.banners.is_empty() {
        let apps: Vec<String> = backup.banners.keys().cloned().collect();
        let mut restored = 0;
        let mut dirty = false;
        for app in apps {
            let Some(&original) = backup.banners.get(&app) else { continue };
            let current = match read_show_banner(&app) {
                Dword::Missing => None,
                Dword::Value(v) => Some(v),
                Dword::Other => {
                    // Not a DWORD any more: changed outside the island, left alone.
                    log(&format!("windows quiet: ShowBanner of {app} is no longer a DWORD; left alone"));
                    backup.banners.remove(&app);
                    dirty = true;
                    continue;
                }
            };
            if let Restore::Set(target) = restore(original, current) {
                let key = HSTRING::from(format!("{SETTINGS_KEY}\\{app}"));
                if set_dword(&key, SHOW_BANNER, target) != ERROR_SUCCESS {
                    log(&format!("windows quiet: could not restore the banners of {app}"));
                    continue;
                }
                restored += 1;
            }
            // Restored, or changed by someone else since the island wrote 0: the record has done its job.
            backup.banners.remove(&app);
            dirty = true;
        }
        if dirty {
            save_backup(backup);
        }
        if restored > 0 {
            log(&format!("windows banners restored: {restored} app(s)"));
        }
    }
}

fn reconcile_sound(backup: &mut Backup, mute: bool) {
    if mute {
        let current = match read_sound() {
            Dword::Missing => None,
            Dword::Value(v) => Some(v),
            Dword::Other => {
                log("windows quiet: the notification sound setting is not a DWORD; left alone");
                return;
            }
        };
        if current != Some(0) {
            let recorded = backup.remember_sound(current);
            if recorded && !save_backup(backup) {
                log("windows quiet: backup not saved; notification sounds left alone");
                return;
            }
            let settings = HSTRING::from(SETTINGS_KEY);
            if set_dword(&settings, SOUND_VALUE, 0) == ERROR_SUCCESS {
                log("windows notification sounds off");
            } else {
                log("windows quiet: could not turn notification sounds off");
            }
        }
    } else if backup.sound.is_some() {
        let original = backup.sound.and_then(|s| s.original);
        let current = match read_sound() {
            Dword::Missing => None,
            Dword::Value(v) => Some(v),
            Dword::Other => {
                // Not a DWORD any more (or the key is gone): changed outside the island, left alone.
                log("windows quiet: the notification sound setting is no longer a DWORD; left alone");
                backup.sound = None;
                save_backup(backup);
                return;
            }
        };
        if let Restore::Set(target) = restore(original, current) {
            let settings = HSTRING::from(SETTINGS_KEY);
            if set_dword(&settings, SOUND_VALUE, target) != ERROR_SUCCESS {
                log("windows quiet: could not put notification sounds back");
                return;
            }
            log("windows notification sounds back on");
        }
        backup.sound = None;
        save_backup(backup);
    }
}

/// App keys directly under the Settings key, walking nested keys for path-like AppUserModelIds.
fn scan_banners() -> Vec<(String, Dword)> {
    let mut out = Vec::new();
    let root_path = HSTRING::from(SETTINGS_KEY);
    let mut root = HKEY(std::ptr::null_mut());
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &root_path, None, KEY_READ, &mut root) } != ERROR_SUCCESS {
        return out;
    }
    scan_key(root, "", 0, &mut out);
    unsafe {
        let _ = RegCloseKey(root);
    }
    out
}

/// A key that directly holds values is an app's key (a plain AppUserModelId or the deepest key of a nested one); keys
/// that only hold subkeys are folders and are walked through.
fn scan_key(parent: HKEY, prefix: &str, depth: u32, out: &mut Vec<(String, Dword)>) {
    if depth > MAX_DEPTH {
        return;
    }
    let (mut subkeys, mut values, mut max_name) = (0u32, 0u32, 0u32);
    let query = unsafe {
        RegQueryInfoKeyW(
            parent,
            None,
            None,
            None,
            Some(&mut subkeys),
            Some(&mut max_name),
            None,
            Some(&mut values),
            None,
            None,
            None,
            None,
        )
    };
    if query != ERROR_SUCCESS {
        return;
    }
    if depth > 0 && values > 0 {
        out.push((prefix.to_string(), read_dword(parent, SHOW_BANNER)));
    }
    if subkeys == 0 {
        return;
    }
    let mut buf = vec![0u16; max_name as usize + 2];
    for index in 0..subkeys {
        let mut len = buf.len() as u32;
        let r = unsafe { RegEnumKeyExW(parent, index, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) };
        if r == ERROR_NO_MORE_ITEMS {
            break;
        }
        if r != ERROR_SUCCESS {
            continue;
        }
        let name = String::from_utf16_lossy(&buf[..len as usize]);
        let path = if prefix.is_empty() { name } else { format!("{prefix}\\{name}") };
        let full = HSTRING::from(format!("{SETTINGS_KEY}\\{path}"));
        let mut child = HKEY(std::ptr::null_mut());
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &full, None, KEY_READ, &mut child) } == ERROR_SUCCESS {
            scan_key(child, &path, depth + 1, out);
            unsafe {
                let _ = RegCloseKey(child);
            }
        }
    }
}

fn read_show_banner(app: &str) -> Dword {
    let path = HSTRING::from(format!("{SETTINGS_KEY}\\{app}"));
    let mut key = HKEY(std::ptr::null_mut());
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &path, None, KEY_READ, &mut key) } != ERROR_SUCCESS {
        return Dword::Missing;
    }
    let value = read_dword(key, SHOW_BANNER);
    unsafe {
        let _ = RegCloseKey(key);
    }
    value
}

fn read_sound() -> Dword {
    let path = HSTRING::from(SETTINGS_KEY);
    let mut key = HKEY(std::ptr::null_mut());
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &path, None, KEY_READ, &mut key) } != ERROR_SUCCESS {
        return Dword::Other;
    }
    let value = read_dword(key, SOUND_VALUE);
    unsafe {
        let _ = RegCloseKey(key);
    }
    value
}

fn read_dword(key: HKEY, name: PCWSTR) -> Dword {
    let mut ty = REG_VALUE_TYPE(0);
    let mut data: u32 = 0;
    let mut len = std::mem::size_of::<u32>() as u32;
    let r = unsafe {
        RegQueryValueExW(
            key,
            name,
            None,
            Some(&mut ty),
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut len),
        )
    };
    if r == ERROR_SUCCESS {
        if ty == REG_DWORD && len == 4 {
            Dword::Value(data)
        } else {
            Dword::Other
        }
    } else if r == ERROR_FILE_NOT_FOUND {
        Dword::Missing
    } else {
        Dword::Other
    }
}

fn set_dword(subkey: &HSTRING, name: PCWSTR, value: u32) -> WIN32_ERROR {
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            subkey,
            name,
            REG_DWORD.0,
            Some(&value as *const u32 as *const c_void),
            std::mem::size_of::<u32>() as u32,
        )
    }
}

fn backup_path() -> Option<PathBuf> {
    Some(crate::app::data_dir()?.join(BACKUP_FILE))
}

fn load_backup() -> Backup {
    let Some(path) = backup_path() else {
        return Backup::default();
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => match Backup::from_json(&text) {
            Some(b) => b,
            None => {
                log("windows quiet: backup file not read; starting without it");
                Backup::default()
            }
        },
        Err(_) => Backup::default(),
    }
}

/// Saves the record before the registry is changed, and removes the file once nothing is left to restore. False when
/// the record could not be written (the caller then leaves the registry alone).
fn save_backup(backup: &Backup) -> bool {
    let Some(path) = backup_path() else {
        return true;
    };
    if backup.is_empty() {
        if let Err(e) = std::fs::remove_file(&path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                log(&format!("windows quiet: backup file not removed ({e})"));
                return false;
            }
        }
        return true;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match std::fs::write(&path, backup.to_json()) {
        Ok(()) => true,
        Err(e) => {
            log(&format!("windows quiet: backup not saved ({e})"));
            false
        }
    }
}
