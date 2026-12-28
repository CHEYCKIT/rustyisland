//! Music: which player the island shows, which players it may show, and who gets paused when another one starts.
//! Pure; the app crate reads Windows' media sessions into [`Session`]s and carries out what these functions decide.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    /// The player's id as Windows gives it (an AppUserModelID such as `Spotify.exe`, `Chrome`, `Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic`).
    pub app: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    /// When it last started playing (or first appeared), on the caller's clock; the larger is the newer.
    pub since: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FilterMode {
    /// Every player is shown.
    #[default]
    Off,
    /// Only the listed players are shown.
    Allow,
    /// Every player except the listed ones is shown.
    Block,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppFilter {
    pub mode: FilterMode,
    pub apps: Vec<String>,
}

/// An id reduced to the parts a person would name it by: `Spotify.exe` -> `spotify`, `Chrome` -> `chrome`,
/// `Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic` -> `microsoft.zunemusic`, `microsoft.zunemusic`.
fn tokens(id: &str) -> Vec<String> {
    id.to_lowercase()
        .split(['!', '_', '\\', '/'])
        .map(|t| t.trim().trim_end_matches(".exe").to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

/// Whether `entry` (as the user typed it, or as picked from the list) names the player `id`.
pub fn names(entry: &str, id: &str) -> bool {
    let e = tokens(entry);
    let Some(want) = e.first() else { return false };
    if entry.trim().eq_ignore_ascii_case(id.trim()) {
        return true;
    }
    tokens(id).iter().any(|t| t == want)
}

impl AppFilter {
    pub fn new(mode: FilterMode, apps: Vec<String>) -> Self {
        AppFilter { mode, apps }
    }

    /// Whether this player may be shown. An empty list means no restriction in either mode: "only these" with nothing in it
    /// would hide every player and look like a broken island, and "except these" with nothing in it excludes nothing.
    pub fn allows(&self, app: &str) -> bool {
        if self.apps.iter().all(|e| e.trim().is_empty()) {
            return true;
        }
        let listed = self.apps.iter().any(|e| names(e, app));
        match self.mode {
            FilterMode::Off => true,
            FilterMode::Allow => listed,
            FilterMode::Block => !listed,
        }
    }

    pub fn add(&mut self, app: &str) -> bool {
        let app = app.trim();
        if app.is_empty() || self.apps.iter().any(|e| names(e, app) && names(app, e)) {
            return false;
        }
        self.apps.push(app.to_string());
        true
    }

    pub fn remove(&mut self, app: &str) -> bool {
        let before = self.apps.len();
        self.apps.retain(|e| !(names(e, app) && names(app, e)));
        self.apps.len() != before
    }
}

/// The session the island shows: among the players the filter allows, one that is playing (the one that started last), else the
/// one that was active last. None when no player is allowed (the music tab then says so).
pub fn pick<'a>(sessions: &'a [Session], filter: &AppFilter) -> Option<&'a Session> {
    let newest = |a: &&Session, b: &&Session| a.since.total_cmp(&b.since);
    let allowed = || sessions.iter().filter(|s| filter.allows(&s.app));
    allowed().filter(|s| s.playing).max_by(newest).or_else(|| allowed().max_by(newest))
}

/// Allowed sessions sorted deterministically by player id (case-insensitive) so cycling never jumps on play/pause.
pub fn allowed_sessions<'a>(sessions: &'a [Session], filter: &AppFilter) -> Vec<&'a Session> {
    let mut out: Vec<&Session> = sessions.iter().filter(|s| filter.allows(&s.app)).collect();
    out.sort_by(|a, b| a.app.to_lowercase().cmp(&b.app.to_lowercase()).then_with(|| a.app.cmp(&b.app)));
    out
}

/// Returns the user's `preferred` allowed session if it is still present, else falls back to [`pick`].
pub fn pick_with_preferred<'a>(
    sessions: &'a [Session],
    filter: &AppFilter,
    preferred: Option<&str>,
) -> Option<&'a Session> {
    if let Some(pref) = preferred {
        if let Some(found) = sessions.iter().find(|s| s.app == pref && filter.allows(&s.app)) {
            return Some(found);
        }
    }
    pick(sessions, filter)
}

/// Returns the next allowed session's app id after `current` (wrapping around), or `None` if fewer than 2 are allowed.
pub fn cycle_next(sessions: &[Session], filter: &AppFilter, current: Option<&str>) -> Option<String> {
    let list = allowed_sessions(sessions, filter);
    if list.len() < 2 {
        return None;
    }
    let idx = current
        .and_then(|cur| list.iter().position(|s| s.app == cur))
        .map(|i| (i + 1) % list.len())
        .unwrap_or(0);
    Some(list[idx].app.clone())
}

/// "Pause the others when one starts" (the island's answer to a video starting while music plays).
///
/// Call [`AutoPause::update`] with every reading of the sessions. It reports the players to pause. It looks at who has just BEGUN
/// playing, so a player that is paused again by the user is left alone, two players already playing at start-up are left alone,
/// and a player this made pause does not set it off again.
#[derive(Clone, Debug, Default)]
pub struct AutoPause {
    seen: HashMap<String, bool>,
    /// Players this asked to pause and has not yet seen paused: while a pause is on its way the player still reads "playing",
    /// and that must not look like a start (the two would pause each other in turn).
    pending: HashSet<String>,
    primed: bool,
}

impl AutoPause {
    pub fn new() -> Self {
        Self::default()
    }

    /// `enabled` false still keeps the record, so that switching it on does not pause what already plays.
    pub fn update(&mut self, sessions: &[Session], enabled: bool) -> Vec<String> {
        // a pause has landed (or the player is gone): it is an ordinary player again
        self.pending.retain(|app| sessions.iter().any(|s| &s.app == app && s.playing));

        let mut to_pause = Vec::new();
        if self.primed && enabled {
            let started = sessions.iter().filter(|s| s.playing && self.seen.get(&s.app) != Some(&true) && !self.pending.contains(&s.app));
            if let Some(winner) = started.max_by(|a, b| a.since.total_cmp(&b.since)) {
                to_pause = sessions.iter().filter(|s| s.playing && s.app != winner.app).map(|s| s.app.clone()).collect();
            }
        }
        self.seen = sessions.iter().map(|s| (s.app.clone(), s.playing)).collect();
        self.primed = true;
        self.pending.extend(to_pause.iter().cloned());
        to_pause
    }
}

/// A desktop media/video player detected via its window title and Core Audio session when it does not expose GSMTC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DesktopPlayer {
    /// Lowercase executable filename (e.g. `"vlc.exe"`).
    pub exe: &'static str,
    /// Human-readable player name shown as the artist/source label (e.g. `"VLC"`).
    pub display_name: &'static str,
    /// Window title suffixes to strip (longest / most-specific first).
    pub suffixes: &'static [&'static str],
    /// Exact case-insensitive titles indicating no media is loaded.
    pub idle_titles: &'static [&'static str],
    /// Optional keyword for stripping/detecting localized player titles (e.g. `"vlc"` for French/Turkish VLC).
    pub localized_keyword: Option<&'static str>,
}

/// Known desktop video/media players that commonly lack native Windows GSMTC integration.
pub const DESKTOP_PLAYERS: &[DesktopPlayer] = &[
    DesktopPlayer {
        exe: "vlc.exe",
        display_name: "VLC",
        suffixes: &[" - VLC media player", " - VLC"],
        idle_titles: &["VLC media player", "VLC"],
        localized_keyword: Some("vlc"),
    },
    DesktopPlayer {
        exe: "mpc-hc.exe",
        display_name: "MPC-HC",
        suffixes: &[" - Media Player Classic Home Cinema", " - MPC-HC"],
        idle_titles: &["Media Player Classic Home Cinema", "MPC-HC"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "mpc-hc64.exe",
        display_name: "MPC-HC",
        suffixes: &[" - Media Player Classic Home Cinema", " - MPC-HC"],
        idle_titles: &["Media Player Classic Home Cinema", "MPC-HC"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "mpc-be.exe",
        display_name: "MPC-BE",
        suffixes: &[" - Media Player Classic - BE", " - MPC-BE x64", " - MPC-BE"],
        idle_titles: &["Media Player Classic - BE", "MPC-BE x64", "MPC-BE"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "mpc-be64.exe",
        display_name: "MPC-BE",
        suffixes: &[" - Media Player Classic - BE", " - MPC-BE x64", " - MPC-BE"],
        idle_titles: &["Media Player Classic - BE", "MPC-BE x64", "MPC-BE"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "potplayermini64.exe",
        display_name: "PotPlayer",
        suffixes: &[" - PotPlayer Mini", " - PotPlayer64", " - PotPlayer"],
        idle_titles: &["PotPlayer", "PotPlayer64", "PotPlayer Mini"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "potplayermini.exe",
        display_name: "PotPlayer",
        suffixes: &[" - PotPlayer Mini", " - PotPlayer64", " - PotPlayer"],
        idle_titles: &["PotPlayer", "PotPlayer64", "PotPlayer Mini"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "potplayer64.exe",
        display_name: "PotPlayer",
        suffixes: &[" - PotPlayer Mini", " - PotPlayer64", " - PotPlayer"],
        idle_titles: &["PotPlayer", "PotPlayer64", "PotPlayer Mini"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "potplayer.exe",
        display_name: "PotPlayer",
        suffixes: &[" - PotPlayer Mini", " - PotPlayer64", " - PotPlayer"],
        idle_titles: &["PotPlayer", "PotPlayer64", "PotPlayer Mini"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "mpv.exe",
        display_name: "mpv",
        suffixes: &[" - mpv"],
        idle_titles: &["mpv", "No file"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "mpvnet.exe",
        display_name: "mpv.net",
        suffixes: &[" - mpv.net", " - mpv"],
        idle_titles: &["mpv.net", "mpv", "No file"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "kmplayer.exe",
        display_name: "KMPlayer",
        suffixes: &[" - KMPlayer 64X", " - The KMPlayer", " - KMPlayer"],
        idle_titles: &["KMPlayer", "The KMPlayer", "KMPlayer 64X"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "kmplayer64.exe",
        display_name: "KMPlayer",
        suffixes: &[" - KMPlayer 64X", " - The KMPlayer", " - KMPlayer"],
        idle_titles: &["KMPlayer", "The KMPlayer", "KMPlayer 64X"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "gom.exe",
        display_name: "GOM Player",
        suffixes: &[" - GOM Player Plus", " - GOM Player"],
        idle_titles: &["GOM Player", "GOM Player Plus"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "gom64.exe",
        display_name: "GOM Player",
        suffixes: &[" - GOM Player Plus", " - GOM Player"],
        idle_titles: &["GOM Player", "GOM Player Plus"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "smplayer.exe",
        display_name: "SMPlayer",
        suffixes: &[" - SMPlayer"],
        idle_titles: &["SMPlayer"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "kodi.exe",
        display_name: "Kodi",
        suffixes: &[" - Kodi"],
        idle_titles: &["Kodi"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "zplayer.exe",
        display_name: "Zoom Player",
        suffixes: &[" - Zoom Player"],
        idle_titles: &["Zoom Player"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "bsplayer.exe",
        display_name: "BS.Player",
        suffixes: &[" - BS.Player"],
        idle_titles: &["BS.Player"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "5kplayer.exe",
        display_name: "5KPlayer",
        suffixes: &[" - 5KPlayer"],
        idle_titles: &["5KPlayer"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "jellyfinmediaplayer.exe",
        display_name: "Jellyfin",
        suffixes: &[" - Jellyfin Media Player", " - Jellyfin"],
        idle_titles: &["Jellyfin Media Player", "Jellyfin"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "plex.exe",
        display_name: "Plex",
        suffixes: &[" - Plex HTPC", " - Plex"],
        idle_titles: &["Plex", "Plex HTPC"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "plex htpc.exe",
        display_name: "Plex",
        suffixes: &[" - Plex HTPC", " - Plex"],
        idle_titles: &["Plex", "Plex HTPC"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "stremio.exe",
        display_name: "Stremio",
        suffixes: &[" - Stremio"],
        idle_titles: &["Stremio"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "haruna.exe",
        display_name: "Haruna",
        suffixes: &[" - Haruna"],
        idle_titles: &["Haruna"],
        localized_keyword: None,
    },
    DesktopPlayer {
        exe: "celluloid.exe",
        display_name: "Celluloid",
        suffixes: &[" - Celluloid"],
        idle_titles: &["Celluloid"],
        localized_keyword: None,
    },
];

/// Looks up a [`DesktopPlayer`] by executable filename or full path (case-insensitive).
pub fn desktop_player(exe_name: &str) -> Option<&'static DesktopPlayer> {
    let trimmed = exe_name.trim();
    let base = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    DESKTOP_PLAYERS.iter().find(|p| p.exe.eq_ignore_ascii_case(base))
}

fn strip_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    if suffix.is_empty() {
        return Some(s);
    }
    let suf_low = suffix.to_lowercase();
    for (i, _) in s.char_indices().rev() {
        let tail_low = s[i..].to_lowercase();
        if tail_low == suf_low {
            return Some(&s[..i]);
        }
        if tail_low.len() > suf_low.len() {
            break;
        }
    }
    None
}

fn is_idle_title(player: &DesktopPlayer, title: &str) -> bool {
    let low = title.to_lowercase();
    player.idle_titles.iter().any(|idle| idle.to_lowercase() == low)
}

fn looks_like_windows_path(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
        || s.starts_with("\\\\")
}

/// Extracts a clean media title from a desktop player's window title, returning `None` when empty or idle.
pub fn parse_desktop_title(player: &DesktopPlayer, window_title: &str) -> Option<String> {
    let trimmed = window_title.trim();
    if trimmed.is_empty() || is_idle_title(player, trimmed) {
        return None;
    }

    let mut stripped: Option<&str> = None;
    for suffix in player.suffixes {
        if let Some(head) = strip_suffix_ci(trimmed, suffix) {
            stripped = Some(head.trim());
            break;
        }
    }

    let clean = match stripped {
        Some(head) => head,
        None => match player.localized_keyword {
            Some(kw) => {
                if let Some((head, tail)) = trimmed.rsplit_once(" - ") {
                    if tail.to_lowercase().contains(kw) {
                        head.trim()
                    } else {
                        trimmed
                    }
                } else if trimmed.to_lowercase().contains(kw) {
                    return None;
                } else {
                    trimmed
                }
            }
            None => trimmed,
        },
    };

    if clean.is_empty() || is_idle_title(player, clean) {
        return None;
    }

    let title = if looks_like_windows_path(clean) {
        clean.rsplit(['\\', '/']).next().filter(|n| !n.is_empty()).unwrap_or(clean)
    } else {
        clean
    };
    Some(title.to_string())
}

/// Whether `player` is already represented by an active Windows GSMTC session.
pub fn matches_gsmtc(player: &DesktopPlayer, gsmtc_apps: &[String]) -> bool {
    gsmtc_apps.iter().any(|app| names(player.exe, app) || names(player.display_name, app))
}

/// `m:ss` (or `h:mm:ss`) for the progress bar.
pub fn clock(seconds: f64) -> String {
    let s = if seconds.is_finite() && seconds > 0.0 { seconds as u64 } else { 0 };
    let (h, m, sec) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{sec:02}") } else { format!("{m}:{sec:02}") }
}

/// Where the progress bar stands, 0..=1.
pub fn progress(position: f64, duration: f64) -> f32 {
    if !(duration.is_finite() && duration > 0.0) || !position.is_finite() {
        return 0.0;
    }
    (position / duration).clamp(0.0, 1.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(app: &str, playing: bool, since: f64) -> Session {
        Session { app: app.into(), title: "t".into(), artist: "a".into(), playing, since }
    }

    #[test]
    fn names_match_the_way_a_person_says_them() {
        assert!(names("spotify", "Spotify.exe"));
        assert!(names("Spotify.exe", "spotify"));
        assert!(names("chrome", "Chrome"));
        assert!(names("microsoft.zunemusic", "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"));
        assert!(names("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic", "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"));
        assert!(!names("chrome", "Chromium"));
        assert!(!names("spot", "Spotify.exe"));
        assert!(!names("", "Spotify.exe"));
    }

    #[test]
    fn allow_list_shows_only_the_listed() {
        let f = AppFilter::new(FilterMode::Allow, vec!["spotify".into()]);
        assert!(f.allows("Spotify.exe"));
        assert!(!f.allows("Chrome"));
    }

    #[test]
    fn block_list_hides_only_the_listed() {
        let f = AppFilter::new(FilterMode::Block, vec!["chrome".into(), "msedge".into()]);
        assert!(!f.allows("Chrome"));
        assert!(!f.allows("MSEdge"));
        assert!(f.allows("Spotify.exe"));
    }

    #[test]
    fn off_and_empty_lists_restrict_nothing() {
        assert!(AppFilter::new(FilterMode::Off, vec!["spotify".into()]).allows("Chrome"));
        assert!(AppFilter::new(FilterMode::Allow, vec![]).allows("Chrome"));
        assert!(AppFilter::new(FilterMode::Allow, vec!["  ".into()]).allows("Chrome"));
        assert!(AppFilter::new(FilterMode::Block, vec![]).allows("Chrome"));
    }

    #[test]
    fn add_and_remove_ignore_spelling_variants() {
        let mut f = AppFilter::default();
        assert!(f.add("Spotify.exe"));
        assert!(!f.add("spotify"));
        assert!(!f.add("  "));
        assert!(f.remove("SPOTIFY"));
        assert!(!f.remove("spotify"));
        assert!(f.apps.is_empty());
    }

    #[test]
    fn pick_prefers_the_newest_playing_allowed_player() {
        let list = [s("Spotify.exe", true, 1.0), s("Chrome", true, 5.0), s("Vlc", false, 9.0)];
        assert_eq!(pick(&list, &AppFilter::default()).unwrap().app, "Chrome");
        let no_chrome = AppFilter::new(FilterMode::Block, vec!["chrome".into()]);
        assert_eq!(pick(&list, &no_chrome).unwrap().app, "Spotify.exe");
    }

    #[test]
    fn pick_falls_back_to_the_last_active_paused_player_and_to_none() {
        let list = [s("Spotify.exe", false, 1.0), s("Vlc", false, 4.0)];
        assert_eq!(pick(&list, &AppFilter::default()).unwrap().app, "Vlc");
        assert!(pick(&[], &AppFilter::default()).is_none());
        // an allow list that matches nothing running shows nothing (the list is not empty, so it applies)
        let f = AppFilter::new(FilterMode::Allow, vec!["tidal".into()]);
        assert!(pick(&list, &f).is_none());
    }

    #[test]
    fn a_video_starting_pauses_the_music() {
        let mut a = AutoPause::new();
        assert!(a.update(&[s("Spotify.exe", true, 1.0)], true).is_empty(), "the first reading only sets the baseline");
        let now = [s("Spotify.exe", true, 1.0), s("Chrome", true, 9.0)];
        assert_eq!(a.update(&now, true), vec!["Spotify.exe".to_string()]);
    }

    #[test]
    fn the_pause_does_not_echo_back() {
        let mut a = AutoPause::new();
        a.update(&[s("Spotify.exe", true, 1.0)], true);
        a.update(&[s("Spotify.exe", true, 1.0), s("Chrome", true, 9.0)], true);
        // the reading still shows Spotify playing (the pause has not landed yet): nothing new started
        assert!(a.update(&[s("Spotify.exe", true, 1.0), s("Chrome", true, 9.0)], true).is_empty());
        // it lands, then nothing happens
        assert!(a.update(&[s("Spotify.exe", false, 1.0), s("Chrome", true, 9.0)], true).is_empty());
    }

    #[test]
    fn after_a_pause_lands_resuming_that_player_pauses_the_other() {
        let mut a = AutoPause::new();
        a.update(&[s("Spotify.exe", true, 1.0)], true);
        a.update(&[s("Spotify.exe", true, 1.0), s("Chrome", true, 9.0)], true); // asks to pause Spotify
        a.update(&[s("Spotify.exe", false, 1.0), s("Chrome", true, 9.0)], true); // it landed
        let resumed = [s("Spotify.exe", true, 30.0), s("Chrome", true, 9.0)];
        assert_eq!(a.update(&resumed, true), vec!["Chrome".to_string()]);
    }

    #[test]
    fn resuming_the_music_pauses_the_video_in_turn() {
        let mut a = AutoPause::new();
        a.update(&[s("Spotify.exe", false, 1.0), s("Chrome", true, 9.0)], true);
        let now = [s("Spotify.exe", true, 20.0), s("Chrome", true, 9.0)];
        assert_eq!(a.update(&now, true), vec!["Chrome".to_string()]);
    }

    #[test]
    fn two_players_already_playing_at_start_are_left_alone() {
        let mut a = AutoPause::new();
        assert!(a.update(&[s("Spotify.exe", true, 1.0), s("Chrome", true, 2.0)], true).is_empty());
        assert!(a.update(&[s("Spotify.exe", true, 1.0), s("Chrome", true, 2.0)], true).is_empty());
    }

    #[test]
    fn switching_it_on_does_not_pause_what_already_plays() {
        let mut a = AutoPause::new();
        let both = [s("Spotify.exe", true, 1.0), s("Chrome", true, 2.0)];
        a.update(&both, false);
        assert!(a.update(&both, true).is_empty());
    }

    #[test]
    fn disabled_never_pauses() {
        let mut a = AutoPause::new();
        a.update(&[s("Spotify.exe", true, 1.0)], false);
        assert!(a.update(&[s("Spotify.exe", true, 1.0), s("Chrome", true, 9.0)], false).is_empty());
    }

    #[test]
    fn a_player_that_closes_and_reopens_counts_as_starting() {
        let mut a = AutoPause::new();
        a.update(&[s("Spotify.exe", true, 1.0)], true);
        a.update(&[], true);
        assert!(a.update(&[s("Spotify.exe", true, 30.0)], true).is_empty(), "alone, there is nobody to pause");
        let both = [s("Spotify.exe", true, 30.0), s("Chrome", true, 40.0)];
        assert_eq!(a.update(&both, true), vec!["Spotify.exe".to_string()]);
    }

    #[test]
    fn of_two_that_start_together_the_newer_wins() {
        let mut a = AutoPause::new();
        a.update(&[s("Vlc", true, 1.0)], true);
        let now = [s("Vlc", true, 1.0), s("Chrome", true, 8.0), s("Spotify.exe", true, 9.0)];
        let mut got = a.update(&now, true);
        got.sort();
        assert_eq!(got, vec!["Chrome".to_string(), "Vlc".to_string()]);
    }

    #[test]
    fn clock_and_progress() {
        assert_eq!(clock(0.0), "0:00");
        assert_eq!(clock(65.4), "1:05");
        assert_eq!(clock(3725.0), "1:02:05");
        assert_eq!(clock(f64::NAN), "0:00");
        assert_eq!(progress(30.0, 120.0), 0.25);
        assert_eq!(progress(500.0, 120.0), 1.0);
        assert_eq!(progress(5.0, 0.0), 0.0);
    }

    #[test]
    fn desktop_player_lookup_handles_paths_and_case() {
        assert_eq!(desktop_player("VLC.EXE").unwrap().exe, "vlc.exe");
        assert_eq!(desktop_player(r"C:\Program Files\VideoLAN\VLC\vlc.exe").unwrap().display_name, "VLC");
        assert_eq!(desktop_player("PotPlayerMini64.exe").unwrap().display_name, "PotPlayer");
        assert_eq!(desktop_player("mpc-hc64.exe").unwrap().display_name, "MPC-HC");
        assert_eq!(desktop_player("Plex HTPC.exe").unwrap().display_name, "Plex");
        assert!(desktop_player("notepad.exe").is_none());
    }

    #[test]
    fn parse_desktop_title_vlc_english_and_localized() {
        let vlc = desktop_player("vlc.exe").unwrap();
        assert_eq!(parse_desktop_title(vlc, "VLC media player"), None);
        assert_eq!(parse_desktop_title(vlc, "VLC"), None);
        assert_eq!(parse_desktop_title(vlc, "   "), None);
        assert_eq!(parse_desktop_title(vlc, "Lecteur multimédia VLC"), None);
        assert_eq!(parse_desktop_title(vlc, "VLC ortam oynatıcısı"), None);
        assert_eq!(parse_desktop_title(vlc, "VLC 媒体播放器"), None);

        assert_eq!(
            parse_desktop_title(vlc, "Big.Buck.Bunny.mp4 - VLC media player").as_deref(),
            Some("Big.Buck.Bunny.mp4")
        );
        assert_eq!(
            parse_desktop_title(vlc, "Artist - Song.mp4 - VLC media player").as_deref(),
            Some("Artist - Song.mp4")
        );
        assert_eq!(
            parse_desktop_title(vlc, "Movie.mkv - Lecteur multimédia VLC").as_deref(),
            Some("Movie.mkv")
        );
        assert_eq!(
            parse_desktop_title(vlc, "Dizi.Bölüm.1.mkv - VLC ortam oynatıcısı").as_deref(),
            Some("Dizi.Bölüm.1.mkv")
        );
        assert_eq!(
            parse_desktop_title(vlc, "电影.mp4 - VLC 媒体播放器").as_deref(),
            Some("电影.mp4")
        );
    }

    #[test]
    fn parse_desktop_title_mpc_mpv_potplayer_and_kodi() {
        let mpc_hc = desktop_player("mpc-hc64.exe").unwrap();
        assert_eq!(parse_desktop_title(mpc_hc, "Media Player Classic Home Cinema"), None);
        assert_eq!(parse_desktop_title(mpc_hc, "MPC-HC"), None);
        assert_eq!(
            parse_desktop_title(mpc_hc, r"C:\Videos\Episode 1.mkv - MPC-HC").as_deref(),
            Some("Episode 1.mkv")
        );

        let mpc_be = desktop_player("mpc-be64.exe").unwrap();
        assert_eq!(parse_desktop_title(mpc_be, "MPC-BE x64"), None);
        assert_eq!(
            parse_desktop_title(mpc_be, r"\\server\share\film.mp4 - MPC-BE x64").as_deref(),
            Some("film.mp4")
        );

        let mpv = desktop_player("mpv.exe").unwrap();
        assert_eq!(parse_desktop_title(mpv, "mpv"), None);
        assert_eq!(parse_desktop_title(mpv, "No file - mpv"), None);
        assert_eq!(parse_desktop_title(mpv, "clip.webm - mpv").as_deref(), Some("clip.webm"));

        let pot = desktop_player("potplayermini64.exe").unwrap();
        assert_eq!(parse_desktop_title(pot, "PotPlayer"), None);
        assert_eq!(parse_desktop_title(pot, "trailer.mkv - PotPlayer").as_deref(), Some("trailer.mkv"));

        let kodi = desktop_player("kodi.exe").unwrap();
        assert_eq!(parse_desktop_title(kodi, "Kodi"), None);
        assert_eq!(parse_desktop_title(kodi, "Interstellar - Kodi").as_deref(), Some("Interstellar"));
    }

    #[test]
    fn matches_gsmtc_deduplicates_known_players() {
        let vlc = desktop_player("vlc.exe").unwrap();
        assert!(matches_gsmtc(vlc, &["VLC".to_string()]));
        assert!(matches_gsmtc(vlc, &["vlc.exe".to_string()]));
        assert!(!matches_gsmtc(vlc, &["Spotify.exe".to_string(), "Chrome".to_string()]));

        let pot = desktop_player("potplayermini64.exe").unwrap();
        assert!(matches_gsmtc(pot, &["PotPlayer".to_string()]));
        assert!(matches_gsmtc(pot, &["PotPlayerMini64.exe".to_string()]));
        assert!(!matches_gsmtc(pot, &["mpv.exe".to_string()]));
    }

    #[test]
    fn cycle_next_and_pick_with_preferred_behave_deterministically() {
        let f = AppFilter::default();
        let one = vec![Session {
            app: "Spotify.exe".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            playing: true,
            since: 1.0,
        }];
        assert_eq!(cycle_next(&[], &f, None), None);
        assert_eq!(cycle_next(&one, &f, Some("Spotify.exe")), None);

        let multi = vec![
            Session {
                app: "Spotify.exe".into(),
                title: "Track".into(),
                artist: "Band".into(),
                playing: true,
                since: 2.0,
            },
            Session {
                app: "Chrome".into(),
                title: "Video".into(),
                artist: "YouTube".into(),
                playing: false,
                since: 1.0,
            },
            Session {
                app: "vlc.exe".into(),
                title: "Movie".into(),
                artist: "VLC".into(),
                playing: false,
                since: 0.5,
            },
        ];
        // Sorted case-insensitively: Chrome, Spotify.exe, vlc.exe
        assert_eq!(cycle_next(&multi, &f, Some("Chrome")).as_deref(), Some("Spotify.exe"));
        assert_eq!(cycle_next(&multi, &f, Some("Spotify.exe")).as_deref(), Some("vlc.exe"));
        assert_eq!(cycle_next(&multi, &f, Some("vlc.exe")).as_deref(), Some("Chrome"));

        // Preferred session stays selected even when another session is playing
        let picked = pick_with_preferred(&multi, &f, Some("Chrome")).unwrap();
        assert_eq!(picked.app, "Chrome");

        // Falls back to pick() when preferred session disappears
        let fallback = pick_with_preferred(&multi, &f, Some("Missing.exe")).unwrap();
        assert_eq!(fallback.app, "Spotify.exe");
    }
}
