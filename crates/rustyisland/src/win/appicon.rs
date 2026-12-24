//! The icon and window activation of the program that plays or notifies:
//! packaged app logo, `shell:AppsFolder` icon, or running `.exe` icon;
//! and clicking the cover art brings that player window to the front (or launches it).

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows::ApplicationModel::AppInfo;
use windows::Foundation::Size;
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HWND, LPARAM, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDIBits,
    GetObjectW, HBITMAP, IntersectRect,
};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, IBindCtx};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::{
    AO_NONE, ApplicationActivationManager, IApplicationActivationManager, IShellItemImageFactory, SHCreateItemFromParsingName,
    SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, DestroyIcon, EnumChildWindows, EnumWindows, GW_HWNDPREV, GW_OWNER, GWL_EXSTYLE, GetForegroundWindow,
    GetIconInfo, GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowThreadProcessId, HICON,
    HWND_NOTOPMOST, HWND_TOPMOST, ICONINFO, IMAGE_ICON, IsIconic, IsWindow, IsWindowVisible, LR_LOADFROMFILE, LoadImageW,
    PostMessageW, SW_HIDE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
    SWP_NOSIZE, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowPos, ShowWindow, WM_CLOSE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST,
};
use windows::core::{BOOL, HSTRING, PCWSTR, PWSTR, w};

use super::image::{Raw, decode, has_visible_pixels, read_stream, trim_icon};

/// By Windows' name for the program (an AppUserModelID such as `Spotify.exe`, `Chrome`, `Microsoft.ZuneMusic_8wekyb3d8bbwe!App`).
pub fn for_app(id: &str) -> Option<Arc<Raw>> {
    // Store apps: the Start menu's icon is the unpadded one, their logo asset often sits in a wide empty frame.
    let found = if id.contains('!') {
        shell_icon(id).or_else(|| packaged(id))
    } else {
        packaged(id).or_else(|| shell_icon(id))
    };
    found.or_else(|| from_exe(id)).map(|raw| trim_icon(raw, 96))
}

/// Readable fallback app name derived from an AUMID when `DisplayName()` is empty or an unresolved resource string.
pub fn app_display_fallback(aumid: &str) -> String {
    let tail = aumid.rsplit(['\\', '/']).next().unwrap_or(aumid);
    let head = tail.split('!').next().unwrap_or(tail);
    let base = head.split('_').next().unwrap_or(head);
    let clean = base.strip_suffix(".exe").or_else(|| base.strip_suffix(".EXE")).unwrap_or(base);
    let low = clean.to_lowercase();
    if low == "dev.sfg.orchard" || low.ends_with(".orchard") || low == "orchard" {
        return "Orchard".to_string();
    }
    if low == "com.github.ivasy.ytubic" || low.ends_with(".ytubic") || low == "ytubic" {
        return "YTubic".to_string();
    }
    if low.starts_with("brave._crx_") {
        return "Brave App".to_string();
    }
    if low.starts_with("chrome._crx_") {
        return "Chrome App".to_string();
    }
    if low.starts_with("msedge._crx_") {
        return "Edge App".to_string();
    }
    let name = clean.rsplit('.').next().unwrap_or(clean).trim();
    if name.is_empty() { "App".to_string() } else { name.to_string() }
}

/// Normalizes an AppUserModelID or exe path down to the expected lowercase `<name>.exe` basename.
fn candidate_exe(id: &str) -> String {
    let base = id.rsplit(['\\', '/']).next().unwrap_or(id);
    let lower = base.to_lowercase();
    if lower.starts_with("chrome._crx_") || lower.starts_with("chrome.") {
        return "chrome.exe".to_string();
    }
    if lower.starts_with("msedge._crx_") || lower.starts_with("msedge.") || lower == "msedge" {
        return "msedge.exe".to_string();
    }
    if lower.starts_with("brave.") || lower == "brave" {
        return "brave.exe".to_string();
    }
    if lower.starts_with("opera.") || lower == "opera" {
        return "opera.exe".to_string();
    }
    if lower.starts_with("vivaldi.") || lower == "vivaldi" {
        return "vivaldi.exe".to_string();
    }
    if lower.starts_with("firefox.") || lower == "firefox" {
        return "firefox.exe".to_string();
    }
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    format!("{stem}.exe")
}

/// Builds a deduplicated list of candidate lowercase `<name>.exe` names from an AUMID and/or display name.
fn candidate_exes(aumid: &str, display: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |name: String| {
        let low = name.trim().to_lowercase();
        if low.is_empty() {
            return;
        }
        let exe = if low.ends_with(".exe") { low } else { format!("{low}.exe") };
        if !out.contains(&exe) {
            out.push(exe);
        }
    };

    if !aumid.trim().is_empty() {
        let base = aumid.rsplit(['\\', '/']).next().unwrap_or(aumid).trim();
        let lower = base.to_lowercase();
        if lower.starts_with("chrome._crx_") || lower.starts_with("chrome.") {
            push("chrome.exe".into());
        } else if lower.starts_with("msedge._crx_") || lower.starts_with("msedge.") || lower == "msedge" {
            push("msedge.exe".into());
        } else if lower.starts_with("brave.") || lower == "brave" {
            push("brave.exe".into());
        } else if lower.starts_with("opera.") || lower == "opera" {
            push("opera.exe".into());
        } else if lower.starts_with("vivaldi.") || lower == "vivaldi" {
            push("vivaldi.exe".into());
        } else if lower.starts_with("firefox.") || lower == "firefox" {
            push("firefox.exe".into());
        }
        // Squirrel / reverse-DNS AUMIDs (e.g. com.squirrel.Discord.Discord, com.tinyspeck.slack).
        let before_bang = base.split('!').next().unwrap_or(base);
        let before_pkg = before_bang.split('_').next().unwrap_or(before_bang);
        if let Some(last_dot) = before_pkg.rsplit('.').next() {
            let clean = last_dot.strip_suffix(".exe").or_else(|| last_dot.strip_suffix(".EXE")).unwrap_or(last_dot);
            if !clean.is_empty() {
                push(clean.to_string());
            }
        }
        if !before_pkg.is_empty() {
            let clean = before_pkg.strip_suffix(".exe").or_else(|| before_pkg.strip_suffix(".EXE")).unwrap_or(before_pkg);
            push(clean.to_string());
        }
        push(candidate_exe(aumid));
    }

    let d = display.trim().to_lowercase();
    if !d.is_empty() {
        match d.as_str() {
            "google chrome" => push("chrome.exe".into()),
            "microsoft edge" => push("msedge.exe".into()),
            "mozilla firefox" | "firefox" => push("firefox.exe".into()),
            "visual studio code" => push("code.exe".into()),
            "telegram desktop" | "telegram" => push("telegram.exe".into()),
            "whatsapp" => push("whatsapp.exe".into()),
            "microsoft teams" | "teams" => {
                push("ms-teams.exe".into());
                push("teams.exe".into());
            }
            "outlook" | "outlook (new)" => {
                push("olk.exe".into());
                push("outlook.exe".into());
            }
            "discord" => push("discord.exe".into()),
            "slack" => push("slack.exe".into()),
            "spotify" => push("spotify.exe".into()),
            "steam" => push("steam.exe".into()),
            "signal" => push("signal.exe".into()),
            _ => {}
        }
        let compact: String = d.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        if !compact.is_empty() {
            push(compact);
        }
        if let Some(word) = d.split_whitespace().next() {
            let w: String = word.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
            if !w.is_empty() {
                push(w);
            }
        }
    }

    out
}

fn packaged(id: &str) -> Option<Arc<Raw>> {
    let info = AppInfo::GetFromAppUserModelId(&HSTRING::from(id)).ok()?;
    let logo = info.DisplayInfo().ok()?.GetLogo(Size { Width: 256.0, Height: 256.0 }).ok()?;
    let raw = decode(&read_stream(&logo)?, 256)?;
    has_visible_pixels(&raw).then_some(raw)
}

fn shell_icon(id: &str) -> Option<Arc<Raw>> {
    unsafe {
        let parsing = format!("shell:AppsFolder\\{id}");
        let factory: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(parsing), None::<&IBindCtx>).ok()?;
        for flags in [SIIGBF_ICONONLY, SIIGBF_BIGGERSIZEOK] {
            if let Ok(hbm) = factory.GetImage(SIZE { cx: 128, cy: 128 }, flags) {
                let out = bitmap_pixels(hbm);
                let _ = DeleteObject(hbm.into());
                if let Some(raw) = out.filter(|r| has_visible_pixels(r)) {
                    return Some(raw);
                }
            }
        }
        None
    }
}

/// The path of a running program matching any lowercase `<name>.exe` in `wants`.
fn exe_path_any(wants: &[String]) -> Option<String> {
    if wants.is_empty() {
        return None;
    }
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut found = None;
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let len = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
                let exe = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
                if wants.iter().any(|w| w == &exe) {
                    if let Ok(proc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, entry.th32ProcessID) {
                        let mut buf = [0u16; 520];
                        let mut n = buf.len() as u32;
                        if QueryFullProcessImageNameW(proc, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n).is_ok() {
                            found = Some(String::from_utf16_lossy(&buf[..n as usize]));
                        }
                        let _ = CloseHandle(proc);
                    }
                    if found.is_some() {
                        break;
                    }
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        found
    }
}

/// The path of a running program matching `id`.
fn exe_path(id: &str) -> Option<String> {
    exe_path_any(&[candidate_exe(id)])
}

/// Companion `<exe-stem>.ico` next to an executable or its parent/`launcher` folders. Updater-managed
/// apps like Orchard ship the running versioned exe with no embedded icons; the real logo lives beside
/// the launcher (e.g. `Orchard Updater\launcher\orchard.ico`).
fn companion_ico(exe: &Path) -> Option<PathBuf> {
    let stem = exe.file_stem()?;
    let in_dir = |dir: &Path| dir.join(stem).with_extension("ico");
    let dir1 = exe.parent()?;
    let dir2 = dir1.parent();
    let dir3 = dir2.and_then(Path::parent);
    let mut candidates = vec![in_dir(dir1)];
    if let Some(d2) = dir2 {
        candidates.push(in_dir(d2));
        candidates.push(in_dir(&d2.join("launcher")));
    }
    if let Some(d3) = dir3 {
        candidates.push(in_dir(&d3.join("launcher")));
        candidates.push(in_dir(d3));
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn load_ico(path: &Path) -> Option<Arc<Raw>> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    unsafe {
        let handle = LoadImageW(None, PCWSTR(wide.as_ptr()), IMAGE_ICON, 64, 64, LR_LOADFROMFILE).ok()?;
        let icon = HICON(handle.0);
        let raw = icon_pixels(icon);
        let _ = DestroyIcon(icon);
        raw
    }
}

fn from_exe(id: &str) -> Option<Arc<Raw>> {
    let path = exe_path_any(&candidate_exes(id, ""))?;
    if let Some(raw) = companion_ico(Path::new(&path)).and_then(|ico| load_ico(&ico)) {
        return Some(raw);
    }
    unsafe {
        let mut info = SHFILEINFOW::default();
        let r = SHGetFileInfoW(
            &HSTRING::from(path),
            FILE_ATTRIBUTE_NORMAL,
            Some(&mut info),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if r == 0 || info.hIcon.is_invalid() {
            return None;
        }
        let raw = icon_pixels(info.hIcon);
        let _ = DestroyIcon(info.hIcon);
        raw
    }
}

unsafe fn bitmap_pixels(hbm: HBITMAP) -> Option<Arc<Raw>> {
    unsafe {
        let mut bm = BITMAP::default();
        if GetObjectW(hbm.into(), size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _)) == 0 {
            return None;
        }
        if bm.bmWidth <= 0 || bm.bmHeight <= 0 {
            return None;
        }
        let (w, h) = (bm.bmWidth, bm.bmHeight);
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            // negative: top-down rows
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        let dc = CreateCompatibleDC(None);
        let lines = GetDIBits(dc, hbm, 0, h as u32, Some(bgra.as_mut_ptr() as *mut _), &mut bmi, DIB_RGB_COLORS);
        let _ = DeleteDC(dc);
        if lines == 0 {
            return None;
        }
        // icons without an alpha channel come with zeros there: make them opaque
        if bgra.chunks_exact(4).all(|p| p[3] == 0) {
            for p in bgra.chunks_exact_mut(4) {
                p[3] = 255;
            }
        }
        Some(Arc::new(Raw { w: w as u32, h: h as u32, bgra }))
    }
}

unsafe fn icon_pixels(icon: HICON) -> Option<Arc<Raw>> {
    unsafe {
        let mut ii = ICONINFO::default();
        GetIconInfo(icon, &mut ii).ok()?;
        let out = bitmap_pixels(ii.hbmColor);
        let _ = DeleteObject(ii.hbmColor.into());
        let _ = DeleteObject(ii.hbmMask.into());
        out
    }
}

// ------------------------------------------------------------------ activation (cover art & notification cards)

struct FindApp {
    id_lower: String,
    want_exes: Vec<String>,
    found: Option<HWND>,
    hidden: Option<HWND>,
}

static ACTIVE_PLAYER_HWND: AtomicIsize = AtomicIsize::new(0);
static ACTIVE_PLAYER_PID: AtomicU32 = AtomicU32::new(0);

fn set_active_player_topmost(hwnd: HWND) {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    ACTIVE_PLAYER_HWND.store(hwnd.0 as isize, Ordering::Release);
    ACTIVE_PLAYER_PID.store(pid, Ordering::Relaxed);
}

pub fn clear_player_topmost() {
    ACTIVE_PLAYER_HWND.store(0, Ordering::Release);
    ACTIVE_PLAYER_PID.store(0, Ordering::Relaxed);
}

/// Re-asserts Always on Top on the media player opened/restored from the island when another
/// foreign non-shell topmost window covers it. Returns true if the player window was raised.
pub fn ensure_player_topmost(island_hwnd: HWND) -> bool {
    let raw = ACTIVE_PLAYER_HWND.load(Ordering::Acquire);
    if raw == 0 {
        return false;
    }
    let player = HWND(raw as *mut _);
    unsafe {
        if !IsWindow(Some(player)).as_bool() {
            clear_player_topmost();
            return false;
        }
        let expected_pid = ACTIVE_PLAYER_PID.load(Ordering::Relaxed);
        let mut actual_pid = 0u32;
        GetWindowThreadProcessId(player, Some(&mut actual_pid));
        if expected_pid != 0 && actual_pid != expected_pid {
            clear_player_topmost();
            return false;
        }
        if !IsWindowVisible(player).as_bool() || IsIconic(player).as_bool() {
            return false;
        }
        if (GetWindowLongPtrW(player, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) == 0 {
            let _ = SetWindowPos(player, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
            return true;
        }
        let mut pr = RECT::default();
        if GetWindowRect(player, &mut pr).is_err() || pr.right <= pr.left || pr.bottom <= pr.top {
            return false;
        }
        let self_pid = GetCurrentProcessId();
        let mut above = GetWindow(player, GW_HWNDPREV).ok();
        let mut covered = false;
        while let Some(w) = above {
            if w.0.is_null() {
                break;
            }
            if w != player && w != island_hwnd {
                if (GetWindowLongPtrW(w, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) == 0 {
                    break;
                }
                if IsWindowVisible(w).as_bool() && !IsIconic(w).as_bool() && !super::window::is_shell_window(w) {
                    let mut apid = 0u32;
                    GetWindowThreadProcessId(w, Some(&mut apid));
                    if apid != self_pid {
                        let mut wr = RECT::default();
                        let mut inter = RECT::default();
                        if GetWindowRect(w, &mut wr).is_ok() && IntersectRect(&mut inter, &pr, &wr).as_bool() {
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
            let _ = SetWindowPos(player, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
            return true;
        }
    }
    false
}

fn process_exe_and_aumid(pid: u32) -> (Option<String>, Option<String>) {
    unsafe {
        let Ok(proc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return (None, None) };
        let mut buf = [0u16; 520];
        let mut n = buf.len() as u32;
        let exe = if QueryFullProcessImageNameW(proc, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n).is_ok() {
            let full = String::from_utf16_lossy(&buf[..n as usize]);
            Some(full.rsplit(['\\', '/']).next().unwrap_or(&full).to_lowercase())
        } else {
            None
        };
        let mut alen = 256u32;
        let mut abuf = vec![0u16; alen as usize];
        let aumid = if GetApplicationUserModelId(proc, &mut alen, Some(PWSTR(abuf.as_mut_ptr()))) == ERROR_SUCCESS {
            let end = abuf.iter().position(|c| *c == 0).unwrap_or(alen as usize);
            Some(String::from_utf16_lossy(&abuf[..end]).to_lowercase())
        } else {
            None
        };
        let _ = CloseHandle(proc);
        (exe, aumid)
    }
}

fn matches_app(id_lower: &str, want_exes: &[String], exe: Option<&str>, aumid: Option<&str>) -> bool {
    if !id_lower.is_empty() && aumid == Some(id_lower) {
        return true;
    }
    exe.is_some_and(|e| want_exes.iter().any(|w| w == e))
}

struct ChildMatch {
    id_lower: String,
    want_exes: Vec<String>,
    matched: bool,
}

unsafe extern "system" fn check_child(hwnd: HWND, lp: LPARAM) -> BOOL {
    let ctx = unsafe { &mut *(lp.0 as *mut ChildMatch) };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid != 0 {
        let (exe, aumid) = process_exe_and_aumid(pid);
        if matches_app(&ctx.id_lower, &ctx.want_exes, exe.as_deref(), aumid.as_deref()) {
            ctx.matched = true;
            return BOOL(0);
        }
    }
    BOOL(1)
}

unsafe extern "system" fn enum_top(hwnd: HWND, lp: LPARAM) -> BOOL {
    let ctx = unsafe { &mut *(lp.0 as *mut FindApp) };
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
        let (exe, aumid) = process_exe_and_aumid(pid);
        let mut hit = matches_app(&ctx.id_lower, &ctx.want_exes, exe.as_deref(), aumid.as_deref());
        if !hit && exe.as_deref() == Some("applicationframehost.exe") {
            let mut cm = ChildMatch { id_lower: ctx.id_lower.clone(), want_exes: ctx.want_exes.clone(), matched: false };
            let _ = EnumChildWindows(Some(hwnd), Some(check_child), LPARAM(&mut cm as *mut _ as isize));
            hit = cm.matched;
        }
        if hit {
            if IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                ctx.found = Some(hwnd);
                return BOOL(0);
            }
            if ctx.hidden.is_none() && GetWindowTextLengthW(hwnd) > 0 {
                ctx.hidden = Some(hwnd);
            }
        }
    }
    BOOL(1)
}

/// Locates Orchard's official launcher (`orchard-updater-win_x64.exe`) and its working directory so
/// Qt6 DLLs and runtime environment are properly loaded (never launching `versions\...\orchard.exe` directly).
fn orchard_launch_target(running_exe: Option<&str>) -> Option<(PathBuf, PathBuf)> {
    let mut candidates = Vec::new();
    if let Some(p) = running_exe {
        let path = PathBuf::from(p);
        // ...\Orchard Updater\versions\<ver>\orchard.exe -> ...\Orchard Updater\launcher\orchard-updater-win_x64.exe
        if let Some(root) = path.parent().and_then(|d| d.parent()).and_then(|d| d.parent()) {
            candidates.push(root.join("launcher").join("orchard-updater-win_x64.exe"));
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let base = PathBuf::from(local).join("Programs");
        candidates.push(base.join("Orchard Updater").join("launcher").join("orchard-updater-win_x64.exe"));
        candidates.push(base.join("Orchard").join("Orchard.exe"));
    }
    for exe in candidates {
        if exe.is_file() {
            let dir = exe.parent().map(|d| {
                let ext = d.join("extensions");
                if ext.is_dir() { ext } else { d.to_path_buf() }
            }).unwrap_or_else(|| PathBuf::from("."));
            return Some((exe, dir));
        }
    }
    None
}

fn spawn_topmost_after_launch(aumid: String, want_exes: Vec<String>) {
    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(250));
            let mut finder = FindApp {
                id_lower: aumid.trim().to_lowercase(),
                want_exes: want_exes.clone(),
                found: None,
                hidden: None,
            };
            unsafe {
                let _ = EnumWindows(Some(enum_top), LPARAM(&mut finder as *mut _ as isize));
                if let Some(hwnd) = finder.found {
                    if IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() {
                        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
                        set_active_player_topmost(hwnd);
                        return;
                    }
                }
            }
        }
    });
}

fn launch_app_fallback(aumid: &str, want_exes: &[String], topmost: bool) -> bool {
    let running_path = exe_path_any(want_exes);
    let is_orchard = aumid.to_lowercase().contains("orchard")
        || want_exes.iter().any(|e| e == "orchard.exe")
        || running_path.as_deref().is_some_and(|p| p.to_lowercase().contains("orchard updater"));

    unsafe {
        // Orchard uses Qt6 DLLs in components\qt and MUST be launched via orchard-updater-win_x64.exe.
        if is_orchard {
            if let Some((launcher, work_dir)) = orchard_launch_target(running_path.as_deref()) {
                let r = ShellExecuteW(
                    None,
                    w!("open"),
                    &HSTRING::from(launcher.to_string_lossy().as_ref()),
                    PCWSTR::null(),
                    &HSTRING::from(work_dir.to_string_lossy().as_ref()),
                    SW_SHOWNORMAL,
                );
                if r.0 as usize > 32 {
                    if topmost {
                        spawn_topmost_after_launch(aumid.to_string(), want_exes.to_vec());
                    }
                    return true;
                }
            }
        }

        if let Some(path) = running_path {
            let work_dir = PathBuf::from(&path).parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default();
            let dir_h = HSTRING::from(work_dir.as_str());
            let dir_pc = if work_dir.is_empty() { PCWSTR::null() } else { PCWSTR(dir_h.as_ptr()) };
            let r = ShellExecuteW(None, w!("open"), &HSTRING::from(path), PCWSTR::null(), dir_pc, SW_SHOWNORMAL);
            if r.0 as usize > 32 {
                if topmost {
                    spawn_topmost_after_launch(aumid.to_string(), want_exes.to_vec());
                }
                return true;
            }
        }

        if !aumid.trim().is_empty() {
            if let Ok(mgr) = CoCreateInstance::<_, IApplicationActivationManager>(&ApplicationActivationManager, None, CLSCTX_ALL) {
                if mgr.ActivateApplication(&HSTRING::from(aumid), PCWSTR::null(), AO_NONE).is_ok() {
                    if topmost {
                        spawn_topmost_after_launch(aumid.to_string(), want_exes.to_vec());
                    }
                    return true;
                }
            }
            let target = format!("shell:AppsFolder\\{aumid}");
            let r = ShellExecuteW(None, w!("open"), &HSTRING::from(target), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
            if r.0 as usize > 32 {
                if topmost {
                    spawn_topmost_after_launch(aumid.to_string(), want_exes.to_vec());
                }
                return true;
            }
        }
    }
    false
}

unsafe fn focus_hwnd(hwnd: HWND) {
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let cur_tid = GetCurrentThreadId();
        let fg = GetForegroundWindow();
        let fg_tid = if !fg.0.is_null() { GetWindowThreadProcessId(fg, None) } else { 0 };
        let target_tid = GetWindowThreadProcessId(hwnd, None);
        let attached_fg = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
        let attached_tgt =
            target_tid != 0 && target_tid != cur_tid && target_tid != fg_tid && AttachThreadInput(cur_tid, target_tid, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if attached_tgt {
            let _ = AttachThreadInput(cur_tid, target_tid, false);
        }
        if attached_fg {
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        }
    }
}

/// Brings the notifying app's window to the front, falling back to the launcher/executable or `shell:AppsFolder\<aumid>`.
pub fn activate_notif_app(aumid: &str, display: &str) -> bool {
    let want_exes = candidate_exes(aumid, display);
    let mut finder = FindApp { id_lower: aumid.trim().to_lowercase(), want_exes: want_exes.clone(), found: None, hidden: None };
    unsafe {
        let _ = EnumWindows(Some(enum_top), LPARAM(&mut finder as *mut _ as isize));
        if let Some(hwnd) = finder.found.or(finder.hidden) {
            focus_hwnd(hwnd);
            return true;
        }
    }
    launch_app_fallback(aumid, &want_exes, false)
}

/// Toggles the media player window:
/// - Hidden or minimized -> restore, focus, and apply `HWND_TOPMOST` when `topmost` is true.
/// - Already visible -> clear topmost and close to tray (hide Orchard directly, `WM_CLOSE` for other close apps) or `SW_MINIMIZE`.
/// - Not found -> launch (using Orchard's updater launcher so Qt6 DLLs load) and apply topmost once up.
pub fn toggle_player_app(id: &str, close_with_wm_close: bool, topmost: bool) -> bool {
    let want_exes = candidate_exes(id, "");
    let mut finder = FindApp { id_lower: id.trim().to_lowercase(), want_exes: want_exes.clone(), found: None, hidden: None };
    unsafe {
        let _ = EnumWindows(Some(enum_top), LPARAM(&mut finder as *mut _ as isize));
        if let Some(hwnd) = finder.found.or(finder.hidden) {
            let is_hidden = !IsWindowVisible(hwnd).as_bool();
            let is_minimized = IsIconic(hwnd).as_bool();
            if is_hidden || is_minimized {
                focus_hwnd(hwnd);
                if topmost {
                    let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
                    set_active_player_topmost(hwnd);
                } else {
                    clear_player_topmost();
                }
            } else {
                clear_player_topmost();
                if (GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) != 0 {
                    let _ = SetWindowPos(hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
                }
                if close_with_wm_close {
                    // Orchard ignores an external WM_CLOSE and stays visible; hiding the window is what
                    // its own close-to-tray action does (same as the Windhawk fork's Orchard branch).
                    let is_orchard = id.to_lowercase().contains("orchard")
                        || want_exes.iter().any(|e| e == "orchard.exe");
                    if is_orchard {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    } else {
                        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                } else {
                    let _ = ShowWindow(hwnd, SW_MINIMIZE);
                }
            }
            return true;
        }
    }
    launch_app_fallback(id, &want_exes, topmost)
}

/// Brings the music player window matching `id` to the foreground, falling back to launcher / `IApplicationActivationManager` / `ShellExecuteW`.
pub fn activate_app(id: &str) -> bool {
    activate_notif_app(id, "")
}
