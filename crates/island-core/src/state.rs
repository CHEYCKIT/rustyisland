//! What the island is doing: closed, peeking at a new notification, or open; and when it changes. Pure: time is passed in
//! (seconds on any steady clock), nothing sleeps, so the hover rules are tested to the millisecond.
//!
//! The app calls the input methods when something happens, asks [`Island::next_deadline`] when to call [`Island::tick`]
//! again (so nothing runs while nothing is due), and reads [`Island::target`] to move the shape.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Music,
    Notifications,
    Clipboard,
    /// The gear: the island's own settings. Always available.
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Closed,
    /// Closed, widened for a moment to show a new notification.
    Peek,
    Open,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timing {
    pub open_on_hover: bool,
    pub hover_delay: f64,
    pub close_delay: f64,
    pub peek_secs: f64,
    pub hide_on_fullscreen: bool,
    /// Also hide while a window is maximized (it covers the work area, the notch sits over its title bar).
    pub hide_on_maximized: bool,
}

impl Default for Timing {
    fn default() -> Self {
        Timing { open_on_hover: true, hover_delay: 0.18, close_delay: 0.35, peek_secs: 5.0, hide_on_fullscreen: true, hide_on_maximized: false }
    }
}

/// What the view should show right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    /// False while a full-screen program covers the screen: the island is off screen.
    pub visible: bool,
    pub open: bool,
    pub peek: bool,
}

#[derive(Clone, Debug)]
pub struct Island {
    pub timing: Timing,
    mode: Mode,
    tab: Tab,
    fullscreen: bool,
    maximized: bool,
    pinned: bool,
    pointer_inside: bool,
    /// Shown on purpose while hidden: the pointer is on the wake strip, so the island answers it.
    revealed: bool,
    hover_since: Option<f64>,
    leave_since: Option<f64>,
    peek_until: Option<f64>,
}

impl Island {
    pub fn new(timing: Timing) -> Self {
        Island {
            timing,
            mode: Mode::Closed,
            tab: Tab::Music,
            fullscreen: false,
            maximized: false,
            pinned: false,
            pointer_inside: false,
            revealed: false,
            hover_since: None,
            leave_since: None,
            peek_until: None,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn tab(&self) -> Tab {
        self.tab
    }

    pub fn pinned(&self) -> bool {
        self.pinned
    }

    /// Hidden by a full-screen program or a maximized window (the user's switches), whatever the pointer is doing.
    pub fn hidden(&self) -> bool {
        (self.fullscreen && self.timing.hide_on_fullscreen) || (self.maximized && self.timing.hide_on_maximized)
    }

    /// Shown: nothing hides it, the pointer revealed it on the wake strip, or it is pinned (the pin beats a full-screen program).
    pub fn visible(&self) -> bool {
        self.pinned || self.revealed || !self.hidden()
    }

    pub fn target(&self) -> Target {
        Target { visible: self.visible(), open: self.mode == Mode::Open, peek: self.mode == Mode::Peek }
    }

    /// The pointer moved onto (`true`) or off (`false`) the island: the wake strip while closed, the whole shape while open.
    /// Only the change matters; calling it again with the same value does nothing. While hidden, the wake strip still counts:
    /// reaching the top edge reveals the island (it hides again when the pointer leaves).
    pub fn pointer(&mut self, now: f64, inside: bool) {
        if inside == self.pointer_inside {
            return;
        }
        self.pointer_inside = inside;
        if inside {
            self.leave_since = None;
            if self.hidden() {
                self.revealed = true;
            }
            if self.visible() && self.mode != Mode::Open && self.timing.open_on_hover {
                self.hover_since = Some(now);
                self.tick(now);
            }
        } else {
            self.revealed = false;
            self.hover_since = None;
            if self.mode == Mode::Open && !self.pinned && self.visible() {
                self.leave_since = Some(now);
            }
            // hidden again: nothing is due any more, so the close does not wait for the grace period
            if !self.visible() {
                self.close();
            }
        }
    }

    /// A click on the closed or peeking island opens it at once.
    pub fn click(&mut self, _now: f64) {
        if self.visible() && self.mode != Mode::Open {
            self.open();
        }
    }

    /// Escape, the close button, a click elsewhere.
    pub fn close(&mut self) {
        self.mode = Mode::Closed;
        self.pinned = false;
        self.hover_since = None;
        self.leave_since = None;
        self.peek_until = None;
    }

    /// The pin keeps the island open while the pointer is away (to copy several clipboard entries, say).
    pub fn toggle_pin(&mut self, now: f64) {
        if self.mode != Mode::Open {
            return;
        }
        self.pinned = !self.pinned;
        self.leave_since = if !self.pinned && !self.pointer_inside { Some(now) } else { None };
        // unpinned into a hidden state (full screen, maximized): nothing is due any more
        if !self.visible() {
            self.close();
        }
    }

    pub fn select_tab(&mut self, tab: Tab) {
        self.tab = tab;
    }

    /// Keeps the selected tab among those switched on (a tab turned off in Settings while selected).
    pub fn set_available(&mut self, tabs: &[Tab]) {
        if let Some(first) = tabs.first() {
            if !tabs.contains(&self.tab) {
                self.tab = *first;
            }
        }
    }

    /// The pointer is on the wake strip while hidden: the island is answering it (shown as the strip growing).
    pub fn revealed(&self) -> bool {
        self.revealed
    }

    /// A program went full screen (or left it). A pinned island stays: the pin is the user's "show it anyway".
    pub fn fullscreen(&mut self, on: bool) {
        if self.fullscreen == on {
            return;
        }
        self.fullscreen = on;
        if self.hidden() && !self.pinned {
            self.revealed = false;
            self.close();
        }
    }

    /// A window on the island's monitor is maximized (or no longer is). Only hides it if `hide_on_maximized` is on.
    pub fn maximized(&mut self, on: bool) {
        if self.maximized == on {
            return;
        }
        self.maximized = on;
        if self.hidden() && !self.pinned {
            self.revealed = false;
            self.close();
        }
    }

    /// A new notification: a closed island peeks at it; an open one just keeps showing (its list grows).
    pub fn notification(&mut self, now: f64) {
        if !self.visible() {
            return;
        }
        match self.mode {
            Mode::Closed | Mode::Peek => {
                self.mode = Mode::Peek;
                self.peek_until = Some(now + self.timing.peek_secs);
            }
            Mode::Open => {}
        }
    }

    fn open(&mut self) {
        // opened from a peek: the notification that was shown is the tab to land on
        if self.mode == Mode::Peek {
            self.tab = Tab::Notifications;
        }
        self.mode = Mode::Open;
        self.hover_since = None;
        self.peek_until = None;
        self.leave_since = None;
    }

    /// Does what is due at `now`.
    pub fn tick(&mut self, now: f64) {
        if !self.visible() {
            return;
        }
        if let Some(t) = self.hover_since {
            if self.mode != Mode::Open && now >= t + self.timing.hover_delay {
                self.open();
            }
        }
        if let Some(t) = self.leave_since {
            if self.mode == Mode::Open && !self.pinned && now >= t + self.timing.close_delay {
                self.close();
            }
        }
        if let Some(t) = self.peek_until {
            // a pointer resting on a peek keeps it up (and is about to open it)
            if self.mode == Mode::Peek && now >= t && !self.pointer_inside {
                self.mode = Mode::Closed;
                self.peek_until = None;
            }
        }
    }

    /// When `tick` next has something to do, or None when nothing is due (the app then sets no timer at all).
    pub fn next_deadline(&self) -> Option<f64> {
        if !self.visible() {
            return None;
        }
        let mut next: Option<f64> = None;
        let mut offer = |t: f64| next = Some(next.map_or(t, |n: f64| n.min(t)));
        if let (Some(t), true) = (self.hover_since, self.mode != Mode::Open) {
            offer(t + self.timing.hover_delay);
        }
        if let (Some(t), true) = (self.leave_since, self.mode == Mode::Open && !self.pinned) {
            offer(t + self.timing.close_delay);
        }
        if let (Some(t), true) = (self.peek_until, self.mode == Mode::Peek && !self.pointer_inside) {
            offer(t);
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn island() -> Island {
        Island::new(Timing::default())
    }

    #[test]
    fn hover_opens_after_the_delay_not_before() {
        let mut i = island();
        i.pointer(10.0, true);
        i.tick(10.1);
        assert_eq!(i.mode(), Mode::Closed);
        assert_eq!(i.next_deadline(), Some(10.18));
        i.tick(10.18);
        assert_eq!(i.mode(), Mode::Open);
        assert_eq!(i.next_deadline(), None);
    }

    #[test]
    fn a_pointer_that_only_crosses_does_not_open() {
        let mut i = island();
        i.pointer(0.0, true);
        i.pointer(0.05, false);
        i.tick(1.0);
        assert_eq!(i.mode(), Mode::Closed);
        assert_eq!(i.next_deadline(), None);
    }

    #[test]
    fn zero_delay_opens_at_once() {
        let mut i = Island::new(Timing { hover_delay: 0.0, ..Timing::default() });
        i.pointer(3.0, true);
        assert_eq!(i.mode(), Mode::Open);
    }

    #[test]
    fn hover_off_means_click_only() {
        let mut i = Island::new(Timing { open_on_hover: false, ..Timing::default() });
        i.pointer(0.0, true);
        i.tick(5.0);
        assert_eq!(i.mode(), Mode::Closed);
        i.click(5.0);
        assert_eq!(i.mode(), Mode::Open);
    }

    #[test]
    fn leaving_closes_after_the_grace_period_and_coming_back_cancels() {
        let mut i = island();
        i.click(0.0);
        i.pointer(0.0, true);
        i.pointer(1.0, false);
        i.tick(1.2);
        assert_eq!(i.mode(), Mode::Open);
        i.pointer(1.25, true);
        i.tick(2.0);
        assert_eq!(i.mode(), Mode::Open, "coming back cancels the close");
        i.pointer(3.0, false);
        i.tick(3.35);
        assert_eq!(i.mode(), Mode::Closed);
    }

    #[test]
    fn pinned_stays_open_until_unpinned_with_the_pointer_away() {
        let mut i = island();
        i.click(0.0);
        i.pointer(0.0, true);
        i.toggle_pin(0.5);
        i.pointer(1.0, false);
        i.tick(60.0);
        assert_eq!(i.mode(), Mode::Open);
        assert_eq!(i.next_deadline(), None);
        i.toggle_pin(61.0);
        i.tick(61.4);
        assert_eq!(i.mode(), Mode::Closed);
    }

    #[test]
    fn notification_peeks_then_goes_back() {
        let mut i = island();
        i.notification(100.0);
        assert_eq!(i.mode(), Mode::Peek);
        assert_eq!(i.next_deadline(), Some(105.0));
        i.tick(104.9);
        assert_eq!(i.mode(), Mode::Peek);
        i.tick(105.0);
        assert_eq!(i.mode(), Mode::Closed);
    }

    #[test]
    fn a_second_notification_extends_the_peek() {
        let mut i = island();
        i.notification(0.0);
        i.notification(3.0);
        i.tick(5.5);
        assert_eq!(i.mode(), Mode::Peek);
        i.tick(8.0);
        assert_eq!(i.mode(), Mode::Closed);
    }

    #[test]
    fn pointer_on_a_peek_keeps_it_and_opens_on_the_notifications_tab() {
        let mut i = island();
        i.select_tab(Tab::Clipboard);
        i.notification(0.0);
        i.pointer(4.0, true);
        i.tick(9.0);
        assert_ne!(i.mode(), Mode::Closed, "a resting pointer keeps the peek up");
        assert_eq!(i.mode(), Mode::Open);
        assert_eq!(i.tab(), Tab::Notifications);
    }

    #[test]
    fn notification_while_open_changes_nothing() {
        let mut i = island();
        i.click(0.0);
        i.select_tab(Tab::Clipboard);
        i.notification(1.0);
        assert_eq!((i.mode(), i.tab()), (Mode::Open, Tab::Clipboard));
    }

    #[test]
    fn full_screen_hides_and_closes_and_back_restores() {
        let mut i = island();
        i.click(0.0);
        i.fullscreen(true);
        assert!(!i.visible());
        assert_eq!(i.mode(), Mode::Closed);
        i.fullscreen(false);
        assert!(i.visible());
    }

    #[test]
    fn the_wake_strip_reveals_a_hidden_island_and_leaving_hides_it_again() {
        let mut i = Island::new(Timing { hide_on_maximized: true, ..Timing::default() });
        i.maximized(true);
        assert!(!i.visible());
        i.pointer(1.0, true);
        assert!(i.visible(), "the pointer on the wake strip reveals it");
        i.tick(1.2);
        assert_eq!(i.mode(), Mode::Open, "and the usual hover delay opens it");
        i.pointer(3.0, false);
        assert!(!i.visible());
        assert_eq!(i.mode(), Mode::Closed, "leaving closes it at once: nothing is due while hidden");
        i.maximized(false);
        assert!(i.visible());
    }

    #[test]
    fn hidden_without_the_pointer_still_ignores_everything() {
        let mut i = Island::new(Timing { hide_on_fullscreen: true, ..Timing::default() });
        i.fullscreen(true);
        i.notification(1.0);
        i.tick(10.0);
        assert_eq!(i.mode(), Mode::Closed);
        assert!(!i.visible());
        assert_eq!(i.next_deadline(), None);
    }

    #[test]
    fn the_pin_beats_a_full_screen_program() {
        let mut i = island();
        i.click(0.0);
        i.pointer(0.0, true);
        i.toggle_pin(0.5);
        i.fullscreen(true);
        assert!(i.visible(), "pinned stays on top of the full-screen program");
        assert_eq!(i.mode(), Mode::Open);
        assert!(i.pinned());
        i.toggle_pin(1.0);
        assert!(!i.visible(), "unpinned while still hidden: it goes away at once");
    }

    #[test]
    fn maximized_hides_only_when_asked_to() {
        let mut i = island();
        i.maximized(true);
        assert!(i.visible(), "off by default: a maximized window leaves the island alone");
        let mut i = Island::new(Timing { hide_on_maximized: true, ..Timing::default() });
        i.click(0.0);
        i.maximized(true);
        assert!(!i.visible());
        assert_eq!(i.mode(), Mode::Closed);
        i.maximized(false);
        assert!(i.visible());
    }

    #[test]
    fn full_screen_is_ignored_when_the_setting_is_off() {
        let mut i = Island::new(Timing { hide_on_fullscreen: false, ..Timing::default() });
        i.fullscreen(true);
        assert!(i.visible());
    }

    #[test]
    fn deadline_is_the_earliest_of_several() {
        let mut i = island();
        i.notification(0.0); // peek until 5
        i.pointer(1.0, true); // hover until 1.18
        assert_eq!(i.next_deadline(), Some(1.18));
    }

    #[test]
    fn selected_tab_follows_the_switches() {
        let mut i = island();
        i.select_tab(Tab::Clipboard);
        i.set_available(&[Tab::Music, Tab::Notifications]);
        assert_eq!(i.tab(), Tab::Music);
        i.set_available(&[]);
        assert_eq!(i.tab(), Tab::Music);
    }

    #[test]
    fn repeated_pointer_state_is_a_no_op() {
        let mut i = island();
        i.pointer(0.0, true);
        i.pointer(0.1, true);
        assert_eq!(i.next_deadline(), Some(0.18), "the rest started at the first move in");
    }
}
