//! The clipboard history: what was copied, newest first, with pins. Text only for now. Pure and tested; the app crate listens to
//! Windows and calls [`History::push`].
//!
//! Privacy rules live here so they cannot be forgotten by the caller: nothing blank, nothing huge, and the history is
//! memory-only unless the user turned persistence on.

use serde::{Deserialize, Serialize};

/// Anything longer is not "a clip" (a whole file pasted into an editor) and is not kept.
pub const MAX_BYTES: usize = 256 * 1024;
/// Maximum number of paths kept in a single file-drop clipboard entry.
pub const MAX_FILES: usize = 500;

fn is_false(v: &bool) -> bool {
    !*v
}

/// Metadata for a copied image or animated GIF entry; the actual image bytes live in the app layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageMeta {
    pub width: u32,
    pub height: u32,
    pub hash: u64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub gif: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: u64,
    pub text: String,
    /// Unix seconds of the last time it was copied.
    pub at: u64,
    pub pinned: bool,
    #[serde(default)]
    pub image: Option<ImageMeta>,
    /// Copied file/folder paths (`CF_HDROP`); empty for plain text and raw image entries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct History {
    entries: Vec<Entry>,
    next_id: u64,
}

impl History {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Adds a text copy. Returns whether the history changed. Copying the same text again moves it to the front (keeping its pin);
    /// beyond `max` entries the oldest unpinned ones go.
    pub fn push(&mut self, text: &str, at: u64, max: usize) -> bool {
        if text.trim().is_empty() || text.len() > MAX_BYTES {
            return false;
        }
        if let Some(i) = self.entries.iter().position(|e| e.image.is_none() && e.files.is_empty() && e.text == text) {
            let mut e = self.entries.remove(i);
            e.at = at;
            let unchanged = i == 0;
            self.entries.insert(0, e);
            return !unchanged;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.entries.insert(0, Entry { id, text: text.to_string(), at, pinned: false, image: None, files: Vec::new() });
        self.trim(max);
        true
    }

    /// Adds an image copy (deduplicated by `hash`). Returns `Some(id)` when the history changed (new or moved to front).
    pub fn push_image(&mut self, width: u32, height: u32, hash: u64, at: u64, max: usize) -> Option<u64> {
        self.push_media(width, height, hash, false, at, max)
    }

    /// Adds an animated GIF copy (deduplicated by `hash`). Returns `Some(id)` when the history changed (new or moved to front).
    pub fn push_gif(&mut self, width: u32, height: u32, hash: u64, at: u64, max: usize) -> Option<u64> {
        self.push_media(width, height, hash, true, at, max)
    }

    fn push_media(&mut self, width: u32, height: u32, hash: u64, gif: bool, at: u64, max: usize) -> Option<u64> {
        if width == 0 || height == 0 {
            return None;
        }
        if let Some(i) = self.entries.iter().position(|e| e.image.is_some_and(|m| m.hash == hash)) {
            let mut e = self.entries.remove(i);
            e.at = at;
            if let Some(m) = e.image.as_mut() {
                m.gif |= gif;
            }
            let id = e.id;
            self.entries.insert(0, e);
            return (i != 0).then_some(id);
        }
        let id = self.next_id;
        self.next_id += 1;
        let meta = ImageMeta { width, height, hash, gif };
        let label = if gif {
            format!("GIF {width}×{height}")
        } else {
            format!("Image {width}×{height}")
        };
        self.entries.insert(0, Entry { id, text: label, at, pinned: false, image: Some(meta), files: Vec::new() });
        self.trim(max);
        Some(id)
    }

    /// Adds a file/folder drop (`CF_HDROP`, single or multiple paths of any type). Returns `Some(id)` when the history changed.
    pub fn push_files(&mut self, paths: &[String], at: u64, max: usize) -> Option<u64> {
        let cleaned: Vec<String> = paths
            .iter()
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .take(MAX_FILES)
            .collect();
        if cleaned.is_empty() {
            return None;
        }
        if let Some(i) = self.entries.iter().position(|e| e.files == cleaned) {
            let mut e = self.entries.remove(i);
            e.at = at;
            let id = e.id;
            self.entries.insert(0, e);
            return (i != 0).then_some(id);
        }
        let id = self.next_id;
        self.next_id += 1;
        let first = file_display_name(&cleaned[0]);
        let label = if cleaned.len() == 1 {
            first
        } else {
            format!("{first} (+{})", cleaned.len() - 1)
        };
        self.entries.insert(0, Entry { id, text: label, at, pinned: false, image: None, files: cleaned });
        self.trim(max);
        Some(id)
    }

    /// Drops the oldest unpinned entries until at most `max` remain (pinned ones never go, so a history of only pins can exceed it).
    pub fn trim(&mut self, max: usize) {
        while self.entries.len() > max {
            match self.entries.iter().rposition(|e| !e.pinned) {
                Some(i) => {
                    self.entries.remove(i);
                }
                None => break,
            }
        }
    }

    pub fn toggle_pin(&mut self, id: u64) -> bool {
        match self.entries.iter_mut().find(|e| e.id == id) {
            Some(e) => {
                e.pinned = !e.pinned;
                true
            }
            None => false,
        }
    }

    /// Pin or unpin one entry outright; used to mirror an edit made on another window.
    pub fn set_pinned(&mut self, id: u64, pinned: bool) -> bool {
        match self.entries.iter_mut().find(|e| e.id == id) {
            Some(e) => {
                let changed = e.pinned != pinned;
                e.pinned = pinned;
                changed
            }
            None => false,
        }
    }

    pub fn remove(&mut self, id: u64) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.id != id);
        self.entries.len() != before
    }

    pub fn clear_unpinned(&mut self) {
        self.entries.retain(|e| e.pinned);
    }

    /// Drops every entry including pinned ones (used when the Clipboard tab is disabled).
    pub fn clear_all(&mut self) {
        self.entries.clear();
    }

    pub fn get(&self, id: u64) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// The entries to list: pinned first (in their order), then the rest newest first; filtered by `query` (case-insensitive,
    /// every word must appear).
    pub fn view(&self, query: &str) -> Vec<&Entry> {
        let words: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase()).collect();
        let hit = |e: &&Entry| {
            if words.is_empty() {
                return true;
            }
            let t = e.text.to_lowercase();
            words
                .iter()
                .all(|w| t.contains(w) || e.files.iter().any(|f| f.to_lowercase().contains(w)))
        };
        let mut out: Vec<&Entry> = self.entries.iter().filter(|e| e.pinned).filter(hit).collect();
        out.extend(self.entries.iter().filter(|e| !e.pinned).filter(hit));
        out
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// A file that cannot be read gives an empty history (and the caller logs it): never a crash at start-up.
    pub fn from_json(text: &str, max: usize) -> History {
        let mut h: History = serde_json::from_str(text).unwrap_or_default();
        h.next_id = h.entries.iter().map(|e| e.id + 1).max().unwrap_or(0).max(h.next_id);
        h.entries.retain(|e| {
            e.image.is_some()
                || !e.files.is_empty()
                || (!e.text.trim().is_empty() && e.text.len() <= MAX_BYTES)
        });
        h.trim(max);
        h
    }
}

fn file_display_name(path: &str) -> String {
    let trimmed = path.trim_end_matches(['\\', '/']);
    let name = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    if name.is_empty() { path.to_string() } else { name.to_string() }
}

/// One line for a list row: whitespace folded, cut at `max_chars` characters with an ellipsis.
pub fn preview(text: &str, max_chars: usize) -> String {
    let folded: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if folded.chars().count() <= max_chars {
        return folded;
    }
    let cut: String = folded.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_first_and_blank_is_refused() {
        let mut h = History::new();
        assert!(h.push("one", 1, 10));
        assert!(h.push("two", 2, 10));
        assert!(!h.push("   \n\t", 3, 10));
        assert!(!h.push("", 3, 10));
        let texts: Vec<&str> = h.entries().iter().map(|e| e.text.as_str()).collect();
        assert_eq!(texts, ["two", "one"]);
    }

    #[test]
    fn huge_text_is_not_kept() {
        let mut h = History::new();
        assert!(!h.push(&"x".repeat(MAX_BYTES + 1), 1, 10));
        assert!(h.push(&"x".repeat(MAX_BYTES), 1, 10));
    }

    #[test]
    fn copying_again_moves_to_front_and_keeps_the_pin() {
        let mut h = History::new();
        h.push("a", 1, 10);
        h.push("b", 2, 10);
        let a = h.entries()[1].id;
        h.toggle_pin(a);
        assert!(h.push("a", 3, 10));
        assert_eq!(h.entries()[0].text, "a");
        assert!(h.entries()[0].pinned);
        assert_eq!(h.entries()[0].at, 3);
        assert_eq!(h.len(), 2);
    }

    #[test]
    fn copying_the_front_entry_again_reports_no_change() {
        let mut h = History::new();
        h.push("a", 1, 10);
        assert!(!h.push("a", 2, 10));
    }

    #[test]
    fn cap_drops_the_oldest_unpinned_never_a_pin() {
        let mut h = History::new();
        h.push("keep", 0, 3);
        let id = h.entries()[0].id;
        h.toggle_pin(id);
        for (i, t) in ["a", "b", "c", "d"].iter().enumerate() {
            h.push(t, i as u64 + 1, 3);
        }
        assert_eq!(h.len(), 3);
        assert!(h.entries().iter().any(|e| e.text == "keep"));
        assert!(h.entries().iter().all(|e| e.text != "a" && e.text != "b"));
    }

    #[test]
    fn view_lists_pins_first_and_filters_by_every_word() {
        let mut h = History::new();
        h.push("Hello World", 1, 10);
        h.push("hello there", 2, 10);
        h.push("other", 3, 10);
        let id = h.entries().iter().find(|e| e.text == "Hello World").unwrap().id;
        h.toggle_pin(id);
        let all: Vec<&str> = h.view("").iter().map(|e| e.text.as_str()).collect();
        assert_eq!(all, ["Hello World", "other", "hello there"]);
        let q: Vec<&str> = h.view("HELLO wor").iter().map(|e| e.text.as_str()).collect();
        assert_eq!(q, ["Hello World"]);
    }

    #[test]
    fn clear_keeps_pins_and_remove_by_id() {
        let mut h = History::new();
        h.push("a", 1, 10);
        h.push("b", 2, 10);
        let b = h.entries()[0].id;
        h.toggle_pin(b);
        h.clear_unpinned();
        assert_eq!(h.len(), 1);
        assert!(h.remove(b));
        assert!(!h.remove(b));
        assert!(h.is_empty());
    }

    #[test]
    fn ids_are_not_reused_after_a_restart() {
        let mut h = History::new();
        h.push("a", 1, 10);
        h.push("b", 2, 10);
        let mut again = History::from_json(&h.to_json(), 10);
        again.push("c", 3, 10);
        let ids: std::collections::HashSet<u64> = again.entries().iter().map(|e| e.id).collect();
        assert_eq!(ids.len(), 3);
    }

    #[test]
    fn a_broken_file_is_an_empty_history() {
        assert!(History::from_json("{ not json", 10).is_empty());
        assert!(History::from_json("", 10).is_empty());
    }

    #[test]
    fn loading_applies_the_current_cap_and_drops_junk() {
        let json = r#"{"entries":[{"id":0,"text":"x","at":1,"pinned":false},{"id":1,"text":"  ","at":1,"pinned":false},{"id":2,"text":"y","at":1,"pinned":false}],"next_id":3}"#;
        let h = History::from_json(json, 1);
        assert_eq!(h.len(), 1);
    }

    #[test]
    fn preview_folds_whitespace_and_cuts_on_characters() {
        assert_eq!(preview("a\n  b\t c", 20), "a b c");
        assert_eq!(preview("héllo wörld, long text", 8), "héllo w…");
        assert_eq!(preview("short", 8), "short");
    }

    #[test]
    fn image_entries_dedup_pin_trim_and_round_trip() {
        let mut h = History::new();
        let id1 = h.push_image(800, 600, 0xdead_beef, 1, 2).expect("new image");
        assert_eq!(h.entries()[0].text, "Image 800×600");
        assert_eq!(h.entries()[0].image, Some(ImageMeta { width: 800, height: 600, hash: 0xdead_beef, gif: false }));
        assert_eq!(h.push_image(800, 600, 0xdead_beef, 2, 2), None, "same hash at front is a no-op");
        h.toggle_pin(id1);
        h.push("note", 3, 2);
        assert_eq!(h.push_image(800, 600, 0xdead_beef, 4, 2), Some(id1));
        assert!(h.entries()[0].pinned);
        assert_eq!(h.entries()[0].id, id1);
        // Searching finds image entries by dimension
        assert_eq!(h.view("800").len(), 1);
        // Trim drops unpinned text, never pinned image
        h.push_image(100, 100, 0x1234, 5, 2);
        assert_eq!(h.len(), 2);
        assert!(h.entries().iter().any(|e| e.id == id1));
        // JSON round-trip preserves image metadata
        let reloaded = History::from_json(&h.to_json(), 10);
        assert_eq!(reloaded.entries(), h.entries());
    }

    #[test]
    fn gif_entries_search_dedup_and_round_trip() {
        let mut h = History::new();
        let id = h.push_gif(640, 360, 0xfeed_face, 10, 5).expect("new gif");
        assert_eq!(h.entries()[0].text, "GIF 640×360");
        assert_eq!(h.entries()[0].image, Some(ImageMeta { width: 640, height: 360, hash: 0xfeed_face, gif: true }));
        assert_eq!(h.view("gif").len(), 1);
        assert_eq!(h.push_gif(640, 360, 0xfeed_face, 11, 5), None);
        let reloaded = History::from_json(&h.to_json(), 10);
        assert_eq!(reloaded.entries(), h.entries());
        assert!(reloaded.get(id).unwrap().image.unwrap().gif);
    }

    #[test]
    fn files_entries_dedup_search_clear_all_and_round_trip() {
        let mut h = History::new();
        let mp4 = vec![r"C:\Temp\HyperSnip\clip.mp4".to_string()];
        let id = h.push_files(&mp4, 1, 5).expect("new file");
        assert_eq!(h.entries()[0].text, "clip.mp4");
        assert_eq!(h.entries()[0].files, mp4);
        assert_eq!(h.push_files(&mp4, 2, 5), None, "same file at front is a no-op");
        let multi = vec![r"C:\dir\one.mp4".to_string(), r"C:	wo.pdf".to_string()];
        h.push_files(&multi, 3, 5).expect("multi files");
        assert_eq!(h.entries()[0].text, "one.mp4 (+1)");
        assert_eq!(h.view("pdf").len(), 1);
        assert_eq!(h.view("mp4").len(), 2);
        let reloaded = History::from_json(&h.to_json(), 10);
        assert_eq!(reloaded.entries(), h.entries());
        assert_eq!(reloaded.get(id).unwrap().files, mp4);

        h.toggle_pin(id);
        h.clear_all();
        assert!(h.is_empty());
    }
}
