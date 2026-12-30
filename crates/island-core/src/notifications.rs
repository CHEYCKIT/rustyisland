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

/// Relative-age bucket computed with the canonical time boundaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelativeAge {
    Now,
    Minutes(u64),
    Hours(u64),
    Yesterday,
    Days(u64),
}

/// Classifies `now.saturating_sub(at)` using the original relative-age boundaries so English and
/// localized formatting always transition at identical second thresholds.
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

/// Formats a relative age through `catalog`, falling back to English source strings when absent.
pub fn ago_in(now: u64, at: u64, catalog: &crate::i18n::Catalog) -> String {
    use crate::i18n::Arg;
    match relative_age(now, at) {
        RelativeAge::Now => catalog.tr("now").to_owned(),
        RelativeAge::Minutes(m) => {
            let n = m.to_string();
            catalog.tr_args("{} min", &[Arg::Pos(&n)]).into_owned()
        }
        RelativeAge::Hours(h) => {
            let n = h.to_string();
            catalog.tr_args("{} h", &[Arg::Pos(&n)]).into_owned()
        }
        RelativeAge::Yesterday => catalog.tr("yesterday").to_owned(),
        RelativeAge::Days(d) => {
            let n = d.to_string();
            catalog.tr_args("{} d", &[Arg::Pos(&n)]).into_owned()
        }
    }
}

/// "now", "3 min", "2 h", "yesterday", "5 d": how long ago, for a row's right edge.
pub fn ago(now: u64, at: u64) -> String {
    ago_in(now, at, &crate::i18n::Catalog::default())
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
    fn ago_reads_naturally() {
        assert_eq!(ago(100, 100), "now");
        assert_eq!(ago(200, 100), "2 min");
        assert_eq!(ago(100 + 7200, 100), "2 h");
        assert_eq!(ago(100 + 90_000, 100), "yesterday");
        assert_eq!(ago(100 + 5 * 86_400, 100), "5 d");
        assert_eq!(ago(5, 100), "now");
    }

    #[test]
    fn relative_age_boundaries_preserve_english_and_localize_korean_and_overrides() {
        let cases = [
            (0u64, "now", "지금"),
            (44, "now", "지금"),
            (45, "1 min", "1분 전"),
            (89, "1 min", "1분 전"),
            (90, "2 min", "2분 전"),
            (3599, "60 min", "60분 전"),
            (3600, "1 h", "1시간 전"),
            (86_399, "23 h", "23시간 전"),
            (86_400, "yesterday", "어제"),
            (172_799, "yesterday", "어제"),
            (172_800, "2 d", "2일 전"),
        ];
        let en = crate::i18n::Catalog::default();
        let ko = crate::i18n::builtin_for("ko-KR").unwrap();
        for (delta, expected_en, expected_ko) in cases {
            assert_eq!(ago(1000 + delta, 1000), expected_en, "delta={delta}");
            assert_eq!(ago_in(1000 + delta, 1000, &en), expected_en, "delta={delta}");
            assert_eq!(ago_in(1000 + delta, 1000, &ko), expected_ko, "delta={delta}");
        }

        let mut overridden = ko.clone();
        overridden.merge(crate::i18n::Catalog::from_toml(r#""now" = "방금"
"{} min" = "{}분""#).unwrap());
        assert_eq!(ago_in(1000, 1000, &overridden), "방금");
        assert_eq!(ago_in(1120, 1000, &overridden), "2분");
        assert_eq!(ago_in(1000 + 86_400, 1000, &overridden), "어제");
    }

    #[test]
    fn each_own_notification_peeks_and_none_passes_for_a_windows_one() {
        let (a, b) = (own_id(), own_id());
        assert_ne!(a, b);
        assert!(is_own(a) && is_own(b));
        assert!(!is_own(1) && !is_own(250_000));
    }
}
