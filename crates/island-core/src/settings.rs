//! rustyisland's settings: one small TOML file, every field optional (a missing or unreadable field takes its default,
//! and a value out of range is pulled back into range, so a hand-edited file can never break the island).

use serde::{Deserialize, Serialize};

pub use crate::media::FilterMode;
use crate::media::AppFilter;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Style {
    /// Flush with the top edge of the screen, like the MacBook's notch: square at the top, round at the bottom.
    #[default]
    Notch,
    /// A floating capsule with a gap to the top edge, round all over.
    Pill,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Backdrop {
    /// rustyisland's own live glass: bends and frosts what is behind it (rustyfiles' HyperGlass engine).
    #[default]
    HyperGlass,
    Mica,
    MicaAlt,
    Acrylic,
    /// Opaque black (what a hardware notch looks like).
    Solid,
}

impl Backdrop {
    pub const ALL: [Backdrop; 5] = [Backdrop::HyperGlass, Backdrop::Mica, Backdrop::MicaAlt, Backdrop::Acrylic, Backdrop::Solid];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Monitor {
    /// The monitor Windows calls the main one.
    #[default]
    Primary,
    /// The monitor the pointer is on when it reaches the top edge.
    FollowPointer,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub style: Style,
    pub backdrop: Backdrop,
    pub monitor: Monitor,
    /// How big everything is, in percent of the default (60 to 110).
    pub size_percent: u32,
    /// The pill's gap to the top edge, in px at 100 % (0 to 48). The notch ignores it.
    pub pill_gap: u32,
    /// Opens when the pointer rests on it; false: opens on click only.
    pub open_on_hover: bool,
    /// How long the pointer must rest before it opens, in ms (0 to 1000).
    pub hover_delay_ms: u32,
    /// How long after the pointer leaves it closes, in ms (0 to 3000).
    pub close_delay_ms: u32,
    /// Slides away while a program is full screen (a video, a game) and comes back after.
    pub hide_on_fullscreen: bool,
    /// Also slides away while a window is maximized. Off by default.
    pub hide_on_maximized: bool,
    /// Windows' own toasts are shown in the island. The user must turn Windows' pop-ups off to avoid doubles.
    pub notifications: bool,
    /// How long a new notification shows in the closed island, in seconds (2 to 15).
    pub notification_seconds: u32,
    pub music: bool,
    /// When a player starts (a video in the browser, say), the others that were playing are paused.
    pub music_pause_others: bool,
    /// The closed island turns into the mini player for a few seconds when the song changes, even while paused.
    pub mini_on_change: bool,
    /// Which players the music tab may show: everything, only the listed ones, or everything but the listed ones.
    pub music_filter: FilterMode,
    /// The players named in the filter (`Spotify.exe`, `Chrome`, ...); a name matches a player however Windows spells it.
    pub music_apps: Vec<String>,
    pub clipboard: bool,
    /// How many clipboard entries are kept (10 to 500). Pinned ones are never dropped.
    pub clipboard_max: u32,
    /// Writes the clipboard history to disk so it survives a restart. Off by default: copied text can be a password.
    pub clipboard_persist: bool,
    pub start_with_windows: bool,
    /// Quits when rustyfiles does (it is the program that opens the island from its add-on page).
    pub close_with_rustyfiles: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            style: Style::Notch,
            backdrop: Backdrop::HyperGlass,
            monitor: Monitor::Primary,
            size_percent: 100,
            pill_gap: 8,
            open_on_hover: true,
            hover_delay_ms: 180,
            close_delay_ms: 350,
            hide_on_fullscreen: true,
            hide_on_maximized: false,
            notifications: true,
            notification_seconds: 5,
            music: true,
            music_pause_others: false,
            mini_on_change: true,
            music_filter: FilterMode::Off,
            music_apps: Vec::new(),
            clipboard: true,
            clipboard_max: 100,
            clipboard_persist: false,
            start_with_windows: false,
            close_with_rustyfiles: false,
        }
    }
}

impl Settings {
    /// Every number pulled into its range.
    pub fn sanitized(mut self) -> Settings {
        self.size_percent = self.size_percent.clamp(60, 110);
        self.pill_gap = self.pill_gap.min(48);
        self.hover_delay_ms = self.hover_delay_ms.min(1000);
        self.close_delay_ms = self.close_delay_ms.min(3000);
        self.notification_seconds = self.notification_seconds.clamp(2, 15);
        self.clipboard_max = self.clipboard_max.clamp(10, 500);
        self
    }

    /// Reads settings text. A file that is not valid TOML gives the defaults (the caller logs it); a field of the wrong type
    /// is the reason the whole file is refused by serde, so the error says which.
    pub fn parse(text: &str) -> Result<Settings, String> {
        toml::from_str::<Settings>(text).map(Settings::sanitized).map_err(|e| e.to_string())
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }

    pub fn music_app_filter(&self) -> AppFilter {
        AppFilter::new(self.music_filter, self.music_apps.clone())
    }

    /// The tabs that are switched on, in the order they are shown.
    pub fn tabs(&self) -> Vec<crate::state::Tab> {
        use crate::state::Tab;
        let mut v = Vec::new();
        if self.music {
            v.push(Tab::Music);
        }
        if self.notifications {
            v.push(Tab::Notifications);
        }
        if self.clipboard {
            v.push(Tab::Clipboard);
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_gives_defaults() {
        assert_eq!(Settings::parse("").unwrap(), Settings::default());
    }

    #[test]
    fn partial_file_keeps_other_defaults() {
        let s = Settings::parse("style = \"pill\"\nbackdrop = \"mica-alt\"\n").unwrap();
        assert_eq!(s.style, Style::Pill);
        assert_eq!(s.backdrop, Backdrop::MicaAlt);
        assert!(s.open_on_hover);
        assert_eq!(s.size_percent, 100);
    }

    #[test]
    fn out_of_range_values_are_pulled_in() {
        let s = Settings::parse("size_percent = 900\npill_gap = 400\nclipboard_max = 1\nnotification_seconds = 0\nhover_delay_ms = 99999\n").unwrap();
        assert_eq!((s.size_percent, s.pill_gap, s.clipboard_max, s.notification_seconds, s.hover_delay_ms), (110, 48, 10, 2, 1000));
    }

    #[test]
    fn wrong_type_is_an_error_not_a_panic() {
        assert!(Settings::parse("size_percent = \"big\"").is_err());
        assert!(Settings::parse("backdrop = \"plasma\"").is_err());
    }

    #[test]
    fn round_trips() {
        let s = Settings { style: Style::Pill, backdrop: Backdrop::Acrylic, music: false, ..Settings::default() };
        assert_eq!(Settings::parse(&s.to_toml()).unwrap(), s);
    }

    #[test]
    fn music_filter_and_pause_others_read_from_the_file() {
        let s = Settings::parse("music_pause_others = true\nmusic_filter = \"block\"\nmusic_apps = [\"chrome\", \"msedge\"]\n").unwrap();
        assert!(s.music_pause_others);
        let f = s.music_app_filter();
        assert!(!f.allows("Chrome") && f.allows("Spotify.exe"));
        assert!(!Settings::default().music_pause_others, "off until asked for: it pauses other programs");
        assert!(Settings::parse("music_filter = \"sometimes\"").is_err());
    }

    #[test]
    fn tabs_follow_the_switches() {
        use crate::state::Tab;
        let s = Settings { music: false, ..Settings::default() };
        assert_eq!(s.tabs(), vec![Tab::Notifications, Tab::Clipboard]);
        let none = Settings { music: false, notifications: false, clipboard: false, ..Settings::default() };
        assert!(none.tabs().is_empty());
    }
}
