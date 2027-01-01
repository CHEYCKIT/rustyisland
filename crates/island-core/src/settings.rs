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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Monitor {
    /// The monitor Windows calls the main one.
    #[default]
    Primary,
    /// The monitor the pointer is on when it reaches the top edge.
    FollowPointer,
    /// A closed island at the top of every monitor; a notification peeks on all of them.
    Every,
    /// One specific monitor by its 1-based position sorted left-to-right, top-to-bottom.
    Specific(usize),
}

impl Monitor {
    /// Cycles through the monitor modes, including each connected display when two or more are present (#46).
    pub fn next(self, display_count: usize) -> Self {
        match self {
            Monitor::Primary => Monitor::FollowPointer,
            Monitor::FollowPointer => Monitor::Every,
            Monitor::Every => {
                if display_count >= 2 {
                    Monitor::Specific(1)
                } else {
                    Monitor::Primary
                }
            }
            Monitor::Specific(n) => {
                if n < display_count {
                    Monitor::Specific(n + 1)
                } else {
                    Monitor::Primary
                }
            }
        }
    }
}

impl Serialize for Monitor {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Monitor::Primary => s.serialize_str("primary"),
            Monitor::FollowPointer => s.serialize_str("follow-pointer"),
            Monitor::Every => s.serialize_str("every"),
            Monitor::Specific(n) => s.serialize_str(&format!("display-{n}")),
        }
    }
}

impl<'de> Deserialize<'de> for Monitor {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(d)?;
        match raw.as_str() {
            "primary" => Ok(Monitor::Primary),
            "follow-pointer" => Ok(Monitor::FollowPointer),
            "every" => Ok(Monitor::Every),
            other => {
                if let Some(num) = other.strip_prefix("display-") {
                    if let Ok(n) = num.parse::<usize>()
                        && n >= 1
                    {
                        return Ok(Monitor::Specific(n));
                    }
                }
                Err(serde::de::Error::custom(format!("unknown monitor value: {raw}")))
            }
        }
    }
}

/// Maximum number of widgets shown simultaneously on the idle notch.
pub const MAX_IDLE_WIDGETS: usize = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IdleNotch {
    #[default]
    Empty,
    Battery,
    Time,
    Date,
    /// Standalone live system telemetry (CPU, GPU, Network Down/Up); cannot be combined with other idle widgets.
    Info,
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

/// Visual style of the mini island audio visualizer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VisualizerStyle {
    /// Classic 4 vertical bars.
    #[default]
    Bars,
    /// 4-column segmented LED block stack.
    Blocks,
    /// Continuous animated sine ribbon.
    Wave,
    /// Bouncing peak dots with soft vertical trails.
    Dots,
    /// Concentric pulsing audio rings.
    Pulse,
    /// Hide the mini visualizer.
    Off,
}

impl VisualizerStyle {
    pub fn next(self) -> Self {
        match self {
            VisualizerStyle::Bars => VisualizerStyle::Blocks,
            VisualizerStyle::Blocks => VisualizerStyle::Wave,
            VisualizerStyle::Wave => VisualizerStyle::Dots,
            VisualizerStyle::Dots => VisualizerStyle::Pulse,
            VisualizerStyle::Pulse => VisualizerStyle::Off,
            VisualizerStyle::Off => VisualizerStyle::Bars,
        }
    }
}

/// Keeps the closed island in its idle state instead of expanding into mini-bars.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IdleMode {
    /// Show mini-bars normally (music, timers, upcoming calendar events).
    #[default]
    Off,
    /// Stay idle for music, timers, and calendar events (still flashes on new song if `mini_on_change` is on).
    Always,
    /// Stay idle only for music playback (still flashes on new song if `mini_on_change` is on).
    Music,
}

impl IdleMode {
    pub fn next(self) -> Self {
        match self {
            IdleMode::Off => IdleMode::Always,
            IdleMode::Always => IdleMode::Music,
            IdleMode::Music => IdleMode::Off,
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
    /// Keeps the closed island on screen even over full-screen programs and maximized windows (the opposite of the two hide
    /// switches and of "Always hide", which it overrides).
    pub always_show: bool,
    /// Keeps the closed island idle even while music (or timers/calendar) are active.
    pub idle_mode: IdleMode,
    /// Show control OSD popups (volume, brightness, lock keys, mic) while hidden in fullscreen (settings.toml escape hatch).
    #[serde(default = "default_true")]
    pub fullscreen_osd: bool,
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
    /// Visual style of the mini island audio visualizer.
    pub visualizer_style: VisualizerStyle,
    /// What the closed notch displays when idle (no music, timer, upcoming event, or OSD).
    pub idle_notch: IdleNotch,
    /// The widgets the idle notch shows side by side (Date + Time + Battery, ...). Empty: falls back to `idle_notch`.
    pub idle_widgets: Vec<IdleNotch>,
    /// The island's own sound for a new notification (#27), for those who turn Windows' banners off. Off by default:
    /// with banners on, Windows already plays one.
    pub notification_sound: bool,
    /// Show notification pop-up peeks (toggled from the Notifications tab). When false, notifications are still logged.
    pub notification_popups: bool,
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
    /// RustyIsland's own warm amber typography and text palette (magic wand button in Settings).
    pub rusty_theme: bool,
    /// Main tabs hidden from the tab bar by key (`music`, `calendar`, `timer`, `notifications`, `clipboard`, `shelf`, `devices`).
    pub hidden_tabs: Vec<String>,
    /// Optional default main tab key (`music`, `calendar`, ...); closing the island resets back to this tab for the next hover.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_tab: Option<String>,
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
            always_hide: false,
            always_show: false,
            idle_mode: IdleMode::Off,
            fullscreen_osd: true,
            notifications: true,
            notification_seconds: 5,
            music: true,
            music_blur: true,
            progress_style: ProgressStyle::Wave,
            visualizer_style: VisualizerStyle::Bars,
            idle_notch: IdleNotch::Empty,
            idle_widgets: Vec::new(),
            notification_sound: false,
            notification_popups: true,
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
            rusty_theme: false,
            hidden_tabs: Vec::new(),
            default_tab: None,
        }
    }
}

impl Settings {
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
        self.idle_widgets.retain(|w| *w != IdleNotch::Empty);
        let mut seen = Vec::new();
        self.idle_widgets.retain(|w| {
            let new = !seen.contains(w);
            seen.push(*w);
            new
        });
        if self.idle_widgets.contains(&IdleNotch::Info) {
            self.idle_widgets = vec![IdleNotch::Info];
        } else {
            self.idle_widgets.truncate(MAX_IDLE_WIDGETS);
        }
        if self.idle_widgets.is_empty() && self.idle_notch != IdleNotch::Empty {
            self.idle_widgets = vec![self.idle_notch];
        }
        let mut kept = Vec::new();
        for k in &self.hidden_tabs {
            let norm = k.trim().to_lowercase();
            if Self::ALL_MAIN_TABS.iter().any(|&t| Self::tab_key(t) == Some(norm.as_str()))
                && !kept.contains(&norm)
            {
                kept.push(norm);
            }
        }
        if kept.len() >= Self::ALL_MAIN_TABS.len() {
            kept.clear();
        }
        self.default_tab = self
            .default_tab
            .as_deref()
            .map(|k| k.trim().to_lowercase())
            .filter(|k| Self::ALL_MAIN_TABS.iter().any(|&t| Self::tab_key(t) == Some(k.as_str())));
        if let Some(def) = &self.default_tab {
            kept.retain(|h| h != def);
        }
        self.hidden_tabs = kept;
        self
    }

    /// Turns an idle widget on or off (`Empty` clears them all). At most [`MAX_IDLE_WIDGETS`] may be active at once.
    /// The legacy single choice follows the first one.
    pub fn idle_info_active(&self) -> bool {
        self.idle_widgets.contains(&IdleNotch::Info)
            || (self.idle_widgets.is_empty() && self.idle_notch == IdleNotch::Info)
    }

    pub fn toggle_idle_widget(&mut self, w: IdleNotch) {
        if w == IdleNotch::Empty {
            self.idle_widgets.clear();
        } else if w == IdleNotch::Info {
            if self.idle_widgets == [IdleNotch::Info] {
                self.idle_widgets.clear();
            } else {
                self.idle_widgets = vec![IdleNotch::Info];
            }
        } else {
            self.idle_widgets.retain(|x| *x != IdleNotch::Info);
            if let Some(i) = self.idle_widgets.iter().position(|x| *x == w) {
                self.idle_widgets.remove(i);
            } else if self.idle_widgets.len() < MAX_IDLE_WIDGETS {
                self.idle_widgets.push(w);
            }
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

    /// All hideable main tabs in display order (`Settings` is always shown).
    pub const ALL_MAIN_TABS: [crate::state::Tab; 7] = {
        use crate::state::Tab;
        [Tab::Music, Tab::Calendar, Tab::Timer, Tab::Notifications, Tab::Clipboard, Tab::Shelf, Tab::Devices]
    };

    /// Stable config key for a main tab (`None` for `Tab::Settings`, which cannot be hidden).
    pub fn tab_key(tab: crate::state::Tab) -> Option<&'static str> {
        use crate::state::Tab;
        match tab {
            Tab::Music => Some("music"),
            Tab::Calendar => Some("calendar"),
            Tab::Timer => Some("timer"),
            Tab::Notifications => Some("notifications"),
            Tab::Clipboard => Some("clipboard"),
            Tab::Shelf => Some("shelf"),
            Tab::Devices => Some("devices"),
            Tab::Settings => None,
        }
    }

    pub fn tab_from_key(key: &str) -> Option<crate::state::Tab> {
        let norm = key.trim().to_lowercase();
        Self::ALL_MAIN_TABS
            .iter()
            .copied()
            .find(|&t| Self::tab_key(t) == Some(norm.as_str()))
    }

    /// The configured default main tab, if set and enabled.
    pub fn default_tab(&self) -> Option<crate::state::Tab> {
        let tab = self.default_tab.as_deref().and_then(Self::tab_from_key)?;
        self.tab_shown(tab).then_some(tab)
    }

    pub fn is_default_tab(&self, tab: crate::state::Tab) -> bool {
        self.default_tab() == Some(tab)
    }

    /// Whether `tab` is currently shown in the tab bar (`Tab::Settings` is always shown).
    pub fn tab_shown(&self, tab: crate::state::Tab) -> bool {
        match Self::tab_key(tab) {
            Some(key) => !self.hidden_tabs.iter().any(|h| h == key),
            None => true,
        }
    }

    /// Triple-cycles a main tab: `Off -> On -> Default -> Off` (never hides `Settings` or the last visible main tab;
    /// if the last visible main tab is `Default`, cycling drops it back to `On`). Only one tab can be `Default`.
    pub fn toggle_tab(&mut self, tab: crate::state::Tab) {
        let Some(key) = Self::tab_key(tab) else { return };
        if let Some(i) = self.hidden_tabs.iter().position(|h| h == key) {
            // Off -> On
            self.hidden_tabs.remove(i);
        } else if self.default_tab.as_deref() == Some(key) {
            // Default -> Off (or On if this is the last visible main tab)
            self.default_tab = None;
            if self.tabs().len() > 1 {
                self.hidden_tabs.push(key.to_string());
            }
        } else {
            // On -> Default (exclusively)
            self.default_tab = Some(key.to_string());
        }
    }

    /// The main tabs currently shown, always in order.
    pub fn tabs(&self) -> Vec<crate::state::Tab> {
        let shown: Vec<crate::state::Tab> = Self::ALL_MAIN_TABS
            .iter()
            .copied()
            .filter(|&t| self.tab_shown(t))
            .collect();
        if shown.is_empty() {
            vec![crate::state::Tab::Music]
        } else {
            shown
        }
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
        assert_eq!(s.idle_widgets, vec![IdleNotch::Time, IdleNotch::Date]);
        // A 3rd idle widget is blocked (MAX_IDLE_WIDGETS = 2)
        s.toggle_idle_widget(IdleNotch::Battery);
        assert_eq!(s.idle_widgets, vec![IdleNotch::Time, IdleNotch::Date]);
        s.toggle_idle_widget(IdleNotch::Time);
        assert_eq!(s.idle_notch, IdleNotch::Date);
        s.toggle_idle_widget(IdleNotch::Battery);
        assert_eq!(s.idle_widgets, vec![IdleNotch::Date, IdleNotch::Battery]);
        let back = Settings::parse(&s.to_toml()).unwrap();
        assert_eq!(back.idle_widgets, vec![IdleNotch::Date, IdleNotch::Battery]);
        // TOML with 3 widgets truncates down to 2
        let capped = Settings::parse("idle_widgets = [\"time\", \"date\", \"battery\"]\n").unwrap();
        assert_eq!(capped.idle_widgets, vec![IdleNotch::Time, IdleNotch::Date]);
        s.toggle_idle_widget(IdleNotch::Empty);
        assert!(s.idle_widgets.is_empty() && s.idle_notch == IdleNotch::Empty);
        assert!(Settings::parse(&s.to_toml()).unwrap().idle_widgets.is_empty());
    }

    #[test]
    fn rusty_theme_defaults_off_and_round_trips() {
        assert!(!Settings::default().rusty_theme);
        let s = Settings { rusty_theme: true, ..Settings::default() };
        assert!(Settings::parse(&s.to_toml()).unwrap().rusty_theme);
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
    fn always_hide_round_trips() {
        assert!(!Settings::default().always_hide);
        let s = Settings { always_hide: true, ..Settings::default() };
        assert!(Settings::parse(&s.to_toml()).unwrap().always_hide);
    }

    #[test]
    fn idle_mode_variants_round_trip_and_cycle() {
        assert_eq!(Settings::default().idle_mode, IdleMode::Off);
        assert_eq!(IdleMode::Off.next(), IdleMode::Always);
        assert_eq!(IdleMode::Always.next(), IdleMode::Music);
        assert_eq!(IdleMode::Music.next(), IdleMode::Off);
        for mode in [IdleMode::Off, IdleMode::Always, IdleMode::Music] {
            let s = Settings { idle_mode: mode, ..Settings::default() };
            assert_eq!(Settings::parse(&s.to_toml()).unwrap().idle_mode, mode);
        }
    }

    #[test]
    fn idle_info_is_exclusive_and_fullscreen_osd_round_trips() {
        let mut s = Settings::default();
        assert!(s.fullscreen_osd);
        s.toggle_idle_widget(IdleNotch::Time);
        s.toggle_idle_widget(IdleNotch::Date);
        assert_eq!(s.idle_widgets, vec![IdleNotch::Time, IdleNotch::Date]);

        s.toggle_idle_widget(IdleNotch::Info);
        assert_eq!(s.idle_widgets, vec![IdleNotch::Info]);
        assert!(s.idle_info_active());

        s.toggle_idle_widget(IdleNotch::Battery);
        assert_eq!(s.idle_widgets, vec![IdleNotch::Battery]);
        assert!(!s.idle_info_active());

        let parsed = Settings::parse(r#"idle_widgets = ["time", "date", "info"]
fullscreen_osd = false
"#).unwrap();
        assert_eq!(parsed.idle_widgets, vec![IdleNotch::Info]);
        assert!(parsed.idle_info_active());
        assert!(!parsed.fullscreen_osd);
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
        assert_eq!(legacy.tabs(), vec![Tab::Music, Tab::Calendar, Tab::Timer, Tab::Notifications, Tab::Clipboard, Tab::Shelf, Tab::Devices]);
        assert_eq!(Settings::default().tabs(), vec![Tab::Music, Tab::Calendar, Tab::Timer, Tab::Notifications, Tab::Clipboard, Tab::Shelf, Tab::Devices]);
    }

    #[test]
    fn specific_monitor_round_trips_and_cycles() {
        for m in [Monitor::Primary, Monitor::FollowPointer, Monitor::Every, Monitor::Specific(1), Monitor::Specific(2), Monitor::Specific(3)] {
            let s = Settings { monitor: m, ..Settings::default() };
            assert_eq!(Settings::parse(&s.to_toml()).unwrap().monitor, m);
        }
        assert!(Settings::parse("monitor = \"display-0\"").is_err());
        assert!(Settings::parse("monitor = \"display-x\"").is_err());

        // Single display skips Specific
        assert_eq!(Monitor::Primary.next(1), Monitor::FollowPointer);
        assert_eq!(Monitor::FollowPointer.next(1), Monitor::Every);
        assert_eq!(Monitor::Every.next(1), Monitor::Primary);

        // Two displays include display 1 & 2
        assert_eq!(Monitor::Every.next(2), Monitor::Specific(1));
        assert_eq!(Monitor::Specific(1).next(2), Monitor::Specific(2));
        assert_eq!(Monitor::Specific(2).next(2), Monitor::Primary);

        // Three displays
        assert_eq!(Monitor::Every.next(3), Monitor::Specific(1));
        assert_eq!(Monitor::Specific(1).next(3), Monitor::Specific(2));
        assert_eq!(Monitor::Specific(2).next(3), Monitor::Specific(3));
        assert_eq!(Monitor::Specific(3).next(3), Monitor::Primary);
    }

    #[test]
    fn hidden_tabs_toggle_and_round_trip() {
        use crate::state::Tab;
        let mut s = Settings::default();
        assert_eq!(s.tabs().len(), Settings::ALL_MAIN_TABS.len());
        assert_eq!(s.default_tab(), None);

        s.toggle_tab(Tab::Settings);
        assert!(s.tab_shown(Tab::Settings));
        assert_eq!(s.default_tab(), None);

        // On -> Default -> Off -> On
        s.toggle_tab(Tab::Clipboard);
        assert!(s.tab_shown(Tab::Clipboard));
        assert_eq!(s.default_tab(), Some(Tab::Clipboard));

        // Selecting another tab as Default replaces the previous Default exclusively
        s.toggle_tab(Tab::Calendar);
        assert_eq!(s.default_tab(), Some(Tab::Calendar));
        assert!(!s.is_default_tab(Tab::Clipboard));
        assert!(s.tab_shown(Tab::Clipboard));

        // Default -> Off
        s.toggle_tab(Tab::Calendar);
        assert!(!s.tab_shown(Tab::Calendar));
        assert_eq!(s.default_tab(), None);

        // Hide Shelf (On -> Default -> Off)
        s.toggle_tab(Tab::Shelf);
        s.toggle_tab(Tab::Shelf);
        assert!(!s.tab_shown(Tab::Shelf));
        assert_eq!(s.tabs().len(), Settings::ALL_MAIN_TABS.len() - 2);

        // Re-enabling a hidden tab (Off -> On) does not disturb an existing Default
        s.toggle_tab(Tab::Music);
        assert_eq!(s.default_tab(), Some(Tab::Music));
        s.toggle_tab(Tab::Shelf);
        assert!(s.tab_shown(Tab::Shelf));
        assert_eq!(s.default_tab(), Some(Tab::Music));

        let parsed = Settings::parse(&s.to_toml()).unwrap();
        assert_eq!(parsed.hidden_tabs, s.hidden_tabs);
        assert_eq!(parsed.default_tab, s.default_tab);
        assert_eq!(parsed.default_tab(), Some(Tab::Music));
        assert_eq!(parsed.tabs(), s.tabs());

        // Hand-edited TOML with default_tab also in hidden_tabs keeps the default tab enabled
        let hand = Settings::parse(r#"hidden_tabs = ["timer"]
default_tab = "timer"
"#).unwrap();
        assert!(hand.tab_shown(Tab::Timer));
        assert_eq!(hand.default_tab(), Some(Tab::Timer));

        // Cannot hide the last remaining main tab (Default drops back to On)
        for tab in Settings::ALL_MAIN_TABS {
            if s.tab_shown(tab) {
                s.toggle_tab(tab);
                if s.tab_shown(tab) {
                    s.toggle_tab(tab);
                }
            }
        }
        assert_eq!(s.tabs().len(), 1);
        assert_eq!(s.default_tab(), None);
    }
}
