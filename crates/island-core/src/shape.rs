//! The island's own rounded silhouette (#23): a pure, testable point-in-shape test that the Windows side uses for
//! hit-testing only. What is drawn is never clipped to this — DirectComposition's own alpha, already anti-aliased
//! by the GPU, decides that on its own. A click outside this shape falls through to whatever is beneath it.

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
}
