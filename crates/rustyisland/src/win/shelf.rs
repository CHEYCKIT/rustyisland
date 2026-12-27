//! Windows shell helpers for the NotchPixel-style file shelf (#44): real file/folder icons,
//! open/reveal, `CF_HDROP` clipboard copy, and outbound native OLE drag-and-drop (`SHDoDragDrop`).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, HANDLE, POINT, S_OK};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows::Win32::System::Com::{CoTaskMemFree, IDataObject};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, IDropSource, IDropSource_Impl,
    OleInitialize, OleUninitialize,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_DataObject, DROPFILES, SHCreateShellItemArrayFromIDLists, SHDoDragDrop, SHFILEINFOW,
    SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW, SHParseDisplayName, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, SW_SHOWNORMAL};
use windows::core::{BOOL, HRESULT, HSTRING, PCWSTR, implement, w};

use super::image::{Raw, trim_icon};

static DRAGGING: AtomicBool = AtomicBool::new(false);

/// Inspects a dropped path, returning `(is_dir, size_bytes)` if it exists on disk.
pub fn inspect(path: &Path) -> Option<(bool, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let is_dir = meta.is_dir();
    let size = if is_dir { 0 } else { meta.len() };
    Some((is_dir, size))
}

/// Loads the Windows shell icon for a file or folder (trimmed to 64 px).
pub fn file_icon(path: &Path) -> Option<Arc<Raw>> {
    let wide = HSTRING::from(path.as_os_str());
    let is_dir = path.is_dir();
    let attrs = if is_dir { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL };
    unsafe {
        let mut info = SHFILEINFOW::default();
        let r = SHGetFileInfoW(
            &wide,
            attrs,
            Some(&mut info),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if r == 0 || info.hIcon.is_invalid() {
            return None;
        }
        let raw = super::appicon::icon_pixels(info.hIcon);
        let _ = DestroyIcon(info.hIcon);
        raw.map(|r| trim_icon(r, 64))
    }
}

/// Opens a file or folder with its default Windows handler.
pub fn open_file(path: &Path) {
    let wide = HSTRING::from(path.as_os_str());
    unsafe {
        let _ = ShellExecuteW(None, w!("open"), &wide, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

/// Reveals a file or folder inside Windows Explorer (`explorer.exe /select,"<path>"`).
pub fn reveal_file(path: &Path) {
    let arg = format!("/select,\"{}\"", path.display());
    unsafe {
        let _ = ShellExecuteW(None, w!("open"), w!("explorer.exe"), &HSTRING::from(arg), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

/// Copies one or more paths to the Windows clipboard as `CF_HDROP` so Ctrl+V pastes the real files.
pub fn copy_files_to_clipboard(paths: &[PathBuf]) -> bool {
    if paths.is_empty() {
        return false;
    }
    let mut utf16: Vec<u16> = Vec::new();
    for p in paths {
        utf16.extend(p.as_os_str().to_string_lossy().encode_utf16());
        utf16.push(0);
    }
    utf16.push(0);

    let header_bytes = size_of::<DROPFILES>();
    let total_bytes = header_bytes + utf16.len() * size_of::<u16>();

    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let ok = (|| {
            let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total_bytes) else {
                return false;
            };
            let ptr = GlobalLock(hmem) as *mut u8;
            if ptr.is_null() {
                return false;
            }
            let df = DROPFILES {
                pFiles: header_bytes as u32,
                pt: POINT { x: 0, y: 0 },
                fNC: BOOL(0),
                fWide: BOOL(1),
            };
            std::ptr::write(ptr as *mut DROPFILES, df);
            std::ptr::copy_nonoverlapping(utf16.as_ptr() as *const u8, ptr.add(header_bytes), utf16.len() * size_of::<u16>());
            let _ = GlobalUnlock(hmem);
            SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(hmem.0))).is_ok()
        })();
        let _ = CloseClipboard();
        ok
    }
}

struct Pidl(*mut ITEMIDLIST);
impl Drop for Pidl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(Some(self.0 as *const _)) };
        }
    }
}

#[implement(IDropSource)]
struct DropSource;

impl IDropSource_Impl for DropSource_Impl {
    fn QueryContinueDrag(&self, escape_pressed: BOOL, grf_key_state: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape_pressed.as_bool() {
            return DRAGDROP_S_CANCEL;
        }
        // MK_LBUTTON = 0x0001
        if (grf_key_state.0 & 0x0001) == 0 {
            return DRAGDROP_S_DROP;
        }
        S_OK
    }

    fn GiveFeedback(&self, _effect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// Starts a native Windows OLE file drag operation for `paths` on a dedicated STA thread so
/// dragging out of the shelf works with Explorer, RustyFiles, Discord, browsers, and the desktop.
pub fn start_drag(paths: Vec<PathBuf>) {
    let valid_paths: Vec<PathBuf> = paths.into_iter().filter(|p| p.exists()).collect();
    if valid_paths.is_empty() {
        return;
    }
    if DRAGGING.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new().name("ri-shelf-drag".into()).spawn(move || {
        unsafe {
            let ole_ok = OleInitialize(None).is_ok();
            let mut pidls: Vec<Pidl> = Vec::with_capacity(valid_paths.len());
            for p in &valid_paths {
                let wide = HSTRING::from(p.as_os_str());
                let mut raw: *mut ITEMIDLIST = std::ptr::null_mut();
                if SHParseDisplayName(&wide, None, &mut raw, 0, None).is_ok() && !raw.is_null() {
                    pidls.push(Pidl(raw));
                }
            }
            if !pidls.is_empty() {
                let ptrs: Vec<*const ITEMIDLIST> = pidls.iter().map(|p| p.0 as *const _).collect();
                if let Ok(array) = SHCreateShellItemArrayFromIDLists(&ptrs) {
                    if let Ok(data_obj) = array.BindToHandler::<_, IDataObject>(None, &BHID_DataObject) {
                        let source: IDropSource = DropSource.into();
                        let _ = SHDoDragDrop(
                            None,
                            &data_obj,
                            &source,
                            DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
                        );
                    }
                }
            }
            if ole_ok {
                OleUninitialize();
            }
        }
        DRAGGING.store(false, Ordering::SeqCst);
    });
}
