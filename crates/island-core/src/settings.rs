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
    /// A closed island at the top of every monitor; a notification peeks on all of them.
    Every,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IdleNotch {
    #[default]
    Empty,
    Battery,
    Time,
    Date,
}

/// What the Timer tab shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TimerView {
    #[default]
    Timer,
    Stopwatch,
    Clock,
    /// One long countdown that holds notification pop-ups while it runs.
    Focus,
}

/// How the clipboard tab lists its entries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClipLayout {
    /// One compact line per entry.
    #[default]
    List,
    /// A card per entry with a longer preview.
    Card,
}

/// Visual style of the Music tab progress bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProgressStyle {
    /// Ripples while playing and lies flat when paused.
    #[default]
    Wave,
    /// Shimmering pixels behind a glowing head.
    Pixels,
    /// Glowing comet head that pulses on the audio beat and sheds sparks.
    Comet,
    /// Deterministic bar waveform of the song.
    SongShape,
    /// Plain progress line.
    Simple,
    /// Hearts along an elongated wave that fill one by one.
    Hearts,
}

impl ProgressStyle {
    pub fn next(self) -> Self {
        match self {
            ProgressStyle::Wave => ProgressStyle::Pixels,
            ProgressStyle::Pixels => ProgressStyle::Comet,
            ProgressStyle::Comet => ProgressStyle::SongShape,
            ProgressStyle::SongShape => ProgressStyle::Simple,
            ProgressStyle::Simple => ProgressStyle::Hearts,
            ProgressStyle::Hearts => ProgressStyle::Wave,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub style: Style,
    pub backdrop: Backdrop,
    pub monitor: Monitor,
    /// How big everything is, in percent of the default (60 to 160).
    pub size_percent: u32,
    /// The pill's gap to the top edge, in px at 100 % (0 to 48). The notch ignores it.
    pub pill_gap: u32,
    /// Opens when the pointer rests on it; false: opens on click only.
    pub open_on_hover: bool,
    /// Open on this tab, or use the last selected tab when absent.
    pub default_tab: Option<crate::state::Tab>,
    /// How long the pointer must rest before it opens, in ms (0 to 1000).
    pub hover_delay_ms: u32,
    /// How long after the pointer leaves it closes, in ms (0 to 3000).
    pub close_delay_ms: u32,
    /// Slides away while a program is full screen (a video, a game) and comes back after.
    pub hide_on_fullscreen: bool,
    /// Also slides away while a window is maximized. Off by default.
    pub hide_on_maximized: bool,
    /// Keeps the closed island hidden until you hover the top wake strip (notifications, OSD, and new-song flashes still show).
    pub always_hide: bool,
    /// Hide the closed island while none of the allowed players is playing.
    pub hide_when_idle: bool,
    /// Keeps the closed island on screen even over full-screen programs and maximized windows (the opposite of the two hide
    /// switches and of "Always hide", which it overrides).
    pub always_show: bool,
    /// Legacy setting retained for backward-compatible TOML deserialization (tabs are always shown).
    #[serde(default = "default_true", skip_serializing)]
    pub notifications: bool,
    /// How long a new notification shows in the closed island, in seconds (2 to 15).
    pub notification_seconds: u32,
    /// Legacy setting retained for backward-compatible TOML deserialization (tabs are always shown).
    #[serde(default = "default_true", skip_serializing)]
    pub music: bool,
    /// Whether the blurred cover art wash shows behind the Music player tab.
    pub music_blur: bool,
    /// Visual style of the Music tab progress bar.
    pub progress_style: ProgressStyle,
    /// What the closed notch displays when idle (no music, timer, upcoming event, or OSD).
    pub idle_notch: IdleNotch,
    /// The widgets the idle notch shows side by side (Date + Time + Battery, ...). Empty: falls back to `idle_notch`.
    pub idle_widgets: Vec<IdleNotch>,
    /// The island's own sound for a new notification (#27), for those who turn Windows' banners off. Off by default:
    /// with banners on, Windows already plays one.
    pub notification_sound: bool,
    /// The Timer tab's current view (Timer, Stopwatch, Clock or Focus).
    pub timer_view: TimerView,
    /// Clipboard entries as one-line rows or as cards.
    pub clip_layout: ClipLayout,
    /// When a player starts (a video in the browser, say), the others that were playing are paused.
    pub music_pause_others: bool,
    /// Briefly shows the mini player when the song changes while paused or hidden by a maximized window (never over full screen).
    pub mini_on_change: bool,
    /// Which players the music tab may show: everything, only the listed ones, or everything but the listed ones.
    pub music_filter: FilterMode,
    /// The players named in the filter (`Spotify.exe`, `Chrome`, ...); a name matches a player however Windows spells it.
    pub music_apps: Vec<String>,
    /// Legacy setting retained for backward-compatible TOML deserialization (tabs are always shown).
    #[serde(default = "default_true", skip_serializing)]
    pub clipboard: bool,
    /// How many clipboard entries are kept (10 to 500). Pinned ones are never dropped.
    pub clipboard_max: u32,
    /// Writes the clipboard history to disk so it survives a restart. Off by default: copied text can be a password.
    pub clipboard_persist: bool,
    pub start_with_windows: bool,
    /// Quits when rustyfiles exits.
    pub close_with_rustyfiles: bool,
    /// Fewer and shorter movements.
    pub reduce_motion: bool,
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
            default_tab: None,
            hover_delay_ms: 180,
            close_delay_ms: 350,
            hide_on_fullscreen: true,
            hide_on_maximized: false,
            always_hide: false,
            hide_when_idle: false,
            always_show: false,
            notifications: true,
            notification_seconds: 5,
            music: true,
            music_blur: true,
            progress_style: ProgressStyle::Wave,
            idle_notch: IdleNotch::Empty,
            idle_widgets: Vec::new(),
            notification_sound: false,
            timer_view: TimerView::Timer,
            clip_layout: ClipLayout::List,
            music_pause_others: false,
            mini_on_change: true,
            music_filter: FilterMode::Off,
            music_apps: Vec::new(),
            clipboard: true,
            clipboard_max: 100,
            clipboard_persist: false,
            start_with_windows: false,
            close_with_rustyfiles: false,
            reduce_motion: false,
        }
    }
}

impl Settings {
    /// Keep the selected widgets so turning Hide off can restore them.
    pub fn toggle_hide_idle(&mut self) {
        self.hide_when_idle = !self.hide_when_idle;
        if self.hide_when_idle {
            self.always_hide = false;
            self.always_show = false;
        }
    }

    pub fn hide_at_rest(&self, playing: bool) -> bool {
        !self.always_show && (self.always_hide || (self.hide_when_idle && !playing))
    }

    /// Every number pulled into its range.
    pub fn sanitized(mut self) -> Settings {
        self.size_percent = self.size_percent.clamp(60, 160);
        self.pill_gap = self.pill_gap.min(48);
        self.hover_delay_ms = self.hover_delay_ms.min(1000);
        self.close_delay_ms = self.close_delay_ms.min(3000);
        self.notification_seconds = self.notification_seconds.clamp(2, 15);
        self.clipboard_max = self.clipboard_max.clamp(10, 500);
        if self.always_show {
            self.always_hide = false;
        }
        if self.always_hide || self.always_show {
            self.hide_when_idle = false;
        }
        self.idle_widgets.retain(|w| *w != IdleNotch::Empty);
        let mut seen = Vec::new();
        self.idle_widgets.retain(|w| {
            let new = !seen.contains(w);
            seen.push(*w);
            new
        });
        if self.idle_widgets.is_empty() && self.idle_notch != IdleNotch::Empty {
            self.idle_widgets = vec![self.idle_notch];
        }
        self
    }

    /// Turns an idle widget on or off (`Empty` clears them all). The legacy single choice follows the first one.
    pub fn toggle_idle_widget(&mut self, w: IdleNotch) {
        if self.hide_when_idle {
            self.idle_widgets.clear();
            self.hide_when_idle = false;
        }
        if w == IdleNotch::Empty {
            self.idle_widgets.clear();
        } else if let Some(i) = self.idle_widgets.iter().position(|x| *x == w) {
            self.idle_widgets.remove(i);
        } else {
            self.idle_widgets.push(w);
        }
        self.idle_notch = self.idle_widgets.first().copied().unwrap_or(IdleNotch::Empty);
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

    /// The main tabs, always shown in order.
    pub fn tabs(&self) -> Vec<crate::state::Tab> {
        use crate::state::Tab;
        vec![Tab::Music, Tab::Calendar, Tab::Timer, Tab::Notifications, Tab::Clipboard, Tab::Devices]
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
        assert!(s.music_blur);
        assert_eq!(s.idle_notch, IdleNotch::Empty);
        assert_eq!(s.size_percent, 100);
    }

    #[test]
    fn idle_widgets_migrate_from_the_single_choice_and_toggle() {
        let s = Settings::parse("idle_notch = \"time\"\n").unwrap();
        assert_eq!(s.idle_widgets, vec![IdleNotch::Time]);
        let mut s = s;
        s.toggle_idle_widget(IdleNotch::Date);
        s.toggle_idle_widget(IdleNotch::Battery);
        assert_eq!(s.idle_widgets, vec![IdleNotch::Time, IdleNotch::Date, IdleNotch::Battery]);
        s.toggle_idle_widget(IdleNotch::Time);
        assert_eq!(s.idle_notch, IdleNotch::Date);
        let back = Settings::parse(&s.to_toml()).unwrap();
        assert_eq!(back.idle_widgets, vec![IdleNotch::Date, IdleNotch::Battery]);
        s.toggle_idle_widget(IdleNotch::Empty);
        assert!(s.idle_widgets.is_empty() && s.idle_notch == IdleNotch::Empty);
        assert!(Settings::parse(&s.to_toml()).unwrap().idle_widgets.is_empty());
    }

    #[test]
    fn always_show_wins_over_always_hide() {
        let s = Settings::parse("always_hide = true\nalways_show = true\n").unwrap();
        assert!(s.always_show && !s.always_hide);
    }

    #[test]
    fn out_of_range_values_are_pulled_in() {
        let s = Settings::parse("size_percent = 900\npill_gap = 400\nclipboard_max = 1\nnotification_seconds = 0\nhover_delay_ms = 99999\n").unwrap();
        assert_eq!((s.size_percent, s.pill_gap, s.clipboard_max, s.notification_seconds, s.hover_delay_ms), (160, 48, 10, 2, 1000));
    }

    #[test]
    fn wrong_type_is_an_error_not_a_panic() {
        assert!(Settings::parse("size_percent = \"big\"").is_err());
        assert!(Settings::parse("backdrop = \"plasma\"").is_err());
        assert!(Settings::parse("idle_notch = \"weather\"").is_err());
    }

    #[test]
    fn round_trips() {
        let s = Settings {
            style: Style::Pill,
            backdrop: Backdrop::Acrylic,
            music_blur: false,
            progress_style: ProgressStyle::Hearts,
            idle_notch: IdleNotch::Battery,
            idle_widgets: vec![IdleNotch::Battery],
            mini_on_change: false,
            close_with_rustyfiles: true,
            ..Settings::default()
        };
        let toml_text = s.to_toml();
        assert!(!toml_text.contains("\nmusic ="), "legacy tab bool omitted on save");
        assert!(!toml_text.contains("\nnotifications ="));
        assert!(!toml_text.contains("\nclipboard ="));
        assert_eq!(Settings::parse(&toml_text).unwrap(), s);
    }

    #[test]
    fn idle_notch_variants_round_trip() {
        for mode in [IdleNotch::Empty, IdleNotch::Battery, IdleNotch::Time, IdleNotch::Date] {
            let s = Settings { idle_notch: mode, ..Settings::default() };
            assert_eq!(Settings::parse(&s.to_toml()).unwrap().idle_notch, mode);
        }
    }

    #[test]
    fn default_tab_is_optional_and_round_trips_for_every_tab() {
        let mut s = Settings::parse("").unwrap();
        assert_eq!(s.default_tab, None);
        for tab in s.tabs().into_iter().chain([crate::state::Tab::Settings]) {
            s.default_tab = Some(tab);
            assert_eq!(Settings::parse(&s.to_toml()).unwrap().default_tab, Some(tab));
        }
        s.default_tab = None;
        assert!(!s.to_toml().contains("default_tab"));
    }

    #[test]
    fn hide_idle_tracks_playback_and_preserves_widgets() {
        let mut s = Settings::parse("always_hide = true").unwrap();
        s.toggle_idle_widget(IdleNotch::Time);
        s.toggle_hide_idle();
        let mut s = Settings::parse(&s.to_toml()).unwrap();
        assert!(s.hide_when_idle && !s.always_hide);
        assert!(s.hide_at_rest(false));
        assert!(!s.hide_at_rest(true));
        s.toggle_hide_idle();
        assert_eq!(s.idle_widgets, vec![IdleNotch::Time]);
        assert!(!s.hide_at_rest(false));
        s.toggle_hide_idle();
        s.toggle_idle_widget(IdleNotch::Empty);
        assert!(!s.hide_when_idle);
    }

    #[test]
    fn idle_hide_respects_other_visibility_choices() {
        let mut s = Settings::parse("always_show = true").unwrap();
        assert!(!s.hide_when_idle);
        s.toggle_hide_idle();
        assert!(s.hide_when_idle && !s.always_show);
        s.toggle_idle_widget(IdleNotch::Battery);
        assert!(!s.hide_when_idle);
        assert_eq!(s.idle_widgets, vec![IdleNotch::Battery]);

        let hidden = Settings::parse("always_hide = true\nhide_when_idle = true").unwrap();
        assert!(!hidden.hide_when_idle && hidden.hide_at_rest(true));
        let shown = Settings::parse("always_show = true\nhide_when_idle = true").unwrap();
        assert!(!shown.hide_when_idle && !shown.hide_at_rest(false));
    }

    #[test]
    fn always_hide_round_trips() {
        assert!(!Settings::default().always_hide);
        let s = Settings { always_hide: true, ..Settings::default() };
        assert!(Settings::parse(&s.to_toml()).unwrap().always_hide);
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
    fn all_tabs_are_always_enabled_even_with_legacy_toml() {
        use crate::state::Tab;
        let legacy = Settings::parse("music = false\nnotifications = false\nclipboard = false\n").unwrap();
        assert_eq!(legacy.tabs(), vec![Tab::Music, Tab::Calendar, Tab::Timer, Tab::Notifications, Tab::Clipboard, Tab::Devices]);
        assert_eq!(Settings::default().tabs(), vec![Tab::Music, Tab::Calendar, Tab::Timer, Tab::Notifications, Tab::Clipboard, Tab::Devices]);
    }
}
