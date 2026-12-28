//! What the island is doing: closed, peeking at a new notification, or open; and when it changes. Pure: time is passed in
//! (seconds on any steady clock), nothing sleeps, so the hover rules are tested to the millisecond.
//!
//! The app calls the input methods when something happens, asks [`Island::next_deadline`] when to call [`Island::tick`]
//! again (so nothing runs while nothing is due), and reads [`Island::target`] to move the shape.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Music,
    Calendar,
    Timer,
    Notifications,
    Clipboard,
    /// Temporary file drop shelf (NotchPixel-style).
    Shelf,
    /// Battery levels of connected devices.
    Devices,
    /// The gear: the island's own settings. Always available.
    Settings,
}

/// Wheel travel (in px; one standard 3-line mouse notch counts as this much) that steps by one tab.
pub const TAB_WHEEL_STEP: f32 = 120.0;

/// Accumulates scroll wheel travel (`dy > 0` up -> left / previous, `dy < 0` down -> right / next) and steps
/// by at most one tab per call once [`TAB_WHEEL_STEP`] is reached, so high-resolution wheels and touchpads feel crisp (#50).
pub fn wheel_step_tab(acc: &mut f32, tabs: &[Tab], current: Tab, dy: f32) -> Option<Tab> {
    if !dy.is_finite() || dy == 0.0 {
        return None;
    }
    if (*acc > 0.0 && dy < 0.0) || (*acc < 0.0 && dy > 0.0) {
        *acc = 0.0;
    }
    *acc += dy;
    if *acc >= TAB_WHEEL_STEP {
        *acc = (*acc - TAB_WHEEL_STEP).min(TAB_WHEEL_STEP - 0.01);
        let next = step_tab(tabs, current, false);
        if next.is_none() {
            *acc = 0.0;
        }
        return next;
    }
    if *acc <= -TAB_WHEEL_STEP {
        *acc = (*acc + TAB_WHEEL_STEP).max(-(TAB_WHEEL_STEP - 0.01));
        let next = step_tab(tabs, current, true);
        if next.is_none() {
            *acc = 0.0;
        }
        return next;
    }
    None
}

/// Steps left (`right = false`) or right (`right = true`) across the main tabs, stopping at the ends
/// and excluding `Tab::Settings` (#50).
pub fn step_tab(tabs: &[Tab], current: Tab, right: bool) -> Option<Tab> {
    let main: Vec<Tab> = tabs.iter().copied().filter(|&t| t != Tab::Settings).collect();
    if main.is_empty() {
        return None;
    }
    if let Some(i) = main.iter().position(|&t| t == current) {
        if right {
            (i + 1 < main.len()).then(|| main[i + 1])
        } else {
            (i > 0).then(|| main[i - 1])
        }
    } else if current == Tab::Settings {
        Some(if right { main[0] } else { main[main.len() - 1] })
    } else {
        None
    }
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
    /// Keep the closed island hidden until hovered on the top wake strip (or woken by a notification/OSD/flash).
    pub always_hide: bool,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            open_on_hover: true,
            hover_delay: 0.18,
            close_delay: 0.35,
            peek_secs: 5.0,
            hide_on_fullscreen: true,
            hide_on_maximized: false,
            always_hide: false,
        }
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
    /// A full-screen program took the foreground back while the pointer was on the island: it stays until the
    /// pointer leaves. Over a game, clicking the island closes the Start menu that let you reach it (#24).
    held: bool,
    maximized: bool,
    pinned: bool,
    /// Tucked into a tiny sliver at the top edge on right-click so the user can click behind it (#45).
    tucked: bool,
    pointer_inside: bool,
    /// Shown on purpose while hidden: the pointer reached the wake strip, so the island answers it.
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
            held: false,
            maximized: false,
            pinned: false,
            tucked: false,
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

    pub fn tucked(&self) -> bool {
        self.tucked
    }

    /// Tucks the closed/mini island into a thin ministrip on right-click (#45), or restores the normal
    /// mini island (`false`). Works even with `always_show` on or `hide_on_maximized` off; hover-to-open
    /// is disabled while tucked until right-clicked back.
    pub fn set_tucked(&mut self, on: bool) {
        if self.tucked == on {
            return;
        }
        self.tucked = on;
        if on {
            self.mode = Mode::Closed;
            self.pinned = false;
            self.hover_since = None;
            self.leave_since = None;
            self.peek_until = None;
        }
    }

    pub fn toggle_tucked(&mut self) {
        self.set_tucked(!self.tucked);
    }

    /// Hidden specifically by a full-screen program (the user's switch).
    pub fn hidden_by_fullscreen(&self) -> bool {
        self.fullscreen && !self.held && self.timing.hide_on_fullscreen
    }

    /// Hidden solely by a maximized window (and not by a full-screen program).
    pub fn hidden_by_maximized(&self) -> bool {
        !self.hidden_by_fullscreen() && self.maximized && self.timing.hide_on_maximized
    }

    /// Hidden by "Always hide" or a maximized window (not by a full-screen program): transient overlays like OSD,
    /// new-song mini flashes, and timer-done banners may still pop briefly.
    pub fn hidden_soft(&self) -> bool {
        !self.hidden_by_fullscreen()
            && (self.timing.always_hide || (self.maximized && self.timing.hide_on_maximized))
    }

    pub fn pointer_inside(&self) -> bool {
        self.pointer_inside
    }

    /// Hidden by a full-screen program, "Always hide", or a maximized window (the user's switches), whatever the pointer is doing.
    pub fn hidden(&self) -> bool {
        self.hidden_by_fullscreen() || self.hidden_soft()
    }

    /// The pointer is on the wake strip (or opened panel) while hidden.
    pub fn revealed(&self) -> bool {
        self.revealed
    }

    /// Shown: nothing hides it, the pointer revealed it on the wake strip, a notification is peeking, or it is pinned.
    pub fn visible(&self) -> bool {
        self.pinned || self.revealed || self.mode == Mode::Peek || !self.hidden()
    }

    pub fn target(&self) -> Target {
        Target {
            visible: self.visible(),
            open: self.mode == Mode::Open,
            peek: self.mode == Mode::Peek,
        }
    }

    /// The pointer moved onto (`true`) or off (`false`) the island: the wake strip while closed, the whole shape while open.
    /// Only the change matters; calling it again with the same value does nothing. While hidden, the wake strip still counts:
    /// reaching the top edge reveals the island and opens it smoothly (it hides again when the pointer leaves).
    pub fn pointer(&mut self, now: f64, inside: bool) {
        if inside == self.pointer_inside {
            return;
        }
        self.pointer_inside = inside;
        if inside {
            self.leave_since = None;
            // Not over a full-screen program (#21): a game that steers its camera with the mouse sweeps the pointer over
            // the top edge all the time, and every sweep woke the island and took the game's focus. The user's switch
            // says "hide in full screen", so it stays hidden there: a notification still peeks, the pin still shows it.
            if self.hidden() && !self.hidden_by_fullscreen() && !self.tucked {
                self.revealed = true;
            }
            if self.visible() && self.mode != Mode::Open && self.timing.open_on_hover && !self.tucked {
                self.hover_since = Some(now);
                self.tick(now);
            }
        } else {
            self.held = false;
            self.revealed = false;
            self.hover_since = None;
            if self.mode == Mode::Open && !self.pinned && self.visible() {
                self.leave_since = Some(now);
            }
            // hidden again: nothing is due any more, so close immediately (the view still animates the spring back to 0)
            if !self.visible() {
                self.close();
            }
        }
    }

    /// A click on the closed or peeking island (or a tucked ministrip) opens it at once.
    pub fn click(&mut self, _now: f64) {
        if self.visible() && self.mode != Mode::Open {
            self.open();
        }
    }

    /// Escape, the close button, a click elsewhere.
    pub fn close(&mut self) {
        self.mode = Mode::Closed;
        self.pinned = false;
        if !self.pointer_inside {
            self.revealed = false;
        }
        self.hover_since = None;
        self.leave_since = None;
        self.peek_until = None;
    }

    /// Updates the user's timing and hide switches. If the island just became hidden while the pointer is already on it
    /// (for instance, toggling "Always hide" inside Settings), keep it revealed until the pointer leaves.
    pub fn set_timing(&mut self, timing: Timing) {
        self.timing = timing;
        if self.hidden() {
            if self.pointer_inside && !self.hidden_by_fullscreen() {
                self.revealed = true;
            } else if !self.pinned && self.mode != Mode::Peek {
                self.revealed = false;
                self.close();
            }
        } else {
            self.revealed = false;
        }
    }

    /// Opens the island on explicit user request (e.g. launching `rustyisland.exe` again to open Settings), even while hidden.
    pub fn reveal_and_open(&mut self) {
        self.tucked = false;
        if self.hidden() {
            self.revealed = true;
        }
        self.open();
    }

    /// The pin keeps the island open while the pointer is away (to copy several clipboard entries, say).
    pub fn toggle_pin(&mut self, now: f64) {
        if self.mode != Mode::Open {
            return;
        }
        self.pinned = !self.pinned;
        self.leave_since = if !self.pinned && !self.pointer_inside {
            Some(now)
        } else {
            None
        };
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
        if let Some(first) = tabs.first()
            && !tabs.contains(&self.tab)
        {
            self.tab = *first;
        }
    }

    /// A program went full screen (or left it). A pinned island stays: the pin is the user's "show it anyway".
    pub fn fullscreen(&mut self, on: bool) {
        if self.fullscreen == on {
            return;
        }
        self.held = on && !self.pinned && self.pointer_inside && self.visible();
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

    /// A new notification: peeks even while hidden (fullscreen or maximized); an open island just keeps showing (its list grows).
    pub fn notification(&mut self, now: f64) {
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

    fn hover_delay_for(&self) -> f64 {
        // Hold a peeking notification steady briefly on hover so clicking it lands cleanly before expanding.
        const PEEK_HOVER_DELAY: f64 = 0.75;
        if self.mode == Mode::Peek {
            self.timing.hover_delay.max(PEEK_HOVER_DELAY)
        } else {
            self.timing.hover_delay
        }
    }

    /// Does what is due at `now`.
    pub fn tick(&mut self, now: f64) {
        if !self.visible() {
            return;
        }
        if let Some(t) = self.hover_since
            && self.mode != Mode::Open
            && now >= t + self.hover_delay_for()
        {
            self.open();
        }
        if let Some(t) = self.leave_since
            && self.mode == Mode::Open
            && !self.pinned
            && now >= t + self.timing.close_delay
        {
            self.close();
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
            offer(t + self.hover_delay_for());
        }
        if let (Some(t), true) = (self.leave_since, self.mode == Mode::Open && !self.pinned) {
            offer(t + self.timing.close_delay);
        }
        if let (Some(t), true) = (
            self.peek_until,
            self.mode == Mode::Peek && !self.pointer_inside,
        ) {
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
    fn full_screen_coming_back_under_the_pointer_waits_for_it_to_leave() {
        let mut i = island();
        i.click(0.0);
        i.pointer(0.0, true);
        i.fullscreen(true);
        assert_eq!(i.mode(), Mode::Open, "clicking over a game must not hide the island");
        assert!(i.visible());
        i.pointer(1.0, false);
        assert_eq!(i.mode(), Mode::Closed);
        assert!(!i.visible());
    }

    #[test]
    fn full_screen_with_the_pointer_elsewhere_hides_at_once() {
        let mut i = island();
        i.click(0.0);
        i.fullscreen(true);
        assert_eq!(i.mode(), Mode::Closed);
        assert!(!i.visible());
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
        let mut i = Island::new(Timing {
            hover_delay: 0.0,
            ..Timing::default()
        });
        i.pointer(3.0, true);
        assert_eq!(i.mode(), Mode::Open);
    }

    #[test]
    fn hover_off_means_click_only() {
        let mut i = Island::new(Timing {
            open_on_hover: false,
            ..Timing::default()
        });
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
        assert_ne!(
            i.mode(),
            Mode::Closed,
            "a resting pointer keeps the peek up"
        );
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
        let mut i = Island::new(Timing {
            hide_on_maximized: true,
            ..Timing::default()
        });
        i.maximized(true);
        assert!(!i.visible());
        i.pointer(1.0, true);
        assert!(i.visible(), "the pointer on the wake strip reveals it");
        assert!(i.revealed());
        i.tick(1.2);
        assert_eq!(i.mode(), Mode::Open, "and the usual hover delay opens it");
        i.pointer(3.0, false);
        assert!(!i.visible());
        assert!(!i.revealed());
        assert_eq!(
            i.mode(),
            Mode::Closed,
            "leaving closes it at once while hidden"
        );
        i.maximized(false);
        assert!(i.visible());
    }

    #[test]
    fn hidden_without_the_pointer_still_ignores_click_and_pin() {
        let mut i = Island::new(Timing {
            hide_on_fullscreen: true,
            ..Timing::default()
        });
        i.fullscreen(true);
        i.click(1.0);
        i.toggle_pin(1.5);
        assert_eq!(i.mode(), Mode::Closed);
        assert!(!i.visible());
        assert_eq!(i.next_deadline(), None);
    }

    #[test]
    fn the_pointer_does_not_wake_the_island_over_a_full_screen_program() {
        // A game steering its camera with the mouse sweeps over the top edge all the time (#21).
        let mut i = island();
        i.fullscreen(true);
        assert!(!i.visible());
        i.pointer(1.0, true);
        assert!(!i.visible(), "the wake strip is dead over a full-screen program");
        assert!(!i.revealed());
        i.tick(2.0);
        assert_eq!(i.mode(), Mode::Closed, "and the hover delay opens nothing");
        i.pointer(3.0, false);
        i.fullscreen(false);
        assert!(i.visible());
    }

    #[test]
    fn the_pin_and_a_notification_still_show_the_island_over_a_full_screen_program() {
        let mut i = island();
        i.fullscreen(true);
        i.notification(1.0);
        assert_eq!(i.mode(), Mode::Peek, "a notification still peeks");
        let mut p = island();
        p.click(0.0);
        p.toggle_pin(0.1);
        p.fullscreen(true);
        assert!(p.visible(), "a pinned island stays");
    }

    #[test]
    fn toggling_the_hide_switch_with_the_pointer_on_the_strip_still_reveals_for_maximized_only() {
        let mut i = Island::new(Timing { hide_on_maximized: true, hide_on_fullscreen: true, ..Timing::default() });
        i.fullscreen(true);
        i.pointer(0.0, true);
        i.set_timing(Timing { hide_on_maximized: true, hide_on_fullscreen: true, ..Timing::default() });
        assert!(!i.revealed(), "full screen never reveals");
    }

    #[test]
    fn notification_peeks_over_fullscreen_and_maximized_then_hides() {
        for is_fullscreen in [true, false] {
            let mut i = Island::new(Timing {
                hide_on_fullscreen: true,
                hide_on_maximized: true,
                ..Timing::default()
            });
            if is_fullscreen {
                i.fullscreen(true);
            } else {
                i.maximized(true);
            }
            assert!(!i.visible());
            i.notification(1.0);
            assert_eq!(i.mode(), Mode::Peek);
            assert!(i.visible(), "notification peek shows even while hidden");
            assert_eq!(i.next_deadline(), Some(6.0));
            i.tick(5.9);
            assert_eq!(i.mode(), Mode::Peek);
            assert!(i.visible());
            i.tick(6.0);
            assert_eq!(i.mode(), Mode::Closed);
            assert!(!i.visible(), "returns to hidden once peek finishes");
        }
    }

    #[test]
    fn always_hide_hides_at_rest_reveals_on_hover_and_peeks_on_notification() {
        let mut i = Island::new(Timing {
            always_hide: true,
            ..Timing::default()
        });
        assert!(!i.visible());
        assert!(i.hidden_soft());
        assert!(!i.hidden_by_fullscreen());

        i.pointer(1.0, true);
        assert!(i.visible());
        assert!(i.revealed());
        i.tick(1.2);
        assert_eq!(i.mode(), Mode::Open);

        i.pointer(2.0, false);
        assert_eq!(i.mode(), Mode::Closed);
        assert!(!i.visible());

        i.notification(3.0);
        assert_eq!(i.mode(), Mode::Peek);
        assert!(i.visible());
        i.tick(8.0);
        assert_eq!(i.mode(), Mode::Closed);
        assert!(!i.visible());
    }

    #[test]
    fn toggling_always_hide_while_pointer_inside_keeps_open_until_leave() {
        let mut i = island();
        i.pointer(0.0, true);
        i.tick(0.2);
        assert_eq!(i.mode(), Mode::Open);

        i.set_timing(Timing {
            always_hide: true,
            ..Timing::default()
        });
        assert!(i.visible());
        assert_eq!(i.mode(), Mode::Open);

        i.pointer(1.0, false);
        assert!(!i.visible());
        assert_eq!(i.mode(), Mode::Closed);
    }

    #[test]
    fn reveal_and_open_works_while_always_hidden_and_close_hides_again() {
        let mut i = Island::new(Timing {
            always_hide: true,
            ..Timing::default()
        });
        assert!(!i.visible());

        i.reveal_and_open();
        assert!(i.visible());
        assert_eq!(i.mode(), Mode::Open);

        i.close();
        assert!(!i.visible());
        assert_eq!(i.mode(), Mode::Closed);
    }

    #[test]
    fn the_pin_beats_a_full_screen_program() {
        let mut i = island();
        i.click(0.0);
        i.pointer(0.0, true);
        i.toggle_pin(0.5);
        i.fullscreen(true);
        assert!(
            i.visible(),
            "pinned stays on top of the full-screen program"
        );
        assert_eq!(i.mode(), Mode::Open);
        assert!(i.pinned());
        i.toggle_pin(1.0);
        assert!(
            !i.visible(),
            "unpinned while still hidden: it goes away at once"
        );
        assert_eq!(i.mode(), Mode::Closed);
    }

    #[test]
    fn maximized_hides_only_when_asked_to() {
        let mut i = island();
        i.maximized(true);
        assert!(
            i.visible(),
            "off by default: a maximized window leaves the island alone"
        );
        let mut i = Island::new(Timing {
            hide_on_maximized: true,
            ..Timing::default()
        });
        i.click(0.0);
        i.maximized(true);
        assert!(!i.visible());
        assert_eq!(i.mode(), Mode::Closed);
        i.maximized(false);
        assert!(i.visible());
    }

    #[test]
    fn full_screen_is_ignored_when_the_setting_is_off() {
        let mut i = Island::new(Timing {
            hide_on_fullscreen: false,
            ..Timing::default()
        });
        i.fullscreen(true);
        assert!(i.visible());
    }

    #[test]
    fn hidden_by_distinguishes_fullscreen_and_maximized() {
        for hide_fs in [false, true] {
            for hide_max in [false, true] {
                for fs in [false, true] {
                    for max in [false, true] {
                        let mut i = Island::new(Timing {
                            hide_on_fullscreen: hide_fs,
                            hide_on_maximized: hide_max,
                            ..Timing::default()
                        });
                        i.fullscreen(fs);
                        i.maximized(max);
                        let exp_fs = fs && hide_fs;
                        let exp_max = !exp_fs && max && hide_max;
                        assert_eq!(i.hidden_by_fullscreen(), exp_fs);
                        assert_eq!(i.hidden_by_maximized(), exp_max);
                        assert_eq!(i.hidden(), exp_fs || (max && hide_max));
                    }
                }
            }
        }
    }

    #[test]
    fn deadline_is_the_earliest_of_several() {
        let mut i = island();
        i.notification(0.0); // peek until 5
        i.pointer(1.0, true); // peek hover holds steady until 1.75
        assert_eq!(i.next_deadline(), Some(1.75));
    }

    #[test]
    fn hovering_a_peek_holds_steady_to_click_then_opens_notifications() {
        let mut i = island();
        i.notification(0.0);
        i.pointer(1.0, true);
        i.tick(1.3);
        assert_eq!(i.mode(), Mode::Peek, "peek stays steady long enough to click");
        i.tick(1.75);
        assert_eq!(i.mode(), Mode::Open);
        assert_eq!(i.tab(), Tab::Notifications);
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
        assert_eq!(
            i.next_deadline(),
            Some(0.18),
            "the rest started at the first move in"
        );
    }

    #[test]
    fn tucked_mode_disables_hover_until_restored() {
        let mut i = island();
        i.click(0.0);
        assert_eq!(i.mode(), Mode::Open);

        i.set_tucked(true);
        assert!(i.tucked());
        assert_eq!(i.mode(), Mode::Closed);

        // Hovering the ministrip does not open the island while tucked
        i.pointer(1.0, true);
        i.tick(2.0);
        assert_eq!(i.mode(), Mode::Closed);
        assert!(i.tucked(), "stays tucked until right-clicked back");

        // Clicking still opens, and leaving closes smoothly back to the ministrip
        i.click(2.5);
        assert_eq!(i.mode(), Mode::Open);
        i.pointer(3.0, false);
        i.tick(4.0);
        assert_eq!(i.mode(), Mode::Closed);
        assert!(i.tucked());

        // Notifications still peek and return to the ministrip
        i.notification(5.0);
        assert_eq!(i.mode(), Mode::Peek);
        i.tick(11.0);
        assert_eq!(i.mode(), Mode::Closed);
        assert!(i.tucked());

        // Restoring brings the full mini island and hover-to-open back
        i.set_tucked(false);
        assert!(!i.tucked());
        i.pointer(12.0, true);
        i.tick(13.0);
        assert_eq!(i.mode(), Mode::Open);
    }

    #[test]
    fn step_tab_scrolls_left_and_right_excluding_settings() {
        let tabs = [Tab::Music, Tab::Calendar, Tab::Timer, Tab::Settings];
        assert_eq!(step_tab(&tabs, Tab::Music, true), Some(Tab::Calendar));
        assert_eq!(step_tab(&tabs, Tab::Timer, true), None);
        assert_eq!(step_tab(&tabs, Tab::Music, false), None);
        assert_eq!(step_tab(&tabs, Tab::Calendar, false), Some(Tab::Music));
        assert_eq!(step_tab(&tabs, Tab::Settings, true), Some(Tab::Music));
        assert_eq!(step_tab(&tabs, Tab::Settings, false), Some(Tab::Timer));
        assert_eq!(step_tab(&[Tab::Music], Tab::Music, true), None);
        assert_eq!(step_tab(&[], Tab::Music, true), None);
    }

    #[test]
    fn wheel_step_tab_accumulates_fine_ticks_and_resets_on_reverse() {
        let tabs = [Tab::Music, Tab::Calendar, Tab::Timer, Tab::Notifications, Tab::Settings];
        let mut acc = 0.0;
        let mut current = Tab::Music;
        // 20 fine -6px ticks total -120px = exactly one tab step (scroll down -> right)
        for _ in 0..20 {
            if let Some(next) = wheel_step_tab(&mut acc, &tabs, current, -6.0) {
                current = next;
            }
        }
        assert_eq!(current, Tab::Calendar);

        // Partial upward scroll reverses accumulator instead of advancing downward
        assert_eq!(wheel_step_tab(&mut acc, &tabs, current, -80.0), None);
        assert_eq!(wheel_step_tab(&mut acc, &tabs, current, 60.0), None);
        assert_eq!(wheel_step_tab(&mut acc, &tabs, current, 60.0), Some(Tab::Music));

        // Large single burst still steps at most once
        assert_eq!(wheel_step_tab(&mut acc, &tabs, Tab::Music, -500.0), Some(Tab::Calendar));
        assert!(acc > -TAB_WHEEL_STEP);
    }
}
