//! Temporary file drop shelf (NotchPixel-style): hold files and folders dropped onto the island
//! so you can drag them back out, copy them, or open them later (#44). Pure; the app crate inspects
//! paths on disk and handles shell icons and OLE drag-and-drop.

use std::path::{Path, PathBuf};

/// Maximum number of entries retained in the shelf.
pub const MAX_ITEMS: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShelfItem {
    pub id: u64,
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Shelf {
    items: Vec<ShelfItem>,
    next_id: u64,
}

impl Shelf {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a file or folder to the front of the shelf, moving an existing case-insensitive match
    /// to the front instead of duplicating it. Drops the oldest item when exceeding [`MAX_ITEMS`].
    pub fn add(&mut self, path: PathBuf, is_dir: bool, size: u64) -> Option<u64> {
        let key = path.to_string_lossy().to_lowercase();
        if key.trim().is_empty() {
            return None;
        }
        if let Some(pos) = self.items.iter().position(|it| it.path.to_string_lossy().to_lowercase() == key) {
            let mut existing = self.items.remove(pos);
            existing.is_dir = is_dir;
            existing.size = size;
            let id = existing.id;
            self.items.insert(0, existing);
            return Some(id);
        }
        let name = display_name(&path);
        self.next_id += 1;
        let id = self.next_id;
        self.items.insert(0, ShelfItem { id, path, name, is_dir, size });
        if self.items.len() > MAX_ITEMS {
            self.items.truncate(MAX_ITEMS);
        }
        Some(id)
    }

    pub fn remove(&mut self, id: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|it| it.id != id);
        self.items.len() != before
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn items(&self) -> &[ShelfItem] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn paths(&self) -> Vec<PathBuf> {
        self.items.iter().map(|it| it.path.clone()).collect()
    }
}

fn display_name(path: &Path) -> String {
    if let Some(n) = path.file_name().and_then(|s| s.to_str()).filter(|s| !s.is_empty()) {
        return n.to_string();
    }
    let full = path.to_string_lossy();
    full.rsplit(['\\', '/']).find(|s| !s.is_empty()).unwrap_or(full.as_ref()).to_string()
}

/// Human-readable file size (`B`, `KB`, `MB`, `GB`).
pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_deduplicates_moves_to_front_and_caps() {
        let mut s = Shelf::new();
        let a = s.add(PathBuf::from(r"C:\Temp\report.pdf"), false, 2048).unwrap();
        let b = s.add(PathBuf::from(r"C:\Temp\Notes"), true, 0).unwrap();
        assert_eq!(s.items()[0].id, b);
        assert_eq!(s.items()[1].id, a);
        assert_eq!(s.items()[1].name, "report.pdf");

        // Case-insensitive re-add moves existing item to front with updated size
        let a2 = s.add(PathBuf::from(r"c:\temp\REPORT.PDF"), false, 4096).unwrap();
        assert_eq!(a2, a);
        assert_eq!(s.len(), 2);
        assert_eq!(s.items()[0].id, a);
        assert_eq!(s.items()[0].size, 4096);

        assert!(s.remove(b));
        assert!(!s.remove(b));
        assert_eq!(s.len(), 1);

        for i in 0..30 {
            s.add(PathBuf::from(format!(r"C:\Temp\file_{i}.txt")), false, i as u64);
        }
        assert_eq!(s.len(), MAX_ITEMS);
        s.clear();
        assert!(s.is_empty());
    }

    #[test]
    fn format_size_scales_units() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(2048), "2 KB");
        assert_eq!(format_size(3 * 1024 * 1024 + 512 * 1024), "3.5 MB");
        assert_eq!(format_size(2 * 1024 * 1024 * 1024), "2.0 GB");
    }
}
