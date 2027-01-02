//! Pictures from Windows (a cover, an app's logo or icon) as plain pixel data the view can turn into GPUI images.

use std::sync::Arc;

use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};

/// BGRA, premultiplied alpha not applied (GPUI takes straight BGRA like the rest of its images).
#[derive(Debug)]
pub struct Raw {
    pub w: u32,
    pub h: u32,
    pub bgra: Vec<u8>,
}

/// All the bytes behind a stream reference (the file a thumbnail is).
pub fn read_stream<T: windows::core::Interface>(r: &T) -> Option<Vec<u8>> {
    let r: IRandomAccessStreamReference = r.cast().ok()?;
    let stream = r.OpenReadAsync().ok()?.join().ok()?;
    let size = stream.Size().ok()? as u32;
    if size == 0 || size > 16 * 1024 * 1024 {
        return None;
    }
    let input = stream.GetInputStreamAt(0).ok()?;
    let reader = DataReader::CreateDataReader(&input).ok()?;
    reader.LoadAsync(size).ok()?.join().ok()?;
    let mut buf = vec![0u8; size as usize];
    reader.ReadBytes(&mut buf).ok()?;
    Some(buf)
}

fn to_raw(img: image::DynamicImage) -> Raw {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut bgra = rgba.into_raw();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    Raw { w, h, bgra }
}

/// Scales an already-decoded image to at most `max` px on a side and converts it to straight BGRA.
pub fn from_dynamic(img: image::DynamicImage, max: u32) -> Arc<Raw> {
    let img = if img.width() > max || img.height() > max { img.thumbnail(max, max) } else { img };
    Arc::new(to_raw(img))
}

/// A picture file (PNG, JPEG, GIF, ...) as pixels, no bigger than `max` px on a side.
pub fn decode(bytes: &[u8], max: u32) -> Option<Arc<Raw>> {
    let img = image::load_from_memory(bytes).ok()?;
    Some(from_dynamic(img, max))
}

/// Decodes album artwork once to produce the cover (<= 256 px), soft blur wash (64 px),
/// and luminous seekbar accent RGB.
pub fn decode_cover(bytes: &[u8]) -> (Option<Arc<Raw>>, Option<Arc<Raw>>, Option<u32>) {
    let Ok(img) = image::load_from_memory(bytes) else {
        return (None, None, None);
    };
    let base = if img.width() > 256 || img.height() > 256 { img.thumbnail(256, 256) } else { img };
    let small64 = base.thumbnail(64, 64).to_rgba8();
    let blurred = image::imageops::blur(&small64, 5.0);
    let blur = Arc::new(to_raw(image::DynamicImage::ImageRgba8(blurred)));
    let small32 = base.thumbnail(32, 32).to_rgba8();
    let (w, h) = small32.dimensions();
    let accent = island_core::color::accent_from_rgba(w, h, small32.as_raw());
    let cover = Arc::new(to_raw(base));
    (Some(cover), Some(blur), accent)
}

/// An app or website icon with its empty border cut to a small, equal one, at most `max` px on a side.
pub fn trim_icon(raw: Arc<Raw>, max: u32) -> Arc<Raw> {
    let Some((side, px)) = island_core::icon::normalize(&raw.bgra, raw.w, raw.h) else { return raw };
    match image::RgbaImage::from_raw(side, side, px) {
        // the channels stay in BGRA order through the resize
        Some(buf) if side > max => {
            let small = image::imageops::resize(&buf, max, max, image::imageops::FilterType::Lanczos3);
            Arc::new(Raw { w: max, h: max, bgra: small.into_raw() })
        }
        Some(buf) => Arc::new(Raw { w: side, h: side, bgra: buf.into_raw() }),
        None => raw,
    }
}

/// True when an icon image has non-empty dimensions and at least one visible pixel.
pub fn has_visible_pixels(raw: &Raw) -> bool {
    raw.w > 0 && raw.h > 0 && raw.bgra.chunks_exact(4).any(|px| px[3] > 16)
}
