//! Pure countdown timer state machine (no OS or GPUI dependencies).

pub const PRESETS_SECS: [u64; 5] = [60, 300, 600, 900, 1500];
const MIN_SECS: u64 = 10;
const MAX_SECS: u64 = 35_999;

/// Lengths offered by the Focus view: one uninterrupted stretch, no break rounds.
pub const FOCUS_PRESETS_SECS: [u64; 5] = [900, 1500, 2700, 3600, 5400];
const FOCUS_DEFAULT_SECS: u64 = 1500;
const FOCUS_MIN_SECS: u64 = 300;
const FOCUS_MAX_SECS: u64 = 4 * 3600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerPhase {
    Idle,
    Running,
    Paused,
    Finished,
}

#[derive(Clone, Debug)]
pub struct Timer {
    selected_secs: u64,
    total_secs: f64,
    end_at: f64,
    paused_remaining: f64,
    finished_at: f64,
    phase: TimerPhase,
}

impl Default for Timer {
    fn default() -> Self {
        Self::new()
    }
}

impl Timer {
    pub fn new() -> Self {
        Self {
            selected_secs: 300,
            total_secs: 300.0,
            end_at: 0.0,
            paused_remaining: 300.0,
            finished_at: 0.0,
            phase: TimerPhase::Idle,
        }
    }

    /// A countdown for a focus session, 25 minutes until another length is picked.
    pub fn focus() -> Self {
        let mut t = Self::new();
        t.set_preset(FOCUS_DEFAULT_SECS);
        t
    }

    /// Changes the length of a focus session that is not under way (5 minutes to 4 hours).
    pub fn step_focus(&mut self, delta_secs: i64) {
        if matches!(self.phase, TimerPhase::Idle | TimerPhase::Finished) {
            let next = (self.selected_secs as i64 + delta_secs).clamp(FOCUS_MIN_SECS as i64, FOCUS_MAX_SECS as i64);
            self.set_preset(next as u64);
        }
    }

    pub fn phase(&self) -> TimerPhase {
        self.phase
    }

    pub fn selected_secs(&self) -> u64 {
        self.selected_secs
    }

    pub fn set_preset(&mut self, secs: u64) {
        let clamped = secs.clamp(MIN_SECS, MAX_SECS);
        self.selected_secs = clamped;
        self.total_secs = clamped as f64;
        self.paused_remaining = clamped as f64;
        self.phase = TimerPhase::Idle;
    }

    pub fn adjust(&mut self, now: f64, delta_secs: i64) {
        match self.phase {
            TimerPhase::Idle | TimerPhase::Finished => {
                let next = (self.selected_secs as i64 + delta_secs).clamp(MIN_SECS as i64, MAX_SECS as i64) as u64;
                self.selected_secs = next;
                self.total_secs = next as f64;
                self.paused_remaining = next as f64;
                self.phase = TimerPhase::Idle;
            }
            TimerPhase::Running => {
                let rem = (self.end_at - now).max(0.0);
                let next = (rem + delta_secs as f64).clamp(MIN_SECS as f64, MAX_SECS as f64);
                self.end_at = now + next;
                self.total_secs = self.total_secs.max(next);
            }
            TimerPhase::Paused => {
                let next = (self.paused_remaining + delta_secs as f64).clamp(MIN_SECS as f64, MAX_SECS as f64);
                self.paused_remaining = next;
                self.total_secs = self.total_secs.max(next);
            }
        }
    }

    pub fn start(&mut self, now: f64) {
        match self.phase {
            TimerPhase::Idle | TimerPhase::Finished => {
                self.total_secs = self.selected_secs as f64;
                self.end_at = now + self.total_secs;
                self.phase = TimerPhase::Running;
            }
            TimerPhase::Paused => {
                self.end_at = now + self.paused_remaining.max(0.1);
                self.phase = TimerPhase::Running;
            }
            TimerPhase::Running => {}
        }
    }

    pub fn pause(&mut self, now: f64) {
        if self.phase == TimerPhase::Running {
            self.paused_remaining = (self.end_at - now).max(0.0);
            self.phase = TimerPhase::Paused;
        }
    }

    pub fn toggle(&mut self, now: f64) {
        if self.phase == TimerPhase::Running {
            self.pause(now);
        } else {
            self.start(now);
        }
    }

    pub fn reset(&mut self) {
        self.total_secs = self.selected_secs as f64;
        self.paused_remaining = self.selected_secs as f64;
        self.end_at = 0.0;
        self.phase = TimerPhase::Idle;
    }

    pub fn dismiss(&mut self) {
        if self.phase == TimerPhase::Finished {
            self.reset();
        }
    }

    /// Advances timer state. Returns `true` exactly once when transitioning `Running -> Finished`.
    pub fn tick(&mut self, now: f64) -> bool {
        if self.phase == TimerPhase::Running && now >= self.end_at {
            self.phase = TimerPhase::Finished;
            self.finished_at = now;
            self.paused_remaining = 0.0;
            return true;
        }
        false
    }

    pub fn remaining(&self, now: f64) -> f64 {
        match self.phase {
            TimerPhase::Idle => self.selected_secs as f64,
            TimerPhase::Running => (self.end_at - now).max(0.0),
            TimerPhase::Paused => self.paused_remaining.max(0.0),
            TimerPhase::Finished => 0.0,
        }
    }

    pub fn progress(&self, now: f64) -> f32 {
        if self.total_secs <= 0.0 {
            return 0.0;
        }
        match self.phase {
            TimerPhase::Idle => 1.0,
            TimerPhase::Finished => 0.0,
            TimerPhase::Running | TimerPhase::Paused => (self.remaining(now) / self.total_secs).clamp(0.0, 1.0) as f32,
        }
    }

    pub fn finished_recently(&self, now: f64, secs: f64) -> bool {
        self.phase == TimerPhase::Finished && (now - self.finished_at) <= secs
    }
}

/// Formats a countdown duration as `MM:SS` or `H:MM:SS`. Uses `ceil()` while running so `0:01` shows until hitting `0`.
pub fn format_countdown(secs: f64, running: bool) -> String {
    let whole = if !secs.is_finite() || secs <= 0.0 {
        0
    } else if running {
        secs.ceil() as u64
    } else {
        secs.round() as u64
    };
    let h = whole / 3600;
    let m = (whole / 60) % 60;
    let s = whole % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_pause_resume_reset_and_finish_once() {
        let mut t = Timer::new();
        assert_eq!(t.phase(), TimerPhase::Idle);
        assert_eq!(t.selected_secs(), 300);

        t.set_preset(60);
        assert_eq!(t.remaining(0.0), 60.0);
        t.start(10.0);
        assert_eq!(t.phase(), TimerPhase::Running);
        assert!(!t.tick(39.9));
        assert!((t.remaining(40.0) - 30.0).abs() < 1e-6);
        assert!((t.progress(40.0) - 0.5).abs() < 1e-4);

        t.pause(40.0);
        assert_eq!(t.phase(), TimerPhase::Paused);
        assert!((t.remaining(99.0) - 30.0).abs() < 1e-6);

        t.toggle(100.0);
        assert_eq!(t.phase(), TimerPhase::Running);
        assert!(!t.tick(129.5));
        assert!(t.tick(130.0));
        assert!(!t.tick(131.0), "completion fires exactly once");
        assert_eq!(t.phase(), TimerPhase::Finished);
        assert!(t.finished_recently(134.0, 6.0));
        assert!(!t.finished_recently(137.0, 6.0));

        t.reset();
        assert_eq!(t.phase(), TimerPhase::Idle);
        assert_eq!(t.remaining(200.0), 60.0);
        assert_eq!(t.progress(200.0), 1.0);
    }

    #[test]
    fn adjust_clamps_idle_and_running() {
        let mut t = Timer::new();
        t.set_preset(60);
        t.adjust(0.0, -120);
        assert_eq!(t.selected_secs(), MIN_SECS);
        t.adjust(0.0, 50);
        assert_eq!(t.selected_secs(), 60);

        t.start(0.0);
        t.adjust(10.0, 60);
        assert!((t.remaining(10.0) - 110.0).abs() < 1e-6);
        assert!(t.progress(10.0) <= 1.0);
    }

    #[test]
    fn focus_length_steps_only_between_sessions() {
        let mut t = Timer::focus();
        assert_eq!(t.selected_secs(), 1500);
        t.step_focus(-3600);
        assert_eq!(t.selected_secs(), FOCUS_MIN_SECS);
        t.step_focus(100_000);
        assert_eq!(t.selected_secs(), FOCUS_MAX_SECS);

        t.set_preset(900);
        t.start(0.0);
        t.step_focus(300);
        assert_eq!(t.selected_secs(), 900, "a running session keeps its length");
        assert!(t.tick(900.0));
        t.step_focus(300);
        assert_eq!(t.selected_secs(), 1200);
        assert_eq!(t.phase(), TimerPhase::Idle);
    }

    #[test]
    fn format_countdown_uses_ceil_when_running() {
        assert_eq!(format_countdown(59.1, true), "01:00");
        assert_eq!(format_countdown(0.2, true), "00:01");
        assert_eq!(format_countdown(0.0, true), "00:00");
        assert_eq!(format_countdown(300.0, false), "05:00");
        assert_eq!(format_countdown(3661.0, false), "1:01:01");
    }
}
