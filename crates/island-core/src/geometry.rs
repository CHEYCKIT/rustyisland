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

/// Design sizes at 100 % (matched to the reference NotchPixel proportions).
pub const CLOSED_NOTCH: (f32, f32) = (190.0, 30.0);
pub const CLOSED_PILL: (f32, f32) = (172.0, 30.0);
/// The closed island when showing the standalone system Info idle widget (CPU, GPU, Net Up/Down).
pub const INFO_IDLE_SIZE: (f32, f32) = (224.0, 30.0);
pub const OPEN_SIZE: (f32, f32) = (390.0, 298.0);
/// The closed island while a song plays: the cover, the title, and a menu.
pub const MINI_SIZE: (f32, f32) = (248.0, 30.0);
/// The closed island while a volume or brightness OSD is flashing.
pub const OSD_SIZE: (f32, f32) = (256.0, 34.0);
/// The closed island while a timer is running.
pub const TIMER_MINI_SIZE: (f32, f32) = (212.0, 30.0);
/// The closed island while tucked into mini mode at the top edge (#45).
pub const TUCKED_SIZE: (f32, f32) = (72.0, 5.0);
/// Peek: the closed island widened to show a new notification.
pub const PEEK_SIZE: (f32, f32) = (360.0, 62.0);
/// The transparent margin around the open island for its shadow / spring overshoot.
pub const SHADOW_MARGIN: f32 = 36.0;
/// How tall the invisible wake strip along the very top edge is at 100 %.
pub const WAKE_H: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    /// The whole window, in logical px on the screen.
    pub window: RectF,
    /// The island's shapes, in window coordinates.
    pub closed: RectF,
    pub peek: RectF,
    pub mini: RectF,
    pub osd: RectF,
    pub open: RectF,
    /// Corner radii of the shape (top, bottom), logical px, at each end of the animation.
    pub closed_radii: (f32, f32),
    pub open_radii: (f32, f32),
    pub scale: f32,
}

/// Concave top-left & top-right ear radius for `Style::Notch` (0 for `Style::Pill`).
pub fn notch_ear(style: Style, scale: f32, r: RectF) -> f32 {
    match style {
        Style::Notch => (11.0 * scale).min(r.h * 0.36).max(0.0),
        Style::Pill => 0.0,
    }
}

/// The layout on `monitor` (logical px, screen coordinates). `size_percent` is Settings::size_percent.
pub fn layout(style: Style, size_percent: u32, pill_gap: u32, monitor: RectF) -> Layout {
    let k = size_percent.clamp(60, 160) as f32 / 100.0;
    let gap = if style == Style::Pill { pill_gap.min(48) as f32 * k } else { 0.0 };
    let (cw, ch) = match style {
        Style::Notch => CLOSED_NOTCH,
        Style::Pill => CLOSED_PILL,
    };
    let (cw, ch) = (cw * k, ch * k);
    let (ow, oh) = (OPEN_SIZE.0 * k, OPEN_SIZE.1 * k);
    let (pw, ph) = (PEEK_SIZE.0 * k, PEEK_SIZE.1 * k);
    let (mw, mh) = (MINI_SIZE.0 * k, MINI_SIZE.1 * k);
    let (dw, dh) = (OSD_SIZE.0 * k, OSD_SIZE.1 * k);
    let margin = SHADOW_MARGIN * k;

    let win_w = ow + 2.0 * margin;
    let win_h = gap + oh + margin;
    let window = RectF::new((monitor.x + (monitor.w - win_w) / 2.0).round(), monitor.y, win_w, win_h);
    let cx = win_w / 2.0;
    let rect = |w: f32, h: f32| RectF::new((cx - w / 2.0).round(), gap, w.round(), h.round());

    let (closed_radii, open_radii) = match style {
        // square against the top edge, round below
        Style::Notch => ((0.0, ch * 0.5), (0.0, 26.0 * k)),
        Style::Pill => ((ch * 0.5, ch * 0.5), (26.0 * k, 26.0 * k)),
    };
    Layout { window, closed: rect(cw, ch), peek: rect(pw, ph), mini: rect(mw, mh), osd: rect(dw, dh), open: rect(ow, oh), closed_radii, open_radii, scale: k }
}

/// The Devices tab: up to this many devices get a full-width row each, more share two columns.
pub const DEVICES_ONE_COLUMN: usize = 3;
pub const DEVICE_ROW_H: f32 = 52.0;
pub const DEVICE_TILE_H: f32 = 60.0;
pub const DEVICE_GAP: f32 = 6.0;

/// How tall the open island is for a tab, in design px at 100 %. `items` is how many rows the tab lists.
pub fn open_height(tab: crate::state::Tab, items: usize) -> f32 {
    use crate::state::Tab;
    let bar = 38.0;
    match tab {
        Tab::Music => 168.0,
        Tab::Calendar => if items > 1 { OPEN_SIZE.1 } else { 238.0 },
        Tab::Timer => 206.0,
        // the list, under its "Clear all" line once there is something to clear
        Tab::Notifications => {
            let clear = 24.0;
            (bar + 12.0 + clear + 64.0 * items.clamp(1, 5) as f32).clamp(136.0, OPEN_SIZE.1)
        }
        Tab::Clipboard => (bar + 12.0 + 36.0 + 38.0 * items.clamp(1, 8) as f32).clamp(168.0, OPEN_SIZE.1),
        Tab::Shelf if items == 0 => 178.0,
        Tab::Shelf => (bar + 12.0 + 34.0 + 54.0 * items.div_ceil(2).clamp(1, 3) as f32 + 30.0).clamp(182.0, OPEN_SIZE.1),
        // nothing to list: room for the explanation; else one row each, or two columns from four on
        Tab::Devices if items == 0 => 150.0,
        Tab::Devices => {
            let (rows, row) = if items <= DEVICES_ONE_COLUMN { (items, DEVICE_ROW_H) } else { (items.div_ceil(2), DEVICE_TILE_H) };
            (bar + 16.0 + rows as f32 * (row + DEVICE_GAP) - DEVICE_GAP).min(OPEN_SIZE.1)
        }
        Tab::Settings => OPEN_SIZE.1,
    }
}

/// The open calendar is as tall as what it shows: tabs, header, the week strip or the month's `weeks`, then the chosen
/// day's events (each `true` when it has a place, which makes its row taller). `None` when no calendar is connected.
pub fn calendar_height(weeks: Option<usize>, events: Option<&[bool]>) -> f32 {
    const AROUND: f32 = 52.0 + 22.0 + 7.0 + 7.0 + 4.0;
    let days = weeks.map_or(52.0, |w| 14.0 + 19.0 * w as f32);
    let agenda = match events {
        None => 66.0,
        Some([]) => 46.0,
        Some(list) => {
            let rows: f32 = list.iter().take(3).map(|&place| if place { 48.0 } else { 36.0 }).sum();
            let gaps = 5.0 * (list.len().min(3) - 1) as f32;
            rows + gaps + if list.len() > 3 { 21.0 } else { 0.0 }
        }
    };
    (AROUND + days + agenda).clamp(168.0, OPEN_SIZE.1)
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

/// What the glass engine is given for a shape whose corners are `(top, bottom)`: ONE radius and a rectangle. A notch is square at the
/// top, which one radius cannot say, so the rectangle is extended upwards by the radius, above the window, where the window cuts it off:
/// what shows is a square top and round bottom corners. A pill (both radii the same) is given as it is.
pub fn glass_shape(r: RectF, radii: (f32, f32)) -> (RectF, f32) {
    let (top, bottom) = radii;
    if top < 0.5 && bottom > 0.5 {
        (RectF::new(r.x, r.y - bottom, r.w, r.h + bottom), bottom)
    } else {
        (r, bottom.max(top))
    }
}

/// Whether a pointer at window position (x, y) is over the island's shape (the closed one while closed: a click beside it goes
/// to whatever lies below the window).
pub fn hit(shape: RectF, x: f32, y: f32) -> bool {
    shape.contains(x, y)
}

/// The invisible strip along the top edge that wakes a closed or hidden island, in screen coordinates: centred horizontally
/// on the window and at least 220 px wide (at 100 %), [`WAKE_H`] tall at the screen edge so a pointer thrown at the top lands on it.
pub fn wake_zone(l: &Layout) -> RectF {
    let w = l.closed.w.max(220.0 * l.scale);
    let x = l.window.x + (l.window.w - w) / 2.0;
    RectF::new(x, l.window.y, w, (WAKE_H * l.scale).min(l.closed.h))
}

/// Whether the pointer at screen position `(x, y)` counts as hovering the island.
/// Handles both Notch and floating Pill mode (bridging the gap between the top edge `l.window.y` and `shape_screen.y`
/// so hovering the very top in Pill mode never flickers open -> closed -> open).
pub fn hit_hover(l: &Layout, shape_screen: RectF, open: bool, hidden: bool, x: f32, y: f32) -> bool {
    if hidden && !open {
        return wake_zone(l).contains(x, y);
    }
    let bridge = x >= shape_screen.x && x < shape_screen.right() && y >= l.window.y && y <= shape_screen.y;
    shape_screen.contains(x, y) || bridge || wake_zone(l).contains(x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: RectF = RectF::new(0.0, 0.0, 1920.0, 1080.0);

    #[test]
    fn hit_hover_has_no_dead_zone_at_wake_edges_when_opening() {
        let l = layout(Style::Notch, 100, 8, MON);
        let w = wake_zone(&l);
        let closed_screen = RectF::new(
            l.window.x + l.closed.x,
            l.window.y + l.closed.y,
            l.closed.w,
            l.closed.h,
        );
        let y = w.y + 1.0;
        for x in [w.x + 1.0, w.right() - 1.0] {
            assert!(hit_hover(&l, closed_screen, false, true, x, y));
            assert!(hit_hover(&l, closed_screen, true, false, x, y));
        }
        for x in [w.x - 1.0, w.right() + 1.0] {
            assert!(!hit_hover(&l, closed_screen, false, true, x, y));
            assert!(!hit_hover(&l, closed_screen, true, false, x, y));
        }
    }

    #[test]
    fn a_notch_is_given_to_the_glass_taller_than_it_is_so_the_window_cuts_its_top_square() {
        let r = RectF::new(100.0, 0.0, 200.0, 40.0);
        let (g, radius) = glass_shape(r, (0.0, 17.0));
        assert_eq!(radius, 17.0);
        assert_eq!(g.y, -17.0);
        assert_eq!(g.bottom(), r.bottom());
        assert_eq!(glass_shape(r, (20.0, 20.0)), (r, 20.0));
    }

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
            for pct in [60, 100, 160] {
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
        let b = layout(Style::Notch, 150, 8, MON);
        assert!((b.open.w / a.open.w - 1.5).abs() < 0.01);
        assert!((b.closed.h / a.closed.h - 1.5).abs() < 0.03);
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
        assert!(z.h <= WAKE_H * l.scale + 0.01);
        assert!(z.w >= 220.0 * l.scale - 0.01);
        // even a floating pill wakes when the pointer is thrown at the top edge above it
        assert!(z.contains(960.0, 0.0));
        assert!(z.contains(960.0, z.h - 0.01));
    }

    #[test]
    fn pill_top_edge_stays_inside_closed_and_open() {
        let l = layout(Style::Pill, 100, 8, MON);
        let closed_s = RectF::new(l.window.x + l.closed.x, l.window.y + l.closed.y, l.closed.w, l.closed.h);
        let open_s = RectF::new(l.window.x + l.open.x, l.window.y + l.open.y, l.open.w, l.open.h);
        // Pointer at very top above the floating pill must count as inside for both closed and open (no flicker).
        assert!(hit_hover(&l, closed_s, false, false, 960.0, 0.0));
        assert!(hit_hover(&l, closed_s, false, false, 960.0, 4.0));
        assert!(hit_hover(&l, open_s, true, false, 960.0, 0.0));
        assert!(hit_hover(&l, open_s, true, false, 960.0, 4.0));
        // When hidden and closed, only the thin wake strip activates it.
        assert!(hit_hover(&l, closed_s, false, true, 960.0, 2.0));
        assert!(!hit_hover(&l, closed_s, false, true, 960.0, 20.0));
        // Far to the side is always outside.
        assert!(!hit_hover(&l, open_s, true, false, 100.0, 0.0));
    }

    #[test]
    fn notch_ears_fit_inside_window_and_pill_has_none() {
        for pct in [60, 100, 160] {
            let l = layout(Style::Notch, pct, 8, MON);
            let ear_closed = notch_ear(Style::Notch, l.scale, l.closed);
            let ear_open = notch_ear(Style::Notch, l.scale, l.open);
            assert!(ear_closed > 0.0 && ear_open > 0.0);
            assert!(l.closed.x - ear_closed >= 0.0 && l.closed.right() + ear_closed <= l.window.w);
            assert!(l.open.x - ear_open >= 0.0 && l.open.right() + ear_open <= l.window.w);
            assert_eq!(notch_ear(Style::Pill, l.scale, l.closed), 0.0);
            assert!(l.osd.x >= 0.0 && l.osd.right() <= l.window.w && l.osd.bottom() <= l.window.h);
        }
        assert!(open_height(crate::state::Tab::Calendar, 0) > open_height(crate::state::Tab::Music, 1));
        assert!(open_height(crate::state::Tab::Timer, 0) <= OPEN_SIZE.1);
        let one = calendar_height(None, Some(&[false]));
        assert!(one < calendar_height(None, Some(&[false, false])), "one event leaves no room for a second");
        assert!(one < calendar_height(Some(5), Some(&[false])));
        assert_eq!(calendar_height(Some(6), Some(&[true; 5])), OPEN_SIZE.1);
    }
}

#[cfg(test)]
mod device_height_tests {
    use super::*;
    use crate::state::Tab;

    #[test]
    fn the_devices_tab_fits_its_list_and_stops_at_the_open_size() {
        let h = |n| open_height(Tab::Devices, n);
        assert_eq!(h(1), 38.0 + 16.0 + DEVICE_ROW_H);
        assert!(h(1) < h(2) && h(2) < h(3));
        // two columns from four on
        assert_eq!(h(5), h(6));
        assert!(h(4) < h(5));
        assert_eq!(h(12), OPEN_SIZE.1);
    }
}
