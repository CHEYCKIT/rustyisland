use std::time::{Duration, Instant};

const CHECK: Duration = Duration::from_millis(500);
const FALLBACK: Duration = Duration::from_secs(60);

/// Full WinRT reads can cause heavy writes in WpnUserService (#25).
/// Wait for events when subscribed. Otherwise check only the stored IDs.
pub(super) struct Schedule {
    subscribed: bool,
    next: Option<Instant>,
    last_success: Option<Instant>,
    ids: Option<Vec<i64>>,
    retry: Duration,
}

impl Schedule {
    pub(super) fn new(subscribed: bool, now: Instant) -> Self {
        Self { subscribed, next: Some(now), last_success: None, ids: None, retry: Duration::ZERO }
    }

    pub(super) fn wait(&self, now: Instant) -> Option<Duration> {
        self.next.map(|at| at.saturating_duration_since(now))
    }

    pub(super) fn due(&mut self, now: Instant, refresh: bool, snapshot: impl FnOnce() -> Option<Vec<i64>>) -> bool {
        if self.retry != Duration::ZERO {
            // Commands still run during backoff, but events cannot bypass it.
            return self.next.is_some_and(|at| now >= at);
        }
        if self.subscribed {
            return self.last_success.is_none() || refresh;
        }
        if self.next.is_some_and(|at| now < at) {
            return false;
        }
        self.next = Some(now + CHECK);
        match snapshot() {
            Some(ids) => {
                // toast_ids returns sorted IDs. A pure dismissal cannot produce
                // a new peek. Remember removals without asking WinRT to rescan.
                let added = self.ids.as_ref().is_none_or(|old| {
                    old != &ids && ids.iter().any(|id| old.binary_search(id).is_err())
                });
                self.ids = Some(ids);
                added
            }
            // Keep the last good snapshot across transient SQLite errors.
            None => self.last_success.is_none_or(|last| now.duration_since(last) >= FALLBACK),
        }
    }

    pub(super) fn success(&mut self, now: Instant) {
        self.last_success = Some(now);
        self.retry = Duration::ZERO;
        self.next = (!self.subscribed).then_some(now + CHECK);
    }

    pub(super) fn failure(&mut self, now: Instant) {
        self.retry = (self.retry * 2).clamp(Duration::from_secs(1), FALLBACK);
        self.next = Some(now + self.retry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscribed_worker_sleeps_until_refresh() {
        let now = Instant::now();
        let mut s = Schedule::new(true, now);
        assert!(s.due(now, false, || unreachable!()));
        s.success(now);
        assert_eq!(s.wait(now), None);
        assert!(!s.due(now + FALLBACK, false, || unreachable!()));
        assert!(s.due(now + FALLBACK, true, || unreachable!()));
    }

    #[test]
    fn idle_fallback_skips_full_reads_but_detects_replacements() {
        let now = Instant::now();
        let mut s = Schedule::new(false, now);
        assert!(s.due(now, false, || Some(vec![1])));
        s.success(now);
        for i in 1..=600 {
            assert!(!s.due(now + CHECK * i, false, || Some(vec![1])));
        }
        assert!(s.due(now + CHECK * 601, false, || Some(vec![2])));
    }

    #[test]
    fn dismissals_update_the_snapshot_without_a_full_read() {
        let now = Instant::now();
        let mut s = Schedule::new(false, now);
        assert!(s.due(now, false, || Some(vec![1, 2, 3])));
        s.success(now);
        assert!(!s.due(now + CHECK, false, || Some(vec![1, 3])));
        assert!(!s.due(now + CHECK * 2, false, || Some(vec![])));
        assert!(s.due(now + CHECK * 3, false, || Some(vec![2])));
    }

    #[test]
    fn transient_failure_preserves_ids_and_missing_database_limits_reads() {
        let now = Instant::now();
        let mut s = Schedule::new(false, now);
        assert!(s.due(now, false, || Some(vec![])));
        s.success(now);
        assert!(!s.due(now + CHECK, false, || None));
        assert!(!s.due(now + CHECK * 2, false, || Some(vec![])));
        assert!(s.due(now + FALLBACK, false, || None));
        s.success(now + FALLBACK);
        assert!(!s.due(now + FALLBACK + CHECK, false, || None));
    }

    #[test]
    fn failed_seed_backs_off_even_with_events_and_resets_on_success() {
        for subscribed in [true, false] {
            let mut now = Instant::now();
            let mut s = Schedule::new(subscribed, now);
            assert!(s.due(now, false, || Some(vec![])));
            for secs in [1, 2, 4, 8, 16, 32, 60, 60] {
                s.failure(now);
                let delay = Duration::from_secs(secs);
                assert_eq!(s.wait(now), Some(delay));
                assert!(!s.due(now + CHECK, true, || unreachable!()));
                now += delay;
                assert!(s.due(now, false, || unreachable!()));
            }
            s.success(now);
            s.failure(now);
            assert_eq!(s.wait(now), Some(Duration::from_secs(1)));
        }
    }
}
