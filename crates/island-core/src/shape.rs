//! The island's own rounded silhouette (#23): a pure, testable point-in-shape test the Windows side uses for exact
//! hit-testing (`WM_NCHITTEST`), and [`Shape::bounding_rect`], a much coarser rectangle of the same shape for the
//! one thing hit-testing alone cannot cover (#35): tools that ask the OS "what window is here" (screenshot capture,
//! `WindowFromPoint`) by its region or rect, not by sending it a click. What is drawn is never clipped to either —
//! DirectComposition's own alpha, already anti-aliased by the GPU, decides that on its own.

/// Client-px rect plus corner and notch-ear radii. `ear` only flares the shape when `top == 0` (a flat top, flush
/// with the screen edge, is the only time the notch style asks for ears).
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Shape {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
    pub top: i32,
    pub bottom: i32,
    pub ear: i32,
}

impl Shape {
    /// Whether `(x, y)`, in client px, is inside the rounded shape and its ears.
    pub fn contains(&self, x: i32, y: i32) -> bool {
        let &Shape { x0, y0, x1, y1, top, bottom, ear } = self;
        if x1 <= x0 || y1 <= y0 {
            return false;
        }
        let (w, h) = (x1 - x0, y1 - y0);
        let cap = |r: i32| r.clamp(0, h / 2).min(w / 2);
        let (top, bottom) = (cap(top), cap(bottom));
        // a corner square minus the circle that cuts it, the concave ears flanking a flat top
        if ear > 0 && top == 0 && (y0..=y0 + ear).contains(&y) {
            if x < x0 {
                return x >= x0 - ear && !in_circle(x, y, x0 - ear, y0 + ear, ear);
            }
            if x > x1 {
                return x <= x1 + ear && !in_circle(x, y, x1 + ear, y0 + ear, ear);
            }
        }
        if x < x0 || x > x1 || y < y0 || y > y1 {
            return false;
        }
        // a rounded rectangle: outside a corner's square is inside; inside it, only the quarter circle is
        let corner = |cx: i32, cy: i32, r: i32| in_circle(x, y, cx, cy, r);
        if x < x0 + top && y < y0 + top && !corner(x0 + top, y0 + top, top) {
            return false;
        }
        if x > x1 - top && y < y0 + top && !corner(x1 - top, y0 + top, top) {
            return false;
        }
        if x < x0 + bottom && y > y1 - bottom && !corner(x0 + bottom, y1 - bottom, bottom) {
            return false;
        }
        if x > x1 - bottom && y > y1 - bottom && !corner(x1 - bottom, y1 - bottom, bottom) {
            return false;
        }
        true
    }
}

fn in_circle(x: i32, y: i32, cx: i32, cy: i32, r: i32) -> bool {
    let (dx, dy) = ((x - cx) as i64, (y - cy) as i64);
    dx * dx + dy * dy <= (r as i64) * (r as i64)
}

impl Shape {
    /// A plain rectangle (client px) that fully encloses the shape and its ears, widened by `margin` on every side and
    /// capped at `[max_w, max_h]` (#35): wide enough that a hard GDI clip at its edge never touches the drawn,
    /// anti-aliased silhouette (`margin` only has to clear the sub-pixel AA feather, a couple of px is ample), but far
    /// tighter than the whole oversized window. The ears are the only part that reaches past `x0`/`x1`. A side that
    /// widens past 0 is left as it is: Windows clips a region to the window's own client area on its own, and the
    /// shape's own coordinates are already kept inside it (`app.rs`'s `region_target`), so this only ever matters at
    /// the far edge, where a region must never claim more than the window actually has.
    pub fn bounding_rect(&self, margin: i32, max_w: i32, max_h: i32) -> (i32, i32, i32, i32) {
        let margin = margin.max(0);
        let ear = self.ear.max(0);
        let (max_w, max_h) = (max_w.max(0), max_h.max(0));
        let l = (self.x0.min(self.x1) - ear - margin).min(max_w);
        let t = (self.y0.min(self.y1) - margin).min(max_h);
        let r = (self.x1.max(self.x0) + ear + margin).clamp(l, max_w);
        let b = (self.y1.max(self.y0) + margin).clamp(t, max_h);
        (l, t, r, b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain() -> Shape {
        Shape { x0: 0, y0: 0, x1: 100, y1: 40, top: 20, bottom: 20, ear: 0 }
    }

    #[test]
    fn the_centre_and_the_edges_are_in() {
        let s = plain();
        assert!(s.contains(50, 20));
        assert!(s.contains(0, 20), "the middle of the left edge is not cut by a corner");
        assert!(s.contains(50, 0), "the middle of the top edge is not cut by a corner");
    }

    #[test]
    fn a_pixel_just_outside_the_bounding_box_is_out() {
        let s = plain();
        assert!(!s.contains(-1, 20));
        assert!(!s.contains(101, 20));
        assert!(!s.contains(50, -1));
        assert!(!s.contains(50, 41));
    }

    #[test]
    fn the_rounded_corner_cuts_its_own_square() {
        let s = plain();
        // the corner square's own corner (furthest from the circle's centre) is always cut
        assert!(!s.contains(0, 0));
        assert!(!s.contains(100, 0));
        assert!(!s.contains(0, 40));
        assert!(!s.contains(100, 40));
        // but the circle itself, up against the straight edges, is in
        assert!(s.contains(20, 1));
        assert!(s.contains(1, 20));
    }

    #[test]
    fn a_flat_top_has_no_rounding_and_no_ear_unless_asked() {
        let s = Shape { x0: 0, y0: 0, x1: 100, y1: 40, top: 0, bottom: 20, ear: 0 };
        assert!(s.contains(0, 0), "a flat, ear-less top is a sharp corner");
        assert!(!s.contains(-1, 0), "and nothing flares past it");
    }

    #[test]
    fn the_notch_ears_flare_outward_from_a_flat_top_and_curve_back_in() {
        let s = Shape { x0: 50, y0: 0, x1: 150, y1: 40, top: 0, bottom: 0, ear: 16 };
        // right at the top corner, where the ear meets the body, both sides of the seam are in
        assert!(s.contains(50, 0));
        assert!(s.contains(49, 0));
        assert!(s.contains(150, 0));
        assert!(s.contains(151, 0));
        // the ear's own curve cuts its outer tip, same as a rounded corner does
        assert!(!s.contains(50 - 16, 0), "the ear's farthest corner, on the circle, is cut by it");
        assert!(!s.contains(50 - 16, 16), "so is its bottom corner");
        // well past the ear's reach, or off to either side of it, nothing is in
        assert!(!s.contains(50 - 17, 0));
        assert!(!s.contains(30, 20));
        // the body itself is a plain rectangle here (no corner radii): still in, same as any point inside it
        assert!(s.contains(60, 17));
    }

    #[test]
    fn capped_radii_never_overlap_past_the_middle() {
        // top + bottom would be 80 on a 40px-tall shape: each is capped to half the height
        let s = Shape { x0: 0, y0: 0, x1: 100, y1: 40, top: 40, bottom: 40, ear: 0 };
        assert!(s.contains(50, 20));
        assert!(!s.contains(0, 0), "still cut, capped to h/2 = 20");
    }

    #[test]
    fn an_empty_or_inverted_rect_contains_nothing() {
        assert!(!Shape { x0: 10, y0: 10, x1: 10, y1: 40, ..plain() }.contains(10, 20));
        assert!(!Shape { x0: 50, y0: 10, x1: 10, y1: 40, ..plain() }.contains(20, 20));
    }

    #[test]
    fn the_bounding_rect_is_much_tighter_than_the_whole_window_but_clears_the_shape() {
        let s = plain();
        let (l, t, r, b) = s.bounding_rect(4, 2000, 1200);
        assert_eq!((l, t, r, b), (-4, -4, 104, 44), "widened by the margin on every side, no ears here");
        // nothing of the shape, corners included, sits outside this rect
        for &(x, y) in &[(0, 0), (100, 0), (0, 40), (100, 40), (50, 20)] {
            assert!(l <= x && x <= r && t <= y && y <= b);
        }
        assert!(r < 2000 && b < 1200, "nowhere near the whole oversized window (#35)");
    }

    #[test]
    fn the_bounding_rect_reaches_past_x0_and_x1_for_the_ears() {
        let s = Shape { x0: 50, y0: 0, x1: 150, y1: 40, top: 0, bottom: 0, ear: 16 };
        let (l, t, r, b) = s.bounding_rect(2, 2000, 1200);
        assert_eq!((l, t, r, b), (50 - 16 - 2, -2, 150 + 16 + 2, 42));
    }

    #[test]
    fn the_bounding_rect_never_claims_more_than_the_window_has_and_never_turns_inside_out() {
        let s = Shape { x0: -5, y0: -5, x1: 100, y1: 40, top: 20, bottom: 20, ear: 0 };
        let (l, t, r, b) = s.bounding_rect(10, 90, 30);
        // a side that widens past 0 is left as it is (Windows clips that on its own); the far edge never exceeds the window
        assert!(l <= r && r <= 90);
        assert!(t <= b && b <= 30);
    }

    #[test]
    fn a_margin_of_zero_still_clamps_to_a_window_smaller_than_the_shape() {
        let s = plain();
        assert_eq!(s.bounding_rect(0, 60, 20), (0, 0, 60, 20));
    }
}
