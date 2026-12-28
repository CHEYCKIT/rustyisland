//! Live glass behind the island's SHAPE for HyperGlass, Acrylic, Mica, and Mica Alt:
//! rustyfiles' `rf-glass` engine draws inside the island shape using per-backdrop `LookParams` and `GlassEffects`
//! (never a DWM material that would fill the whole window or turn grey on a non-activating tool window).
//!
//! The engine reports from its own thread. The caller looks at [`ShapeGlass::poll`] every 50 ms while it starts and every 500 ms
//! after, so a glass lost later (a removed graphics device) is noticed.

use island_core::settings::{Backdrop, Style};
use rf_glass::{GlassEffects, GlassOptions, GlassState, LookParams};

#[derive(Debug, PartialEq, Eq)]
pub enum Poll {
    Stop,
    Starting,
    Running,
    Failed,
}

#[derive(Default)]
pub struct ShapeGlass {
    hwnd: isize,
    running: bool,
    failure: Option<String>,
    last: Option<GlassOptions>,
    last_dark: Option<bool>,
}

/// The options for a shape: `rect` is x, y, w, h in DEVICE px from the client area's corner, `radius` in device px.
/// `ear` is `[size, top]` in device px for a notch's concave shoulder curves ([`GlassOptions::notch_ear`]).
/// No engine shadow is drawn so the exact rounded window region never clips a dead shadow margin or steals clicks.
pub fn options(dark: bool, rect: [f32; 4], radius: f32, ear: Option<[f32; 2]>) -> GlassOptions {
    GlassOptions {
        dark,
        radius_px: Some(radius.max(0.0)),
        cut_corners: true,
        shape: Some(rect),
        shadow: None,
        notch_ear: ear,
    }
}

/// Pure helper returning per-edge specular rim intensities `[left, top, right, bottom]`.
/// `HyperGlass` on a flush top `Notch` uses the bottom rim only: left/right rims stay `0.0` so
/// `rf-glass` never draws a specular highlight, inner dark line, or refraction pinch straight down
/// the vertical join `p.x = ±h.x` between the notch body and its concave ears.
pub(crate) fn rim_edges(backdrop: Backdrop, style: Style) -> [f32; 4] {
    if backdrop == Backdrop::HyperGlass {
        if style == Style::Notch { [0.0, 0.0, 0.0, 1.0] } else { [1.0; 4] }
    } else {
        [0.0; 4]
    }
}

/// Applies the optical look matching the chosen backdrop (`Solid` detaches glass separately).
/// `HyperGlass` matches `rustyfiles` 1-to-1: `custom` sliders (from `look.json`) or `LookParams::DEFAULT`,
/// with bottom-only specular rim on a flush top `Notch` (so the notch-ear join stays seamless) and all 4 edges on `Pill`.
pub fn apply_look(hwnd: isize, backdrop: Backdrop, style: Style, custom: Option<LookParams>) {
    if hwnd == 0 || backdrop == Backdrop::Solid {
        return;
    }
    let look = match backdrop {
        Backdrop::HyperGlass => custom.unwrap_or(LookParams::DEFAULT),
        Backdrop::Acrylic => LookParams { frost: 75.0, tint: 58.0, refraction: 20.0, saturation: 50.0 },
        Backdrop::Mica => LookParams { frost: 95.0, tint: 82.0, refraction: 0.0, saturation: 55.0 },
        Backdrop::MicaAlt => LookParams { frost: 90.0, tint: 70.0, refraction: 0.0, saturation: 60.0 },
        Backdrop::Solid => LookParams::DEFAULT,
    };
    rf_glass::set_look(look);
    rf_glass::set_effects(
        hwnd,
        GlassEffects {
            acrylic: if backdrop == Backdrop::Acrylic { 1.0 } else { 0.0 },
            rim_edges: rim_edges(backdrop, style),
            ..Default::default()
        },
    );
}

impl ShapeGlass {
    pub fn is_on(&self) -> bool {
        self.hwnd != 0
    }

    pub fn running(&self) -> bool {
        self.running
    }

    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    pub fn clear_failure(&mut self) {
        self.failure = None;
    }

    /// Attaches the glass. False when it cannot even start (the reason is in `failure()`); the island then draws its plain fill.
    pub fn start(&mut self, hwnd: isize, backdrop: Backdrop, style: Style, opts: GlassOptions, custom: Option<LookParams>) -> bool {
        self.stop();
        if hwnd == 0 {
            self.failure = Some("the window has no handle".into());
            return false;
        }
        if !rf_glass::attach_with(hwnd, opts) {
            self.failure = Some(match rf_glass::state(hwnd) {
                GlassState::Failed(why) => why,
                _ => "the glass engine did not start".into(),
            });
            rf_glass::detach(hwnd);
            return false;
        }
        self.hwnd = hwnd;
        self.last = Some(opts);
        self.last_dark = Some(opts.dark);
        apply_look(hwnd, backdrop, style, custom);
        true
    }

    /// Re-syncs the compositor visual after the window is unconcealed.
    pub fn shown(&self) {
        if self.hwnd != 0 {
            rf_glass::shown(self.hwnd);
        }
    }

    /// Wakes the glass engine on hover or state change so transitions stay responsive.
    pub fn wake(&self) {
        if self.hwnd != 0 {
            rf_glass::pointer_over(self.hwnd);
        }
    }

    /// Changes optical parameters for an already-attached glass window without restarting capture.
    pub fn set_look(&self, backdrop: Backdrop, style: Style, custom: Option<LookParams>) {
        if self.hwnd != 0 {
            apply_look(self.hwnd, backdrop, style, custom);
        }
    }

    /// Switches dark/light tint on the live glass.
    pub fn set_dark(&mut self, dark: bool) {
        if self.hwnd == 0 || self.last_dark == Some(dark) {
            return;
        }
        self.last_dark = Some(dark);
        rf_glass::set_dark(self.hwnd, dark);
    }

    /// Sends an empty shape so the engine stops capturing while the island is hidden.
    pub fn set_hidden(&mut self, dark: bool) {
        self.update(options(dark, [0.0; 4], 0.0, None));
    }

    /// The shape moved (or the tint changed). Calling it with what is set already costs nothing.
    pub fn update(&mut self, opts: GlassOptions) {
        if self.hwnd == 0 || self.last == Some(opts) {
            return;
        }
        self.last = Some(opts);
        self.last_dark = Some(opts.dark);
        rf_glass::pointer_over(self.hwnd);
        rf_glass::set_options(self.hwnd, opts);
    }

    pub fn poll(&mut self) -> Poll {
        if self.hwnd == 0 {
            return Poll::Stop;
        }
        match rf_glass::state(self.hwnd) {
            GlassState::Failed(why) => {
                crate::win::log::log(&format!("HyperGlass gave up on the island, it is drawn solid: {why}"));
                self.stop();
                self.failure = Some(why);
                Poll::Failed
            }
            GlassState::Off => Poll::Stop,
            GlassState::Starting => Poll::Starting,
            GlassState::Running => {
                self.running = true;
                Poll::Running
            }
        }
    }

    pub fn stop(&mut self) {
        if self.hwnd != 0 {
            rf_glass::detach(self.hwnd);
        }
        self.hwnd = 0;
        self.running = false;
        self.last = None;
        self.last_dark = None;
    }
}

impl Drop for ShapeGlass {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rim_edges_avoid_notch_ear_seam() {
        assert_eq!(rim_edges(Backdrop::HyperGlass, Style::Notch), [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(rim_edges(Backdrop::HyperGlass, Style::Pill), [1.0; 4]);
        for backdrop in [Backdrop::Acrylic, Backdrop::Mica, Backdrop::MicaAlt, Backdrop::Solid] {
            for style in [Style::Notch, Style::Pill] {
                assert_eq!(rim_edges(backdrop, style), [0.0; 4]);
            }
        }
    }
}
