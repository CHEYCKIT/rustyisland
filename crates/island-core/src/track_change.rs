//! The song-change animation, measured frame by frame from the reference recording:
//! the old title and artist fade out while moving up (0.17 s, accelerating); the new ones rise from the same distance below
//! (0.14 s, decelerating) while fading in (0.33 s); the cover turns once about its vertical axis (0.4 s).

pub const OUT: f64 = 0.17;
pub const RISE: f64 = 0.14;
pub const FADE_IN: f64 = 0.33;
pub const FLIP: f64 = 0.40;
/// How long to hold the previous cover while waiting for a player to deliver the new thumbnail.
pub const COVER_GRACE: f64 = 3.0;
/// How far the text travels, as a share of the title's font size.
pub const SHIFT: f32 = 0.55;
/// A skip that the player never answers is given up after this long.
pub const GIVE_UP: f64 = 1.2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackChange {
    left_at: Option<f64>,
    arrived_at: Option<f64>,
    cover_at: Option<f64>,
}

/// What the title and artist look like at a moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextFrame {
    /// Still showing the track that is leaving.
    pub old: bool,
    pub alpha: f32,
    /// In units of the travel distance: negative is above the resting place, positive below.
    pub offset: f32,
}

impl TrackChange {
    /// The player changed track by itself and the new cover is already present.
    pub fn changed(now: f64) -> Self {
        Self { left_at: Some(now), arrived_at: Some(now), cover_at: Some(now) }
    }

    /// The player changed track, but the thumbnail has not arrived yet: animate the text now
    /// and hold the outgoing cover until `cover_arrived` or `COVER_GRACE`.
    pub fn changed_waiting_cover(now: f64) -> Self {
        Self { left_at: Some(now), arrived_at: Some(now), cover_at: None }
    }

    /// Next/previous was pressed: the text starts leaving before the player has answered.
    pub fn skipping(now: f64) -> Self {
        Self { left_at: Some(now), arrived_at: None, cover_at: None }
    }

    /// A late or updated cover arrived under the same track: flip only the cover, keep text still.
    pub fn cover_only(now: f64) -> Self {
        Self { left_at: None, arrived_at: None, cover_at: Some(now) }
    }

    /// The new track is known (or the skip is given up and the same one comes back).
    pub fn arrive(&mut self, now: f64) {
        self.arrive_with_cover(now, true);
    }

    /// The new track metadata arrived; start the cover flip now only if its artwork is ready.
    pub fn arrive_with_cover(&mut self, now: f64, has_cover: bool) {
        self.arrived_at.get_or_insert(now);
        if has_cover {
            self.cover_at.get_or_insert(now);
        }
    }

    /// The delayed thumbnail arrived: begin the cover flip from the held cover to the new one.
    pub fn cover_arrived(&mut self, now: f64) {
        self.cover_at.get_or_insert(now);
    }

    /// Replacement artwork arrived while a transition was already running: restart only the cover flip.
    pub fn restart_cover_flip(&mut self, now: f64) {
        self.cover_at = Some(now);
    }

    pub fn waiting(&self) -> bool {
        self.left_at.is_some() && self.arrived_at.is_none()
    }

    /// True while the outgoing cover should stay on screen awaiting a late thumbnail.
    pub fn waiting_cover(&self, now: f64) -> bool {
        self.cover_at.is_none() && self.arrived_at.is_some_and(|a| now < a + COVER_GRACE)
    }

    pub fn gave_up(&self, now: f64) -> bool {
        self.waiting() && self.left_at.is_some_and(|l| now - l > GIVE_UP)
    }

    pub fn text(&self, now: f64) -> TextFrame {
        let Some(left_at) = self.left_at else {
            return TextFrame { old: false, alpha: 1.0, offset: 0.0 };
        };
        match self.arrived_at.map(|a| a.max(left_at + OUT)) {
            Some(swap) if now >= swap => {
                let t = now - swap;
                let rise = (t / RISE).clamp(0.0, 1.0) as f32;
                TextFrame { old: false, alpha: (t / FADE_IN).clamp(0.0, 1.0) as f32, offset: (1.0 - rise) * (1.0 - rise) }
            }
            _ => {
                let t = ((now - left_at) / OUT).clamp(0.0, 1.0) as f32;
                TextFrame { old: true, alpha: 1.0 - t * t, offset: -(t * t) }
            }
        }
    }

    /// The cover's angle in radians in `-π/2..=π/2`, plus `true` during the outgoing first half
    /// (`0..=π/2`, showing the previous cover) and `false` during the incoming second half
    /// (`-π/2..0`, showing the new cover). `None` while the cover lies flat.
    pub fn cover_turn(&self, now: f64) -> Option<(f32, bool)> {
        let t = ((now - self.cover_at?) / FLIP) as f32;
        if !(0.0..1.0).contains(&t) {
            return None;
        }
        let e = if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 };
        let a = std::f32::consts::PI * e;
        if a <= std::f32::consts::FRAC_PI_2 {
            Some((a, true))
        } else {
            Some((a - std::f32::consts::PI, false))
        }
    }

    /// The cover's angle in radians, in `-π/2..=π/2` (never mirrored); `None` while it lies flat.
    pub fn angle(&self, now: f64) -> Option<f32> {
        self.cover_turn(now).map(|(a, _)| a)
    }

    fn text_done(&self, now: f64) -> bool {
        match (self.left_at, self.arrived_at) {
            (None, _) => true,
            (Some(l), Some(a)) => now >= a.max(l + OUT) + FADE_IN,
            (Some(_), None) => false,
        }
    }

    fn cover_done(&self, now: f64) -> bool {
        match (self.cover_at, self.arrived_at) {
            (Some(c), _) => now >= c + FLIP,
            (None, Some(a)) => now >= a + COVER_GRACE,
            (None, None) => false,
        }
    }

    pub fn done(&self, now: f64) -> bool {
        self.text_done(now) && self.cover_done(now)
    }

    /// True only while pixels are actively moving (false while waiting flat for a skip or late cover).
    pub fn animating(&self, now: f64) -> bool {
        let text_moving = match (self.left_at, self.arrived_at) {
            (None, _) => false,
            (Some(l), None) => now < l + OUT,
            (Some(l), Some(a)) => now < a.max(l + OUT) + FADE_IN,
        };
        text_moving || self.cover_turn(now).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_text_leaves_upwards_then_the_new_one_rises_from_below() {
        let c = TrackChange::changed(10.0);
        let start = c.text(10.0);
        assert!(start.old && start.alpha == 1.0 && start.offset == 0.0);
        let leaving = c.text(10.12);
        assert!(leaving.old && leaving.alpha < 1.0 && leaving.offset < 0.0);
        let entering = c.text(10.0 + OUT + 0.01);
        assert!(!entering.old && entering.offset > 0.5 && entering.alpha < 0.1);
        let rest = c.text(10.0 + OUT + FADE_IN);
        assert!(!rest.old && rest.alpha == 1.0 && rest.offset == 0.0);
        assert!(!c.done(10.3) && c.done(10.0 + OUT + FADE_IN));
    }

    #[test]
    fn the_cover_turns_once_and_never_shows_its_back() {
        let c = TrackChange::changed(0.0);
        assert!(c.cover_turn(0.05).is_some_and(|(a, first)| a > 0.0 && first));
        assert!(c.cover_turn(FLIP * 0.75).is_some_and(|(a, first)| a < 0.0 && !first));
        assert_eq!(c.angle(FLIP + 0.01), None);
    }

    #[test]
    fn a_skip_waits_for_the_player_with_the_text_gone_and_the_cover_still() {
        let mut c = TrackChange::skipping(0.0);
        assert_eq!(c.angle(0.3), None);
        assert!(c.text(0.5).old && c.text(0.5).alpha == 0.0 && c.waiting() && !c.done(5.0));
        assert!(c.gave_up(GIVE_UP + 0.1));
        c.arrive(0.6);
        assert!(!c.text(0.65).old && c.angle(0.65).is_some());
    }

    #[test]
    fn late_cover_holds_until_arrival_then_flips_two_sided() {
        let mut c = TrackChange::changed_waiting_cover(1.0);
        assert!(c.waiting_cover(1.2));
        assert_eq!(c.cover_turn(1.2), None);
        assert!(!c.animating(1.6));
        assert!(!c.done(1.6));

        c.cover_arrived(1.6);
        assert!(!c.waiting_cover(1.6));
        assert!(c.animating(1.65));
        assert!(c.cover_turn(1.65).is_some_and(|(a, first)| a > 0.0 && first));
        assert!(c.cover_turn(1.6 + FLIP * 0.75).is_some_and(|(a, first)| a < 0.0 && !first));
        assert!(c.done(1.6 + FLIP + 0.01));
    }

    #[test]
    fn missing_cover_expires_after_grace() {
        let c = TrackChange::changed_waiting_cover(0.0);
        assert!(c.waiting_cover(COVER_GRACE - 0.05));
        assert!(!c.done(COVER_GRACE - 0.05));
        assert!(!c.waiting_cover(COVER_GRACE));
        assert!(c.done(COVER_GRACE));
    }

    #[test]
    fn restart_cover_flip_keeps_text_animation_intact() {
        let mut c = TrackChange::changed(1.0);
        c.restart_cover_flip(1.25);
        assert!(!c.text(1.26).old && c.text(1.26).alpha < 1.0);
        assert!(c.cover_turn(1.30).is_some_and(|(a, first)| a > 0.0 && first));
        assert!(c.done(1.25 + FLIP + 0.01));
    }

    #[test]
    fn cover_only_flips_without_moving_text() {
        let c = TrackChange::cover_only(5.0);
        let tf = c.text(5.1);
        assert!(!tf.old && tf.alpha == 1.0 && tf.offset == 0.0);
        assert!(c.animating(5.1));
        assert!(c.cover_turn(5.1).is_some());
        assert!(c.done(5.0 + FLIP));
    }
}
