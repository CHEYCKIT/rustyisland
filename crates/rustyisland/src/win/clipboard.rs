//! The clipboard: watched for new text and images, and written back when an entry is clicked.
//!
//! Windows has no cheap "changed" callback without a window of our own, but it counts changes
//! (`GetClipboardSequenceNumber`), so the thread asks that number four times a second and reads the clipboard only when it moved.

use std::io::Cursor;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use image::ImageFormat;
use windows::Win32::Foundation::{HANDLE, HGLOBAL, SIZE};
use windows::Win32::Graphics::Gdi::{
    BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDIBits,
    GetObjectW, HBITMAP, HGDIOBJ,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL,
};
use windows::Win32::UI::Shell::{
    DragQueryFileW, HDROP, IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_INCACHEONLY,
    SIIGBF_THUMBNAILONLY,
};
use windows::core::{HSTRING, w};

use super::image::Raw;
use super::{Event, Tx};

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIBV5: u32 = 17;
const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_DIB_BYTES: usize = 64 * 1024 * 1024;
const MAX_DROP_PATHS: usize = 500;
const THUMB_MAX: u32 = 160;

static OWN_WRITING: AtomicBool = AtomicBool::new(false);
static OWN_SEQ: AtomicU32 = AtomicU32::new(0);

/// Guards an internal clipboard write (clipboard/shelf click-to-paste) so the watcher never re-records it.
pub fn begin_own_write() {
    OWN_WRITING.store(true, Ordering::Release);
}

/// Finishes an internal clipboard write after `CloseClipboard()`, recording its sequence number to ignore.
pub fn end_own_write() {
    let seq = unsafe { GetClipboardSequenceNumber() };
    OWN_SEQ.store(seq, Ordering::Release);
    OWN_WRITING.store(false, Ordering::Release);
}

/// Sends `Ctrl+V` into the currently focused window without stealing focus.
pub fn paste_into_foreground() {
    let _ = std::thread::Builder::new().name("ri-paste".into()).spawn(|| {
        std::thread::sleep(Duration::from_millis(45));
        let key = |vk: VIRTUAL_KEY, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        const VK_V: VIRTUAL_KEY = VIRTUAL_KEY(0x56);
        let inputs = [
            key(VK_CONTROL, false),
            key(VK_V, false),
            key(VK_V, true),
            key(VK_CONTROL, true),
        ];
        unsafe {
            let _ = SendInput(&inputs, size_of::<INPUT>() as i32);
        }
    });
}

#[derive(Clone, Debug)]
pub struct ClipImage {
    /// Raw encoded bytes: PNG for static images, original GIF bytes when `is_gif` is true.
    pub png: Vec<u8>,
    pub thumb: Arc<Raw>,
    pub width: u32,
    pub height: u32,
    pub hash: u64,
    pub is_gif: bool,
}

#[derive(Clone, Debug)]
pub struct ClipFiles {
    pub paths: Vec<PathBuf>,
    /// Native thumbnail (image/GIF/video frame) or shell icon for the first path.
    pub thumb: Option<Arc<Raw>>,
    /// True when `thumb` is a visual content preview rather than a generic file/folder icon.
    pub thumb_is_preview: bool,
}

enum ClipData {
    Text(String),
    Image(ClipImage),
    Files(ClipFiles),
}

enum RawClip {
    Text(String),
    Image(ClipImage),
    Files(Vec<PathBuf>),
}

pub fn is_gif_bytes(bytes: &[u8]) -> bool {
    bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a")
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Password managers mark what they put on the clipboard with these (Windows' own "exclude from history" formats):
/// such a copy is never recorded.
fn marked_sensitive() -> bool {
    unsafe {
        let exclude = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
        let no_history = RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory"));
        let viewer_ignore = RegisterClipboardFormatW(w!("Clipboard Viewer Ignore"));
        if exclude != 0 && IsClipboardFormatAvailable(exclude).is_ok() {
            return true;
        }
        if viewer_ignore != 0 && IsClipboardFormatAvailable(viewer_ignore).is_ok() {
            return true;
        }
        if no_history != 0 && IsClipboardFormatAvailable(no_history).is_ok() {
            if let Ok(h) = GetClipboardData(no_history) {
                let g = HGLOBAL(h.0);
                let p = GlobalLock(g) as *const u32;
                let value = if p.is_null() { 1 } else { *p };
                let _ = GlobalUnlock(g);
                return value == 0;
            }
        }
        false
    }
}

unsafe fn read_global_bytes(fmt: u32, max_bytes: usize) -> Option<Vec<u8>> {
    unsafe {
        let h = GetClipboardData(fmt).ok()?;
        let g = HGLOBAL(h.0);
        let sz = GlobalSize(g);
        if sz == 0 || sz > max_bytes {
            return None;
        }
        let p = GlobalLock(g) as *const u8;
        if p.is_null() {
            return None;
        }
        let out = std::slice::from_raw_parts(p, sz).to_vec();
        let _ = GlobalUnlock(g);
        Some(out)
    }
}

/// Wraps raw DIB / DIBV5 bytes in a 14-byte BMP file header so `image` can decode it cleanly.
fn dib_to_bmp(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 {
        return None;
    }
    let bi_size = u32::from_le_bytes(dib[0..4].try_into().ok()?) as usize;
    if bi_size < 40 || bi_size > dib.len() {
        return None;
    }
    let bit_count = u16::from_le_bytes(dib[14..16].try_into().ok()?) as usize;
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    let clr_used = u32::from_le_bytes(dib[32..36].try_into().ok()?) as usize;
    let palette_entries = if clr_used != 0 {
        clr_used
    } else if bit_count <= 8 {
        1usize << bit_count
    } else {
        0
    };
    let mut header_and_extra = bi_size + palette_entries * 4;
    // BITMAPINFOHEADER with BI_BITFIELDS (3) stores 3 DWORD color masks right after the 40-byte header.
    if bi_size == 40 && compression == 3 {
        header_and_extra += 12;
    }
    let pixel_offset = 14usize.checked_add(header_and_extra)?;
    let total_size = 14usize.checked_add(dib.len())?;
    let mut bmp = Vec::with_capacity(total_size);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&(total_size as u32).to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&(pixel_offset as u32).to_le_bytes());
    bmp.extend_from_slice(dib);
    Some(bmp)
}

fn to_clip_image(img: image::DynamicImage) -> Option<ClipImage> {
    let (width, height) = (img.width(), img.height());
    if width == 0 || height == 0 {
        return None;
    }
    let mut png = Vec::new();
    img.write_to(&mut Cursor::new(&mut png), ImageFormat::Png).ok()?;
    if png.is_empty() || png.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let hash = fnv1a(&png);
    let thumb = super::image::from_dynamic(img, THUMB_MAX);
    Some(ClipImage { png, thumb, width, height, hash, is_gif: false })
}

fn to_gif_clip_image(bytes: Vec<u8>) -> Option<ClipImage> {
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES || !is_gif_bytes(&bytes) {
        return None;
    }
    let img = image::load_from_memory_with_format(&bytes, ImageFormat::Gif).ok()?;
    let (width, height) = (img.width(), img.height());
    if width == 0 || height == 0 {
        return None;
    }
    let hash = fnv1a(&bytes);
    let thumb = super::image::from_dynamic(img, THUMB_MAX);
    Some(ClipImage { png: bytes, thumb, width, height, hash, is_gif: true })
}

/// Builds a Win32 `DROPFILES` (`CF_HDROP`) buffer containing one or more file paths.
fn build_hdrop_bytes(paths: &[PathBuf]) -> Vec<u8> {
    let mut wide: Vec<u16> = Vec::new();
    for path in paths {
        wide.extend(path.as_os_str().encode_wide());
        wide.push(0);
    }
    wide.push(0);
    let mut buf = Vec::with_capacity(20 + wide.len() * 2);
    buf.extend_from_slice(&20u32.to_le_bytes()); // pFiles
    buf.extend_from_slice(&0i32.to_le_bytes());  // pt.x
    buf.extend_from_slice(&0i32.to_le_bytes());  // pt.y
    buf.extend_from_slice(&0i32.to_le_bytes());  // fNC
    buf.extend_from_slice(&1u32.to_le_bytes());  // fWide = TRUE
    for u in wide {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    buf
}

fn hbitmap_to_raw(hbmp: HBITMAP) -> Option<Arc<Raw>> {
    unsafe {
        let mut bm = BITMAP::default();
        if GetObjectW(HGDIOBJ(hbmp.0), size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _)) == 0 {
            return None;
        }
        let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
        if w <= 0 || h <= 0 || w > 2048 || h > 2048 {
            return None;
        }
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down BGRA
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
        let hdc = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return None;
        }
        let rows = GetDIBits(hdc, hbmp, 0, h as u32, Some(bgra.as_mut_ptr() as *mut _), &mut bmi, DIB_RGB_COLORS);
        let _ = DeleteDC(hdc);
        if rows == 0 {
            return None;
        }
        // Video/JPEG shell thumbnails often deliver 32-bit XRGB with alpha = 0; normalize to opaque.
        if !bgra.chunks_exact(4).any(|px| px[3] != 0) {
            for px in bgra.chunks_exact_mut(4) {
                px[3] = 255;
            }
        } else {
            // Un-premultiply partial-alpha shell bitmaps for straight BGRA GPUI rendering.
            for px in bgra.chunks_exact_mut(4) {
                let a = px[3] as u32;
                if a > 0 && a < 255 {
                    px[0] = ((px[0] as u32 * 255 + a / 2) / a).min(255) as u8;
                    px[1] = ((px[1] as u32 * 255 + a / 2) / a).min(255) as u8;
                    px[2] = ((px[2] as u32 * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
        let raw = Raw { w: w as u32, h: h as u32, bgra };
        super::image::has_visible_pixels(&raw).then(|| Arc::new(raw))
    }
}

fn shell_thumbnail(path: &Path, cache_only: bool) -> Option<Arc<Raw>> {
    if !path.is_file() {
        return None;
    }
    let wide = HSTRING::from(path.as_os_str());
    unsafe {
        let factory: IShellItemImageFactory = SHCreateItemFromParsingName(&wide, None).ok()?;
        let mut flags = SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK;
        if cache_only {
            flags |= SIIGBF_INCACHEONLY;
        }
        let hbmp = factory.GetImage(SIZE { cx: THUMB_MAX as i32, cy: THUMB_MAX as i32 }, flags).ok()?;
        let raw = hbitmap_to_raw(hbmp);
        let _ = DeleteObject(HGDIOBJ(hbmp.0));
        raw
    }
}

/// Loads the best preview for a copied file/folder: decoded image/GIF thumbnail, native Windows video/doc thumbnail, or shell icon.
/// Returns `(raw, is_visual_preview)`.
pub fn file_preview(path: &Path, cache_only: bool) -> (Option<Arc<Raw>>, bool) {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    // Fast direct decode for standard image/GIF files (works even before Windows thumbnail cache warms up).
    if matches!(ext.as_deref(), Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico")) {
        if let Ok(meta) = std::fs::metadata(path) {
            if meta.is_file() && meta.len() > 0 && meta.len() as usize <= MAX_IMAGE_BYTES {
                if let Ok(bytes) = std::fs::read(path) {
                    if let Some(raw) = super::image::decode(&bytes, THUMB_MAX) {
                        return (Some(raw), true);
                    }
                }
            }
        }
    }
    // Native Windows shell thumbnail (gives real video frames for .mp4/.mkv/.webm/.mov, PDFs, Office docs, etc.).
    if let Some(raw) = shell_thumbnail(path, cache_only) {
        return (Some(raw), true);
    }
    (super::shelf::file_icon(path), false)
}

/// Decodes a thumbnail `Raw` from persisted PNG bytes.
pub fn decode_thumb(png: &[u8]) -> Option<Arc<Raw>> {
    super::image::decode(png, THUMB_MAX)
}

fn read_clipboard() -> Option<ClipData> {
    unsafe {
        // another program may hold the clipboard for a moment
        let mut opened = false;
        for _ in 0..5 {
            if OpenClipboard(None).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if !opened {
            return None;
        }
        let data = (|| {
            if marked_sensitive() {
                return None;
            }
            // 1. Files & folders first (CF_HDROP): videos (.mp4), GIFs, images, docs, archives, folders, multi-file copies.
            if IsClipboardFormatAvailable(CF_HDROP).is_ok() {
                if let Ok(h) = GetClipboardData(CF_HDROP) {
                    let hdrop = HDROP(h.0);
                    let count = DragQueryFileW(hdrop, u32::MAX, None) as usize;
                    let take = count.min(MAX_DROP_PATHS);
                    let mut paths = Vec::with_capacity(take);
                    for i in 0..take {
                        let len = DragQueryFileW(hdrop, i as u32, None) as usize;
                        if len == 0 {
                            continue;
                        }
                        let mut buf = vec![0u16; len + 1];
                        DragQueryFileW(hdrop, i as u32, Some(&mut buf));
                        paths.push(PathBuf::from(String::from_utf16_lossy(&buf[..len])));
                    }
                    if !paths.is_empty() {
                        return Some(RawClip::Files(paths));
                    }
                }
            }
            // 2. Non-empty text (wins over bitmap because Word/Excel/browsers attach a bitmap alongside copied text).
            if IsClipboardFormatAvailable(CF_UNICODETEXT).is_ok() {
                if let Ok(h) = GetClipboardData(CF_UNICODETEXT) {
                    let g = HGLOBAL(h.0);
                    let p = GlobalLock(g) as *const u16;
                    if !p.is_null() {
                        let mut len = 0;
                        while *p.add(len) != 0 {
                            len += 1;
                        }
                        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
                        let _ = GlobalUnlock(g);
                        if !s.trim().is_empty() {
                            return Some(RawClip::Text(s));
                        }
                    }
                }
            }
            // 3. Raw animated GIF bytes on the clipboard.
            for gif_name in [w!("GIF"), w!("image/gif")] {
                let gif_fmt = RegisterClipboardFormatW(gif_name);
                if gif_fmt != 0 && IsClipboardFormatAvailable(gif_fmt).is_ok() {
                    if let Some(bytes) = read_global_bytes(gif_fmt, MAX_IMAGE_BYTES) {
                        if let Some(ci) = to_gif_clip_image(bytes) {
                            return Some(RawClip::Image(ci));
                        }
                    }
                }
            }
            // 4. Raw encoded images (PNG, JPEG, WebP) preserving transparency when present.
            for (fmt_name, fmt) in [
                (w!("PNG"), ImageFormat::Png),
                (w!("image/png"), ImageFormat::Png),
                (w!("JFIF"), ImageFormat::Jpeg),
                (w!("image/jpeg"), ImageFormat::Jpeg),
                (w!("image/webp"), ImageFormat::WebP),
            ] {
                let reg = RegisterClipboardFormatW(fmt_name);
                if reg != 0 && IsClipboardFormatAvailable(reg).is_ok() {
                    if let Some(bytes) = read_global_bytes(reg, MAX_IMAGE_BYTES) {
                        if let Ok(img) = image::load_from_memory_with_format(&bytes, fmt) {
                            if let Some(ci) = to_clip_image(img) {
                                return Some(RawClip::Image(ci));
                            }
                        }
                    }
                }
            }
            // 5. Device-independent bitmaps (CF_DIBV5 / CF_DIB, up to 64 MB for 4K/5K screenshots).
            for fmt in [CF_DIBV5, CF_DIB] {
                if IsClipboardFormatAvailable(fmt).is_ok() {
                    if let Some(dib) = read_global_bytes(fmt, MAX_DIB_BYTES) {
                        if let Some(bmp) = dib_to_bmp(&dib) {
                            if let Ok(img) = image::load_from_memory_with_format(&bmp, ImageFormat::Bmp) {
                                if let Some(ci) = to_clip_image(img) {
                                    return Some(RawClip::Image(ci));
                                }
                            }
                        }
                    }
                }
            }
            None
        })();
        let _ = CloseClipboard();
        // Extract file thumbnails/icons outside OpenClipboard so we never block other apps during shell/disk I/O.
        match data {
            Some(RawClip::Text(s)) => Some(ClipData::Text(s)),
            Some(RawClip::Image(ci)) => Some(ClipData::Image(ci)),
            Some(RawClip::Files(paths)) => {
                let (thumb, thumb_is_preview) = file_preview(&paths[0], false);
                Some(ClipData::Files(ClipFiles { paths, thumb, thumb_is_preview }))
            }
            None => None,
        }
    }
}

pub fn spawn(tx: Tx) {
    std::thread::spawn(move || {
        // STA COM enables Windows shell thumbnail providers (video frames, PDFs, Office docs) on this thread.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let mut last = unsafe { GetClipboardSequenceNumber() };
        loop {
            std::thread::sleep(Duration::from_millis(350));
            if OWN_WRITING.load(Ordering::Acquire) {
                continue;
            }
            let now = unsafe { GetClipboardSequenceNumber() };
            if now == last {
                continue;
            }
            last = now;
            if now == OWN_SEQ.load(Ordering::Acquire) {
                continue;
            }
            if !super::CLIPBOARD_ON.load(std::sync::atomic::Ordering::Relaxed) {
                continue;
            }
            match read_clipboard() {
                Some(ClipData::Text(text)) => {
                    if !tx.send(Event::Clip(text)) {
                        return;
                    }
                }
                Some(ClipData::Image(img)) => {
                    if !tx.send(Event::ClipImage(img)) {
                        return;
                    }
                }
                Some(ClipData::Files(files)) => {
                    if !tx.send(Event::ClipFiles(files)) {
                        return;
                    }
                }
                None => {}
            }
        }
    });
}

/// Puts `text` on the clipboard (a click on an entry).
pub fn set_text(text: &str) -> bool {
    begin_own_write();
    let ok = unsafe {
        if OpenClipboard(None).is_err() {
            end_own_write();
            return false;
        }
        let ok = (|| {
            EmptyClipboard().ok()?;
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let g = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2).ok()?;
            let p = GlobalLock(g) as *mut u16;
            if p.is_null() {
                return None;
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
            let _ = GlobalUnlock(g);
            // on success the clipboard owns the memory
            SetClipboardData(CF_UNICODETEXT, Some(HANDLE(g.0))).ok()?;
            Some(())
        })()
        .is_some();
        let _ = CloseClipboard();
        ok
    };
    end_own_write();
    ok
}

/// Puts one or more existing files/folders on the clipboard as `CF_HDROP` with `Preferred DropEffect = DROPEFFECT_COPY`.
pub fn set_files(paths: &[PathBuf]) -> bool {
    let existing: Vec<PathBuf> = paths.iter().filter(|p| p.exists()).cloned().collect();
    if existing.is_empty() {
        return false;
    }
    let hdrop = build_hdrop_bytes(&existing);
    let drop_effect = 1u32.to_le_bytes(); // DROPEFFECT_COPY
    begin_own_write();
    let ok = unsafe {
        if OpenClipboard(None).is_err() {
            end_own_write();
            return false;
        }
        let put = |fmt: u32, bytes: &[u8]| -> bool {
            let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) else { return false };
            let p = GlobalLock(g) as *mut u8;
            if p.is_null() {
                return false;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            let _ = GlobalUnlock(g);
            SetClipboardData(fmt, Some(HANDLE(g.0))).is_ok()
        };
        let ok = EmptyClipboard().is_ok() && {
            let hdrop_ok = put(CF_HDROP, &hdrop);
            let eff_fmt = RegisterClipboardFormatW(w!("Preferred DropEffect"));
            if hdrop_ok && eff_fmt != 0 {
                let _ = put(eff_fmt, &drop_effect);
            }
            hdrop_ok
        };
        let _ = CloseClipboard();
        ok
    };
    end_own_write();
    ok
}

/// Puts raw animated GIF bytes on the clipboard as a `CF_HDROP` file drop so Discord, browsers, and Explorer preserve animation.
fn set_gif(gif: &[u8]) -> bool {
    if gif.is_empty() || gif.len() > MAX_IMAGE_BYTES {
        return false;
    }
    let dir = std::env::temp_dir().join("rustyisland-gif");
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let path = dir.join(format!("clip-{:016x}.gif", fnv1a(gif)));
    let need_write = std::fs::metadata(&path)
        .map(|m| m.len() as usize != gif.len())
        .unwrap_or(true);
    if need_write && std::fs::write(&path, gif).is_err() {
        return false;
    }
    set_files(&[path])
}

/// Puts image bytes on the clipboard: animated GIFs as `CF_HDROP`, static PNGs as both `"PNG"` and 32-bit bottom-up `CF_DIB`.
pub fn set_image(png: &[u8]) -> bool {
    if is_gif_bytes(png) {
        return set_gif(png);
    }
    let Ok(img) = image::load_from_memory_with_format(png, ImageFormat::Png) else { return false };
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return false;
    }
    let header_sz = size_of::<BITMAPINFOHEADER>();
    let pixels_sz = (w as usize) * (h as usize) * 4;
    let mut dib = vec![0u8; header_sz + pixels_sz];
    let hdr = BITMAPINFOHEADER {
        biSize: header_sz as u32,
        biWidth: w as i32,
        biHeight: h as i32, // positive: bottom-up DIB (most widely compatible)
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        biSizeImage: pixels_sz as u32,
        ..Default::default()
    };
    unsafe {
        std::ptr::copy_nonoverlapping(&hdr as *const _ as *const u8, dib.as_mut_ptr(), header_sz);
    }
    let raw = rgba.as_raw();
    for y in 0..h as usize {
        let src_row = (h as usize - 1 - y) * (w as usize) * 4;
        let dst_row = header_sz + y * (w as usize) * 4;
        for x in 0..w as usize {
            let s = src_row + x * 4;
            let d = dst_row + x * 4;
            dib[d] = raw[s + 2];     // B
            dib[d + 1] = raw[s + 1]; // G
            dib[d + 2] = raw[s];     // R
            dib[d + 3] = raw[s + 3]; // A
        }
    }
    begin_own_write();
    let ok = unsafe {
        if OpenClipboard(None).is_err() {
            end_own_write();
            return false;
        }
        let put = |fmt: u32, bytes: &[u8]| -> bool {
            let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) else { return false };
            let p = GlobalLock(g) as *mut u8;
            if p.is_null() {
                return false;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            let _ = GlobalUnlock(g);
            SetClipboardData(fmt, Some(HANDLE(g.0))).is_ok()
        };
        let ok = EmptyClipboard().is_ok() && {
            let dib_ok = put(CF_DIB, &dib);
            let png_fmt = RegisterClipboardFormatW(w!("PNG"));
            let png_ok = png_fmt != 0 && put(png_fmt, png);
            dib_ok || png_ok
        };
        let _ = CloseClipboard();
        ok
    };
    end_own_write();
    ok
}
