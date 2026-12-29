//! The notification feed shown in the island: Windows toasts, newest first. Pure; the app crate reads Windows'
//! notification listener and calls [`Feed::push`].

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};

/// The island's own notifications (a finished timer) take ids counting down from the top, so they never
/// meet Windows' ids, which count up from the bottom.
const OWN_ID_FLOOR: u32 = u32::MAX - 1_000_000;

/// A fresh id for a notification the island posts itself. Fresh each time, so every one peeks.
pub fn own_id() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(u32::MAX);
    NEXT.fetch_sub(1, Ordering::Relaxed)
}

/// Whether the island posted it: Windows knows nothing about it, and a focus session does not hold it.
pub fn is_own(id: u32) -> bool {
    id > OWN_ID_FLOOR
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notif {
    /// Windows' notification id (stable for one toast; an update of the same toast reuses it).
    pub id: u32,
    /// Windows' AppUserModelID for activating the source app (empty if unavailable).
    pub aumid: String,
    pub app: String,
    pub title: String,
    pub body: String,
    /// Unix seconds.
    pub at: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Feed {
    items: VecDeque<Notif>,
    max: usize,
}

impl Feed {
    pub fn new(max: usize) -> Self {
        Feed { items: VecDeque::new(), max: max.max(1) }
    }

    pub fn items(&self) -> impl Iterator<Item = &Notif> {
        self.items.iter()
    }

    pub fn get(&self, id: u32) -> Option<&Notif> {
        self.items.iter().find(|x| x.id == id)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn latest(&self) -> Option<&Notif> {
        self.items.front()
    }

    /// Adds a toast. Returns true when it is NEW (the island should peek); a toast whose id is already listed is updated in place
    /// and moved to the front without counting as new (a progress toast that rewrites itself must not make the island flash).
    pub fn push(&mut self, n: Notif) -> bool {
        if n.title.trim().is_empty() && n.body.trim().is_empty() {
            return false;
        }
        if let Some(i) = self.items.iter().position(|x| x.id == n.id) {
            self.items.remove(i);
            self.items.push_front(n);
            return false;
        }
        self.items.push_front(n);
        while self.items.len() > self.max {
            self.items.pop_back();
        }
        true
    }

    /// Windows removed the toast (the user dismissed it in the Action Center, or the app took it back).
    pub fn remove(&mut self, id: u32) -> bool {
        let before = self.items.len();
        self.items.retain(|x| x.id != id);
        self.items.len() != before
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

/// The age bucket for an already-received notification or clipboard entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelativeAge {
    Now,
    Minutes(u64),
    Hours(u64),
    Yesterday,
    Days(u64),
}

/// Keep the existing time thresholds separate from their localized presentation.
pub fn relative_age(now: u64, at: u64) -> RelativeAge {
    let s = now.saturating_sub(at);
    match s {
        0..=44 => RelativeAge::Now,
        45..=3599 => RelativeAge::Minutes((s + 30) / 60),
        3600..=86_399 => RelativeAge::Hours(s / 3600),
        86_400..=172_799 => RelativeAge::Yesterday,
        _ => RelativeAge::Days(s / 86_400),
    }
}

/// The original English representation, retained for callers that do not have a catalog.
pub fn ago(now: u64, at: u64) -> String {
    match relative_age(now, at) {
        RelativeAge::Now => "now".into(),
        RelativeAge::Minutes(n) => format!("{n} min"),
        RelativeAge::Hours(n) => format!("{n} h"),
        RelativeAge::Yesterday => "yesterday".into(),
        RelativeAge::Days(n) => format!("{n} d"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(id: u32, title: &str) -> Notif {
        Notif { id, aumid: "App.Aumid".into(), app: "App".into(), title: title.into(), body: String::new(), at: 0 }
    }

    #[test]
    fn newest_first_and_new_ones_are_reported() {
        let mut f = Feed::new(10);
        assert!(f.push(n(1, "a")));
        assert!(f.push(n(2, "b")));
        assert_eq!(f.latest().unwrap().id, 2);
        assert_eq!(f.len(), 2);
    }

    #[test]
    fn an_updated_toast_is_not_new() {
        let mut f = Feed::new(10);
        f.push(n(1, "downloading 10%"));
        f.push(n(2, "other"));
        assert!(!f.push(n(1, "downloading 60%")));
        assert_eq!(f.len(), 2);
        assert_eq!(f.latest().unwrap().title, "downloading 60%");
    }

    #[test]
    fn empty_toasts_are_ignored() {
        let mut f = Feed::new(10);
        assert!(!f.push(n(1, "  ")));
        assert!(f.is_empty());
    }

    #[test]
    fn the_feed_is_capped_oldest_out() {
        let mut f = Feed::new(3);
        for i in 0..5 {
            f.push(n(i, "x"));
        }
        let ids: Vec<u32> = f.items().map(|x| x.id).collect();
        assert_eq!(ids, [4, 3, 2]);
    }

    #[test]
    fn remove_and_clear() {
        let mut f = Feed::new(10);
        f.push(n(1, "a"));
        f.push(n(2, "b"));
        assert_eq!(f.get(1).map(|x| x.aumid.as_str()), Some("App.Aumid"));
        assert!(f.remove(1));
        assert!(f.get(1).is_none());
        assert!(!f.remove(1));
        f.clear();
        assert!(f.is_empty());
    }

    #[test]
    fn age_buckets_keep_existing_thresholds_and_future_clamp() {
        assert_eq!(relative_age(0, 1), RelativeAge::Now);
        assert_eq!(relative_age(44, 0), RelativeAge::Now);
        assert_eq!(relative_age(45, 0), RelativeAge::Minutes(1));
        assert_eq!(relative_age(3599, 0), RelativeAge::Minutes(60));
        assert_eq!(relative_age(3600, 0), RelativeAge::Hours(1));
        assert_eq!(relative_age(86399, 0), RelativeAge::Hours(23));
        assert_eq!(relative_age(86400, 0), RelativeAge::Yesterday);
        assert_eq!(relative_age(172799, 0), RelativeAge::Yesterday);
        assert_eq!(relative_age(172800, 0), RelativeAge::Days(2));
    }

    #[test]
    fn ago_reads_naturally() {
        assert_eq!(ago(100, 100), "now");
        assert_eq!(ago(200, 100), "2 min");
        assert_eq!(ago(100 + 7200, 100), "2 h");
        assert_eq!(ago(100 + 90_000, 100), "yesterday");
        assert_eq!(ago(100 + 5 * 86_400, 100), "5 d");
        assert_eq!(ago(5, 100), "now");
    }

    #[test]
    fn each_own_notification_peeks_and_none_passes_for_a_windows_one() {
        let (a, b) = (own_id(), own_id());
        assert_ne!(a, b);
        assert!(is_own(a) && is_own(b));
        assert!(!is_own(1) && !is_own(250_000));
    }
}
