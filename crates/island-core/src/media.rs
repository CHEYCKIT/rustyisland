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
    let want_tail = want.rsplit('.').next().unwrap_or(want);
    tokens(id).iter().any(|t| t == want || t.rsplit('.').next() == Some(want_tail) && !want_tail.is_empty())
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

/// Same as [`pick`], but honours an explicit user-chosen player (`preferred`) when it is still present and allowed.
pub fn pick_with_preferred<'a>(sessions: &'a [Session], filter: &AppFilter, preferred: Option<&str>) -> Option<&'a Session> {
    if let Some(pref) = preferred {
        if let Some(found) = sessions.iter().find(|s| filter.allows(&s.app) && s.app.eq_ignore_ascii_case(pref)) {
            return Some(found);
        }
    }
    pick(sessions, filter)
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
    fn pick_with_preferred_honours_selected_player() {
        let list = [s("Spotify.exe", true, 1.0), s("Chrome", true, 5.0)];
        assert_eq!(pick_with_preferred(&list, &AppFilter::default(), Some("Spotify.exe")).unwrap().app, "Spotify.exe");
        assert_eq!(pick_with_preferred(&list, &AppFilter::default(), Some("gone.exe")).unwrap().app, "Chrome");
        let block = AppFilter::new(FilterMode::Block, vec!["spotify".into()]);
        assert_eq!(pick_with_preferred(&list, &block, Some("Spotify.exe")).unwrap().app, "Chrome");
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
}
