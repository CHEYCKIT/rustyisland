//! Where the island is. Everything here is in logical px (what GPUI draws in) and pure, so the shapes are tested without a screen.
//!
//! The window is one fixed transparent rectangle, large enough for the open island and its shadow, centred on the top edge
//! of the monitor. The island itself is a rounded SHAPE inside it that moves between the closed and the open rectangle (the
//! glass follows the same shape), so nothing is ever resized or moved on screen while it animates.

use crate::settings::Style;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    /// Linear blend; `t` may leave 0..=1 (a spring's overshoot), the size never goes negative.
    pub fn lerp(a: RectF, b: RectF, t: f32) -> RectF {
        let l = |p: f32, q: f32| p + (q - p) * t;
        RectF { x: l(a.x, b.x), y: l(a.y, b.y), w: l(a.w, b.w).max(0.0), h: l(a.h, b.h).max(0.0) }
    }

    /// Grown by `d` on every side (negative shrinks).
    pub fn inflate(&self, d: f32) -> RectF {
        RectF { x: self.x - d, y: self.y - d, w: (self.w + 2.0 * d).max(0.0), h: (self.h + 2.0 * d).max(0.0) }
    }

    /// The part inside `bounds`.
    pub fn clipped_to(&self, bounds: RectF) -> RectF {
        let x0 = self.x.max(bounds.x);
        let y0 = self.y.max(bounds.y);
        let x1 = self.right().min(bounds.right());
        let y1 = self.bottom().min(bounds.bottom());
        RectF { x: x0, y: y0, w: (x1 - x0).max(0.0), h: (y1 - y0).max(0.0) }
    }
}

/// Design sizes at 100 %.
pub const CLOSED_NOTCH: (f32, f32) = (196.0, 34.0);
pub const CLOSED_PILL: (f32, f32) = (176.0, 34.0);
pub const OPEN_SIZE: (f32, f32) = (380.0, 300.0);
/// The closed island while a song plays: the cover, the title, and a menu: a bar a little wider than the closed one.
pub const MINI_SIZE: (f32, f32) = (250.0, 32.0);
/// Peek: the closed island widened a little to show a new notification's title.
pub const PEEK_SIZE: (f32, f32) = (380.0, 66.0);
/// The transparent margin around the open island for its shadow.
pub const SHADOW_MARGIN: f32 = 36.0;
/// How tall the wake strip is at 100 %: a thin line at the very top edge that reveals a hidden island — the pointer has
/// to be thrown at the very top of the screen to find it.
pub const WAKE_H: f32 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    /// The whole window, in logical px on the screen.
    pub window: RectF,
    /// The island's three shapes, in window coordinates.
    pub closed: RectF,
    pub peek: RectF,
    pub mini: RectF,
    pub open: RectF,
    /// Corner radii of the shape (top, bottom), logical px, at each end of the animation.
    pub closed_radii: (f32, f32),
    pub open_radii: (f32, f32),
    pub scale: f32,
}

/// The layout on `monitor` (logical px, screen coordinates). `size_percent` is Settings::size_percent.
pub fn layout(style: Style, size_percent: u32, pill_gap: u32, monitor: RectF) -> Layout {
    let k = size_percent.clamp(60, 110) as f32 / 100.0;
    let gap = if style == Style::Pill { pill_gap.min(48) as f32 * k } else { 0.0 };
    let (cw, ch) = match style {
        Style::Notch => CLOSED_NOTCH,
        Style::Pill => CLOSED_PILL,
    };
    let (cw, ch) = (cw * k, ch * k);
    let (ow, oh) = (OPEN_SIZE.0 * k, OPEN_SIZE.1 * k);
    let (pw, ph) = (PEEK_SIZE.0 * k, PEEK_SIZE.1 * k);
    let (mw, mh) = (MINI_SIZE.0 * k, MINI_SIZE.1 * k);
    let margin = SHADOW_MARGIN * k;

    let win_w = ow + 2.0 * margin;
    let win_h = gap + oh + margin;
    let window = RectF::new((monitor.x + (monitor.w - win_w) / 2.0).round(), monitor.y, win_w, win_h);
    let cx = win_w / 2.0;
    let rect = |w: f32, h: f32| RectF::new((cx - w / 2.0).round(), gap, w.round(), h.round());

    let (closed_radii, open_radii) = match style {
        // square against the top edge, round below
        Style::Notch => ((0.0, ch * 0.5), (0.0, 28.0 * k)),
        Style::Pill => ((ch * 0.5, ch * 0.5), (30.0 * k, 30.0 * k)),
    };
    Layout { window, closed: rect(cw, ch), peek: rect(pw, ph), mini: rect(mw, mh), open: rect(ow, oh), closed_radii, open_radii, scale: k }
}

/// How tall the open island is for a tab, in design px at 100 %. `items` is how many rows the tab lists.
pub fn open_height(tab: crate::state::Tab, items: usize) -> f32 {
    use crate::state::Tab;
    let bar = 44.0;
    match tab {
        Tab::Music => 150.0,
        Tab::Notifications => (bar + 14.0 + 76.0 * items.clamp(1, 3) as f32).min(OPEN_SIZE.1),
        Tab::Clipboard => (bar + 14.0 + 38.0 * items.clamp(1, 5) as f32 + 34.0).clamp(170.0, OPEN_SIZE.1),
        Tab::Settings => OPEN_SIZE.1,
    }
}

/// The shape for animation progress `p` between closed (0) and open (1); a peek is blended in by `peek` (0..=1) on top of closed.
pub fn shape(l: &Layout, p: f32, peek: f32) -> RectF {
    let base = RectF::lerp(l.closed, l.peek, peek.clamp(0.0, 1.0));
    RectF::lerp(base, l.open, p).clipped_to(RectF::new(0.0, 0.0, l.window.w, l.window.h))
}

/// Corner radii (top, bottom) for progress `p`; the bottom never exceeds half the height, the top half of the width.
pub fn radii(l: &Layout, p: f32, r: RectF) -> (f32, f32) {
    let p = p.clamp(0.0, 1.0);
    let top = l.closed_radii.0 + (l.open_radii.0 - l.closed_radii.0) * p;
    let bottom = l.closed_radii.1 + (l.open_radii.1 - l.closed_radii.1) * p;
    let cap = (r.h / 2.0).min(r.w / 2.0).max(0.0);
    (top.min(cap), bottom.min(cap))
}

/// Whether a pointer at window position (x, y) is over the island's shape (the closed one while closed: a click beside it goes
/// to whatever lies below the window).
pub fn hit(shape: RectF, x: f32, y: f32) -> bool {
    shape.contains(x, y)
}

/// The invisible strip along the top edge that wakes a closed island, in screen coordinates: as wide as the closed island,
/// [`WAKE_H`] tall at the screen edge so a pointer thrown at the top always lands on it (a notch is at y = 0).
pub fn wake_zone(l: &Layout) -> RectF {
    RectF::new(l.window.x + l.closed.x, l.window.y, l.closed.w, (WAKE_H * l.scale).min(l.closed.h))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: RectF = RectF::new(0.0, 0.0, 1920.0, 1080.0);

    #[test]
    fn notch_is_flush_with_the_top_edge() {
        let l = layout(Style::Notch, 100, 8, MON);
        assert_eq!(l.window.y, 0.0);
        assert_eq!(l.closed.y, 0.0);
        assert_eq!(l.closed_radii.0, 0.0);
    }

    #[test]
    fn pill_floats_by_the_gap_and_is_round_all_over() {
        let l = layout(Style::Pill, 100, 12, MON);
        assert_eq!(l.closed.y, 12.0);
        assert!(l.closed_radii.0 > 0.0 && l.closed_radii.1 > 0.0);
    }

    #[test]
    fn window_is_centred_on_the_monitor() {
        let l = layout(Style::Notch, 100, 8, RectF::new(1920.0, 0.0, 2560.0, 1440.0));
        let mid = l.window.x + l.window.w / 2.0;
        assert!((mid - (1920.0 + 1280.0)).abs() <= 1.0);
        // the island is centred in its window
        assert!(((l.closed.x + l.closed.w / 2.0) - l.window.w / 2.0).abs() <= 1.0);
    }

    #[test]
    fn open_island_fits_in_the_window_with_room_for_the_shadow() {
        for style in [Style::Notch, Style::Pill] {
            for pct in [60, 100, 110] {
                let l = layout(style, pct, 48, MON);
                let win = RectF::new(0.0, 0.0, l.window.w, l.window.h);
                assert_eq!(l.open.clipped_to(win), l.open, "{style:?} {pct}");
                assert!(l.window.h - l.open.bottom() >= SHADOW_MARGIN * l.scale - 1.0);
            }
        }
    }

    #[test]
    fn size_percent_scales_everything() {
        let a = layout(Style::Notch, 100, 8, MON);
        let b = layout(Style::Notch, 110, 8, MON);
        assert!((b.open.w / a.open.w - 1.1).abs() < 0.01);
        assert!((b.closed.h / a.closed.h - 1.1).abs() < 0.03);
    }

    #[test]
    fn shape_endpoints_are_the_closed_and_open_rects() {
        let l = layout(Style::Pill, 100, 8, MON);
        assert_eq!(shape(&l, 0.0, 0.0), l.closed);
        assert_eq!(shape(&l, 1.0, 0.0), l.open);
        assert_eq!(shape(&l, 0.0, 1.0), l.peek);
    }

    #[test]
    fn overshoot_never_leaves_the_window_or_goes_negative() {
        let l = layout(Style::Notch, 100, 8, MON);
        for p in [-0.2, 1.15, 1.4] {
            let s = shape(&l, p, 0.0);
            assert!(s.w >= 0.0 && s.h >= 0.0);
            assert!(s.x >= 0.0 && s.right() <= l.window.w + 0.01 && s.bottom() <= l.window.h + 0.01, "p={p}: {s:?}");
        }
    }

    #[test]
    fn radii_never_exceed_half_the_shape() {
        let l = layout(Style::Pill, 100, 8, MON);
        for p in [0.0, 0.3, 1.0] {
            let r = shape(&l, p, 0.0);
            let (t, b) = radii(&l, p, r);
            assert!(t <= r.h / 2.0 + 0.001 && b <= r.h / 2.0 + 0.001);
        }
    }

    #[test]
    fn wake_zone_reaches_the_screen_edge() {
        let l = layout(Style::Pill, 100, 20, MON);
        let z = wake_zone(&l);
        assert_eq!(z.y, 0.0);
        // a thin strip at the very top: even a floating pill wakes when the pointer is thrown at the top edge above it
        assert!(z.h <= WAKE_H * l.scale + 0.01);
        assert!(z.contains(960.0, 0.0));
        assert!(z.contains(960.0, z.h - 0.01));
    }
}
