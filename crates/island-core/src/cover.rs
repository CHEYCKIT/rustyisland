//! Decides whether the foreground window covers the screen: full screen (video, game) or only maximized.
//! Pure geometry, so it is tested here; `rustyisland::win::cover` gathers the numbers from Windows.

/// A rectangle in screen pixels (right and bottom are exclusive, like Windows' RECT).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Rect { left, top, right, bottom }
    }

    /// True when `self` reaches at least to every edge of `other`.
    pub fn covers(&self, other: &Rect) -> bool {
        self.left <= other.left && self.top <= other.top && self.right >= other.right && self.bottom >= other.bottom
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Cover {
    #[default]
    None,
    Maximized,
    FullScreen,
}

/// What the foreground window looks like to the island.
#[derive(Clone, Copy, Debug)]
pub struct Foreground {
    pub window: Rect,
    /// The whole monitor the window is mostly on.
    pub monitor: Rect,
    /// `IsZoomed`.
    pub zoomed: bool,
    /// The desktop, the taskbar, the island itself, or a cloaked / invisible window: never counts.
    pub ignored: bool,
    /// Windows says a full-screen program runs (`SHQueryUserNotificationState`: busy, D3D full screen, presentation).
    pub shell_says_full_screen: bool,
    /// The window has a title bar (`WS_CAPTION`). A program that is really full screen has none.
    pub has_caption: bool,
    /// A `WS_POPUP` window without a sizing frame (`WS_THICKFRAME`): how borderless-windowed games are made. Some (SDL, Source 2)
    /// keep the `WS_CAPTION` bits and even the zoomed state while covering the monitor, so those two prove nothing for it (#21).
    pub borderless_popup: bool,
}

/// A window that covers its whole monitor is full screen, even when it is not styled as maximized (borderless games).
/// A maximized window stops at the taskbar, so it does not cover the monitor and counts as `Maximized`.
pub fn classify(f: &Foreground) -> Cover {
    if f.ignored {
        return Cover::None;
    }
    // A maximized window with a title bar is only maximized, even when it covers the whole monitor (taskbar set to hide itself,
    // or on another side): the island must stay for it. Only a window without a title bar is full screen.
    // A borderless popup that covers the monitor is a game or a video, whatever else its style bits say (#21).
    if f.borderless_popup && f.window.covers(&f.monitor) {
        return Cover::FullScreen;
    }
    if f.zoomed && f.has_caption {
        return Cover::Maximized;
    }
    if f.shell_says_full_screen || f.window.covers(&f.monitor) {
        return Cover::FullScreen;
    }
    if f.zoomed { Cover::Maximized } else { Cover::None }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: Rect = Rect { left: 0, top: 0, right: 1920, bottom: 1080 };

    fn fg(window: Rect, zoomed: bool) -> Foreground {
        Foreground { window, monitor: MON, zoomed, ignored: false, shell_says_full_screen: false, has_caption: zoomed, borderless_popup: false }
    }

    #[test]
    fn a_normal_window_covers_nothing() {
        assert_eq!(classify(&fg(Rect::new(100, 100, 900, 700), false)), Cover::None);
    }

    #[test]
    fn maximized_stops_at_the_taskbar() {
        assert_eq!(classify(&fg(Rect::new(0, 0, 1920, 1040), true)), Cover::Maximized);
    }

    #[test]
    fn maximized_window_with_invisible_borders_is_still_only_maximized() {
        // Windows 10 maximized windows extend 8 px past the work area on three sides, but not over the taskbar
        assert_eq!(classify(&fg(Rect::new(-8, -8, 1928, 1048), true)), Cover::Maximized);
    }

    #[test]
    fn maximized_over_a_hidden_taskbar_is_still_maximized() {
        // the window covers the whole monitor, but it has a title bar and is zoomed
        let mut f = fg(Rect::new(-8, -8, 1928, 1088), true);
        f.shell_says_full_screen = true;
        assert_eq!(classify(&f), Cover::Maximized);
    }

    #[test]
    fn borderless_game_covering_the_monitor_is_full_screen() {
        assert_eq!(classify(&fg(MON, false)), Cover::FullScreen);
    }

    #[test]
    fn a_borderless_popup_covering_the_monitor_is_full_screen_even_with_caption_bits_and_zoomed() {
        // borderless-windowed games that keep WS_CAPTION and report IsZoomed (#21)
        let mut f = fg(MON, true);
        f.borderless_popup = true;
        assert_eq!(classify(&f), Cover::FullScreen);
    }

    #[test]
    fn a_borderless_popup_that_does_not_cover_the_monitor_is_not_full_screen() {
        let mut f = fg(Rect::new(100, 100, 900, 700), false);
        f.borderless_popup = true;
        assert_eq!(classify(&f), Cover::None);
    }

    #[test]
    fn shell_report_wins() {
        let mut f = fg(Rect::new(0, 0, 800, 600), false);
        f.shell_says_full_screen = true;
        assert_eq!(classify(&f), Cover::FullScreen);
    }

    #[test]
    fn desktop_and_taskbar_never_count() {
        let mut f = fg(MON, false);
        f.ignored = true;
        f.shell_says_full_screen = true;
        assert_eq!(classify(&f), Cover::None);
    }
}
