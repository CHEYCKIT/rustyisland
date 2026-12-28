//! Windows shell helpers for the NotchPixel-style file shelf (#44): fast shell icons without opening archives,
//! open/reveal, `CF_HDROP` clipboard copy/paste (excluded from island clipboard history), and lightweight
//! native OLE drag-and-drop (`DoDragDrop` with a pure `CF_HDROP` `IDataObject`, never loading `zipfldr.dll`).

use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::Win32::Foundation::{
    DATA_S_SAMEFORMATETC, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC, E_NOTIMPL,
    E_OUTOFMEMORY, HANDLE, HGLOBAL, OLE_E_ADVISENOTSUPPORTED, POINT, S_OK,
};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows::Win32::System::Com::{
    DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM,
    STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DoDragDrop, IDropSource, IDropSource_Impl,
    OleInitialize, OleUninitialize,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::Shell::{
    DROPFILES, SHCreateStdEnumFmtEtc, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW,
    ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetCursorPos, SW_SHOWNORMAL};
use windows::core::{BOOL, Error, HRESULT, HSTRING, PCWSTR, Ref, implement, w};

use super::image::{Raw, trim_icon};

static PRESS_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Inspects a dropped path, returning `(is_dir, size_bytes)` if it exists on disk.
pub fn inspect(path: &Path) -> Option<(bool, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let is_dir = meta.is_dir();
    let size = if is_dir { 0 } else { meta.len() };
    Some((is_dir, size))
}

/// Loads the Windows shell icon for a file or folder (trimmed to 64 px).
/// Uses `SHGFI_USEFILEATTRIBUTES` for archives/regular files so large `.zip` files are never opened
/// or handed to `zipfldr.dll` shell extensions inside our process.
pub fn file_icon(path: &Path) -> Option<Arc<Raw>> {
    let is_dir = path.is_dir();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    let needs_real_file = !is_dir && matches!(ext.as_deref(), Some("exe" | "ico" | "lnk" | "cur"));
    let wide = HSTRING::from(path.as_os_str());
    let attrs = if is_dir { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL };
    let mut flags = SHGFI_ICON | SHGFI_LARGEICON;
    if !needs_real_file {
        flags |= SHGFI_USEFILEATTRIBUTES;
    }
    unsafe {
        let mut info = SHFILEINFOW::default();
        let r = SHGetFileInfoW(&wide, attrs, Some(&mut info), size_of::<SHFILEINFOW>() as u32, flags);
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

fn alloc_hdrop(paths: &[PathBuf]) -> Option<HGLOBAL> {
    if paths.is_empty() {
        return None;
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
        let hmem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total_bytes).ok()?;
        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            return None;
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
        Some(hmem)
    }
}

/// Copies one or more paths to the Windows clipboard as `CF_HDROP` so Ctrl+V pastes the real files,
/// while marking the write as internal so it is never recorded in RustyIsland's clipboard history.
pub fn copy_files_to_clipboard(paths: &[PathBuf]) -> bool {
    if paths.is_empty() {
        return false;
    }
    super::clipboard::begin_own_write();
    let ok = unsafe {
        if OpenClipboard(None).is_err() {
            super::clipboard::end_own_write();
            return false;
        }
        let _ = EmptyClipboard();
        let ok = match alloc_hdrop(paths) {
            Some(hmem) => SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(hmem.0))).is_ok(),
            None => false,
        };
        let _ = CloseClipboard();
        ok
    };
    super::clipboard::end_own_write();
    ok
}

fn hdrop_format() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

fn matches_hdrop(fmt: *const FORMATETC) -> bool {
    if fmt.is_null() {
        return false;
    }
    let f = unsafe { &*fmt };
    f.cfFormat == CF_HDROP.0
        && (f.dwAspect == DVASPECT_CONTENT.0)
        && (f.tymed & (TYMED_HGLOBAL.0 as u32)) != 0
}

#[implement(IDataObject)]
struct HdropDataObject {
    paths: Vec<PathBuf>,
}

impl IDataObject_Impl for HdropDataObject_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
        if !matches_hdrop(pformatetcin) {
            return Err(Error::from(DV_E_FORMATETC));
        }
        let Some(hmem) = alloc_hdrop(&self.paths) else {
            return Err(Error::from(E_OUTOFMEMORY));
        };
        Ok(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: hmem },
            pUnkForRelease: ManuallyDrop::new(None),
        })
    }

    fn GetDataHere(&self, _pformatetc: *const FORMATETC, _pmedium: *mut STGMEDIUM) -> windows::core::Result<()> {
        Err(Error::from(E_NOTIMPL))
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        if matches_hdrop(pformatetc) { S_OK } else { DV_E_FORMATETC }
    }

    fn GetCanonicalFormatEtc(&self, _pformatectin: *const FORMATETC, pformatetcout: *mut FORMATETC) -> HRESULT {
        if !pformatetcout.is_null() {
            unsafe {
                (*pformatetcout).ptd = std::ptr::null_mut();
            }
        }
        DATA_S_SAMEFORMATETC
    }

    fn SetData(&self, _pformatetc: *const FORMATETC, _pmedium: *const STGMEDIUM, _frelease: BOOL) -> windows::core::Result<()> {
        Err(Error::from(E_NOTIMPL))
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> windows::core::Result<IEnumFORMATETC> {
        // DATADIR_GET = 1
        if dwdirection != 1 {
            return Err(Error::from(E_NOTIMPL));
        }
        let fmts = [hdrop_format()];
        unsafe { SHCreateStdEnumFmtEtc(&fmts) }
    }

    fn DAdvise(
        &self,
        _pformatetc: *const FORMATETC,
        _advf: u32,
        _padvsink: Ref<'_, IAdviseSink>,
    ) -> windows::core::Result<u32> {
        Err(Error::from(OLE_E_ADVISENOTSUPPORTED))
    }

    fn DUnadvise(&self, _dwconnection: u32) -> windows::core::Result<()> {
        Err(Error::from(OLE_E_ADVISENOTSUPPORTED))
    }

    fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
        Err(Error::from(OLE_E_ADVISENOTSUPPORTED))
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

fn run_ole_drag(valid_paths: Vec<PathBuf>) {
    unsafe {
        let ole_ok = OleInitialize(None).is_ok();
        let data_obj: IDataObject = HdropDataObject { paths: valid_paths }.into();
        let source: IDropSource = DropSource.into();
        let mut effect = DROPEFFECT(0);
        let _ = DoDragDrop(
            &data_obj,
            &source,
            DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
            &mut effect,
        );
        if ole_ok {
            OleUninitialize();
        }
    }
}

/// Handles both gestures on a shelf item (or "Drag all"):
/// - Moving the pointer >= 6 px while holding LMB launches a lightweight `CF_HDROP` OLE drag (`DoDragDrop`).
/// - Releasing without dragging (a click) copies `CF_HDROP` (without saving into island clipboard history)
///   and sends `Ctrl+V` into the focused app when `paste_on_click` is true.
pub fn begin_press(paths: Vec<PathBuf>, paste_on_click: bool) {
    let valid_paths: Vec<PathBuf> = paths.into_iter().filter(|p| p.exists()).collect();
    if valid_paths.is_empty() {
        return;
    }
    if PRESS_ACTIVE.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new().name("ri-shelf-drag".into()).spawn(move || {
        let mut start = POINT::default();
        let _ = unsafe { GetCursorPos(&mut start) };
        let mut dragged = false;
        while unsafe { (GetAsyncKeyState(i32::from(VK_LBUTTON.0)) as u16) & 0x8000 } != 0 {
            let mut cur = POINT::default();
            if unsafe { GetCursorPos(&mut cur) }.is_ok()
                && ((cur.x - start.x).abs() >= 6 || (cur.y - start.y).abs() >= 6)
            {
                dragged = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        if dragged {
            run_ole_drag(valid_paths);
        } else if paste_on_click && copy_files_to_clipboard(&valid_paths) {
            super::clipboard::paste_into_foreground();
        }
        PRESS_ACTIVE.store(false, Ordering::SeqCst);
    });
}
