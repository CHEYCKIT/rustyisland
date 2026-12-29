//! Music: Windows' media sessions (what shows in the volume flyout): what plays, play/pause, previous, next, seek, volume, and app activation.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Media::MediaPlaybackAutoRepeatMode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepeatMode {
    Off,
    All,
    One,
}

use super::image::{self, Raw};
use super::{Event, Tx};

#[derive(Clone, Debug)]
pub struct Row {
    pub app: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    /// Seconds.
    pub position: f64,
    pub duration: f64,
    /// When it last started playing, seconds on the thread's clock (see `island_core::media::Session::since`).
    pub since: f64,
    /// The cover (full size, at most 256 px) and a soft blurred copy of it for the background wash.
    pub cover: Option<Arc<Raw>>,
    /// Fingerprint of the thumbnail bytes (`0` when absent).
    pub cover_hash: u64,
    pub blur: Option<Arc<Raw>>,
    /// Dominant luminous RGB (`0xRRGGBB`) extracted from the cover for tinting the seekbar.
    pub accent: Option<u32>,
    /// The player's own icon.
    pub icon: Option<Arc<Raw>>,
    /// Whether the session advertises SMTC shuffle control and whether shuffle is active.
    pub can_shuffle: bool,
    pub shuffle: bool,
    /// Whether the session advertises SMTC repeat control and its current repeat mode.
    pub can_repeat: bool,
    pub repeat: RepeatMode,
}

pub enum Cmd {
    Toggle(String),
    Next(String),
    Previous(String),
    /// Pause these players (another one started and "pause the others" is on).
    Pause(Vec<String>),
    /// Seconds from the start.
    Seek(String, f64),
    /// Toggle SMTC shuffle state.
    Shuffle(String, bool),
    /// Set SMTC repeat mode.
    Repeat(String, RepeatMode),
    /// 0 to 1.
    Volume(f32),
    /// Toggle/set master speaker mute.
    Mute(bool),
    /// Focus / open the player app.
    Activate(String),
    /// Re-read sessions right away (fired by GSMTC change events or override expiry).
    Refresh,
}

/// A cheap fingerprint of thumbnail bytes — only used to notice the art changed, never for security.
fn hash_bytes(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// 100 ns units since 1601-01-01, the scale Windows' media timeline uses.
fn now_ticks() -> i64 {
    let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() / 100).unwrap_or(0) as i64;
    unix + 116_444_736_000_000_000
}

fn find(mgr: &Manager, app: &str) -> Option<Session> {
    mgr.GetSessions().ok()?.into_iter().find(|s| s.SourceAppUserModelId().map(|a| a.to_string()).as_deref() == Ok(app))
}

type Cover = (Option<Arc<Raw>>, Option<Arc<Raw>>, Option<u32>);

/// What the thread remembers between two reads: a cover is decoded once per song *image*, an icon once per
/// player. The `u64` is a hash of the thumbnail bytes last decoded — providers can update the art under
/// unchanged metadata (Zen/YouTube deliver it a beat after the title), so the bytes are re-read every poll
/// and only a changed image costs a decode.
#[derive(Default)]
struct Cache {
    seen: HashMap<String, (bool, f64)>,
    covers: HashMap<String, (u64, Cover)>,
    icons: HashMap<String, Option<Arc<Raw>>>,
    watched: Vec<(Session, i64, i64, i64)>,
    desktop_hwnds: HashMap<String, windows::Win32::Foundation::HWND>,
    pending_cover: HashMap<String, Instant>,
}

fn sync_watches(sessions: &[Session], watched: &mut Vec<(Session, i64, i64, i64)>, wake: &mpsc::Sender<Cmd>) {
    watched.retain(|(ws, t1, t2, t3)| {
        let keep = sessions.iter().any(|s| s == ws);
        if !keep {
            let _ = ws.RemovePlaybackInfoChanged(*t1);
            let _ = ws.RemoveMediaPropertiesChanged(*t2);
            let _ = ws.RemoveTimelinePropertiesChanged(*t3);
        }
        keep
    });
    for s in sessions {
        if watched.iter().any(|(ws, _, _, _)| ws == s) {
            continue;
        }
        let (w1, w2, w3) = (wake.clone(), wake.clone(), wake.clone());
        let t1 = s
            .PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                let _ = w1.send(Cmd::Refresh);
                Ok(())
            }))
            .unwrap_or(0);
        let t2 = s
            .MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                let _ = w2.send(Cmd::Refresh);
                Ok(())
            }))
            .unwrap_or(0);
        let t3 = s
            .TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                let _ = w3.send(Cmd::Refresh);
                Ok(())
            }))
            .unwrap_or(0);
        watched.push((s.clone(), t1, t2, t3));
    }
}

fn read(mgr: &Manager, clock: &Instant, cache: &mut Cache, wake: &mpsc::Sender<Cmd>) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut gsmtc_apps = Vec::new();
    let mut active_cover_keys = Vec::new();
    let sessions: Vec<Session> = mgr.GetSessions().map(|l| l.into_iter().collect()).unwrap_or_default();
    sync_watches(&sessions, &mut cache.watched, wake);
    for s in sessions {
        let Ok(app) = s.SourceAppUserModelId() else { continue };
        let app = app.to_string();
        gsmtc_apps.push(app.clone());
        let (mut title, mut artist) = (String::new(), String::new());
        let mut props = None;
        if let Ok(op) = s.TryGetMediaPropertiesAsync() {
            if let Ok(p) = op.join() {
                title = p.Title().map(|t| t.to_string()).unwrap_or_default();
                artist = p.Artist().map(|t| t.to_string()).unwrap_or_default();
                props = Some(p);
            }
        }
        let key = format!("{app}\u{1}{title}\u{1}{artist}");
        active_cover_keys.push(key.clone());
        let bytes = props.as_ref().and_then(|p| p.Thumbnail().ok()).and_then(|t| image::read_stream(&t));
        let raw_hash = bytes.as_deref().map(hash_bytes).unwrap_or(0);
        let (cover_hash, (cover, blur, accent)) = match cache.covers.get(&key) {
            Some((h, set)) if *h == raw_hash => (*h, set.clone()),
            // Never let a transient empty thumbnail read wipe an already-decoded cover for the same track.
            Some((h, set)) if raw_hash == 0 && set.0.is_some() => (*h, set.clone()),
            existing => {
                let decoded = bytes.as_deref().map(image::decode_cover).unwrap_or((None, None, None));
                if decoded.0.is_some() {
                    cache.covers.insert(key.clone(), (raw_hash, decoded.clone()));
                    (raw_hash, decoded)
                } else if let Some((h, set)) = existing.filter(|(_, s)| s.0.is_some()) {
                    (*h, set.clone())
                } else {
                    cache.covers.insert(key.clone(), (0, (None, None, None)));
                    (0, (None, None, None))
                }
            }
        };
        let icon = cache.icons.entry(app.clone()).or_insert_with(|| super::appicon::for_app(&app)).clone();
        let info = s.GetPlaybackInfo().ok();
        let playing = info
            .as_ref()
            .and_then(|i| i.PlaybackStatus().ok())
            .map(|st| st == Status::Playing)
            .unwrap_or(false);
        let controls = info.as_ref().and_then(|i| i.Controls().ok());
        let can_shuffle = controls.as_ref().and_then(|c| c.IsShuffleEnabled().ok()).unwrap_or(false);
        let shuffle = info
            .as_ref()
            .and_then(|i| i.IsShuffleActive().ok())
            .and_then(|r| r.Value().ok())
            .unwrap_or(false);
        let can_repeat = controls.as_ref().and_then(|c| c.IsRepeatEnabled().ok()).unwrap_or(false);
        let repeat = match info
            .as_ref()
            .and_then(|i| i.AutoRepeatMode().ok())
            .and_then(|r| r.Value().ok())
        {
            Some(MediaPlaybackAutoRepeatMode::List) => RepeatMode::All,
            Some(MediaPlaybackAutoRepeatMode::Track) => RepeatMode::One,
            _ => RepeatMode::Off,
        };
        let (mut position, mut duration) = (0.0, 0.0);
        if let Ok(t) = s.GetTimelineProperties() {
            // TimeSpan is in 100 ns ticks
            let secs = |d: windows::Foundation::TimeSpan| d.Duration as f64 / 10_000_000.0;
            let start = t.StartTime().map(secs).unwrap_or(0.0);
            position = t.Position().map(secs).unwrap_or(0.0) - start;
            duration = t.EndTime().map(secs).unwrap_or(0.0) - start;
            // the position is as old as the player's last report: bring it up to now while it plays
            if playing {
                let updated = t.LastUpdatedTime().map(|d| d.UniversalTime).unwrap_or(0);
                if updated > 0 {
                    position += ((now_ticks() - updated).max(0) as f64 / 10_000_000.0).min(600.0);
                }
            }
            if duration > 0.0 {
                position = position.min(duration);
            }
            position = position.max(0.0);
        }
        let now = clock.elapsed().as_secs_f64();
        let entry = cache.seen.entry(app.clone()).or_insert((playing, now));
        if entry.0 != playing {
            *entry = (playing, now);
        }
        rows.push(Row {
            app,
            title,
            artist,
            playing,
            position,
            duration,
            since: entry.1,
            cover,
            cover_hash,
            blur,
            accent,
            icon,
            can_shuffle,
            shuffle,
            can_repeat,
            repeat,
        });
    }
    if cache.covers.len() > 8 {
        cache.covers.retain(|k, _| active_cover_keys.contains(k));
    }
    let detected = super::players::scan(&gsmtc_apps);
    cache.desktop_hwnds.clear();
    for d in detected {
        cache.desktop_hwnds.insert(d.app.clone(), d.hwnd);
        let icon = cache.icons.entry(d.app.clone()).or_insert_with(|| super::appicon::for_app(&d.app)).clone();
        let now = clock.elapsed().as_secs_f64();
        let entry = cache.seen.entry(d.app.clone()).or_insert((d.playing, now));
        if entry.0 != d.playing {
            *entry = (d.playing, now);
        }
        rows.push(Row {
            app: d.app,
            title: d.title,
            artist: d.artist,
            playing: d.playing,
            position: 0.0,
            duration: 0.0,
            since: entry.1,
            cover: None,
            cover_hash: 0,
            blur: None,
            accent: None,
            icon,
            can_shuffle: false,
            shuffle: false,
            can_repeat: false,
            repeat: RepeatMode::Off,
        });
    }
    rows
}

/// True when `next` differs meaningfully from `prev` (avoids waking GPUI every second when nothing changed).
fn rows_changed(prev: &[Row], next: &[Row], elapsed: f64) -> bool {
    if prev.len() != next.len() {
        return true;
    }
    for (a, b) in prev.iter().zip(next.iter()) {
        if a.app != b.app
            || a.title != b.title
            || a.artist != b.artist
            || a.playing != b.playing
            || a.can_shuffle != b.can_shuffle
            || a.shuffle != b.shuffle
            || a.can_repeat != b.can_repeat
            || a.repeat != b.repeat
            || (a.duration - b.duration).abs() > 0.5
            || a.accent != b.accent
            || a.cover.as_ref().map(Arc::as_ptr) != b.cover.as_ref().map(Arc::as_ptr)
            || a.icon.as_ref().map(Arc::as_ptr) != b.icon.as_ref().map(Arc::as_ptr)
        {
            return true;
        }
        if a.duration > 0.0 || b.duration > 0.0 {
            let expected = if a.playing { a.position + elapsed } else { a.position };
            if (b.position - expected).abs() > 2.5 {
                return true;
            }
        }
    }
    false
}

pub fn spawn(tx: Tx) -> mpsc::Sender<Cmd> {
    let (cmd_tx, cmd_rx) = mpsc::channel::<Cmd>();
    let wake_tx = cmd_tx.clone();
    std::thread::spawn(move || {
        super::init_com();
        let Some(mgr) = Manager::RequestAsync().ok().and_then(|op| op.join().ok()) else { return };
        let (w_sessions, w_current) = (wake_tx.clone(), wake_tx.clone());
        let t_sessions = mgr
            .SessionsChanged(&TypedEventHandler::new(move |_, _| {
                let _ = w_sessions.send(Cmd::Refresh);
                Ok(())
            }))
            .ok();
        let t_current = mgr
            .CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
                let _ = w_current.send(Cmd::Refresh);
                Ok(())
            }))
            .ok();
        let clock = Instant::now();
        let mut cache = Cache::default();
        let mut last_rows: Vec<Row> = Vec::new();
        let mut last_sent = Instant::now();
        let mut first = true;
        let mut fast_polls: u8 = 0;
        loop {
            // Wake instantly on GSMTC push events or commands; poll fast right after a transport click
            // or while a GSMTC session is awaiting delayed cover art, and back off to 2.5 s when idle.
            cache.pending_cover.retain(|_, t| t.elapsed() < Duration::from_secs(3));
            let awaiting_cover = !cache.pending_cover.is_empty();
            let any_active = last_rows.iter().any(|r| r.playing) || !cache.desktop_hwnds.is_empty();
            let timeout = if fast_polls > 0 || awaiting_cover {
                Duration::from_millis(150)
            } else if any_active {
                Duration::from_millis(1000)
            } else {
                Duration::from_millis(2500)
            };
            let cmd = cmd_rx.recv_timeout(timeout);
            let mut force = first;
            let mut should_read = first;
            let mut handle = |c: Cmd| match c {
                Cmd::Toggle(app) => {
                    if let Some(s) = find(&mgr, &app) {
                        let _ = s.TryTogglePlayPauseAsync();
                    } else if let Some(hwnd) = cache.desktop_hwnds.get(&app).copied() {
                        super::players::send_command(hwnd, super::players::Transport::Toggle);
                    }
                    fast_polls = 3;
                }
                Cmd::Next(app) => {
                    if let Some(s) = find(&mgr, &app) {
                        let _ = s.TrySkipNextAsync();
                    } else if let Some(hwnd) = cache.desktop_hwnds.get(&app).copied() {
                        super::players::send_command(hwnd, super::players::Transport::Next);
                    }
                    fast_polls = 3;
                }
                Cmd::Previous(app) => {
                    if let Some(s) = find(&mgr, &app) {
                        let _ = s.TrySkipPreviousAsync();
                    } else if let Some(hwnd) = cache.desktop_hwnds.get(&app).copied() {
                        super::players::send_command(hwnd, super::players::Transport::Previous);
                    }
                    fast_polls = 3;
                }
                Cmd::Seek(app, secs) => {
                    if let Some(s) = find(&mgr, &app) {
                        let _ = s.TryChangePlaybackPositionAsync((secs * 10_000_000.0) as i64).and_then(|o| o.join());
                    }
                    force = true;
                    should_read = true;
                }
                Cmd::Shuffle(app, active) => {
                    if let Some(s) = find(&mgr, &app) {
                        let _ = s.TryChangeShuffleActiveAsync(active);
                    }
                    fast_polls = 3;
                }
                Cmd::Repeat(app, mode) => {
                    if let Some(s) = find(&mgr, &app) {
                        let m = match mode {
                            RepeatMode::Off => MediaPlaybackAutoRepeatMode::None,
                            RepeatMode::All => MediaPlaybackAutoRepeatMode::List,
                            RepeatMode::One => MediaPlaybackAutoRepeatMode::Track,
                        };
                        let _ = s.TryChangeAutoRepeatModeAsync(m);
                    }
                    fast_polls = 3;
                }
                Cmd::Volume(v) => {
                    super::volume::set(v);
                }
                Cmd::Mute(muted) => {
                    super::volume::set_mute(muted);
                }
                Cmd::Pause(apps) => {
                    for app in apps {
                        if let Some(s) = find(&mgr, &app) {
                            let _ = s.TryPauseAsync();
                        } else if let Some(hwnd) = cache.desktop_hwnds.get(&app).copied() {
                            super::players::send_command(hwnd, super::players::Transport::Pause);
                        }
                    }
                    fast_polls = 3;
                }
                Cmd::Activate(app) => {
                    let _ = super::appicon::activate_app(&app);
                }
                Cmd::Refresh => {
                    should_read = true;
                }
            };
            match cmd {
                Ok(c) => {
                    handle(c);
                    while let Ok(more) = cmd_rx.try_recv() {
                        handle(more);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    fast_polls = fast_polls.saturating_sub(1);
                    should_read = true;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    for (ws, t1, t2, t3) in cache.watched.drain(..) {
                        let _ = ws.RemovePlaybackInfoChanged(t1);
                        let _ = ws.RemoveMediaPropertiesChanged(t2);
                        let _ = ws.RemoveTimelinePropertiesChanged(t3);
                    }
                    if let Some(t) = t_sessions {
                        let _ = mgr.RemoveSessionsChanged(t);
                    }
                    if let Some(t) = t_current {
                        let _ = mgr.RemoveCurrentSessionChanged(t);
                    }
                    return;
                }
            }
            first = false;
            if !should_read {
                continue;
            }
            if super::MUSIC_ON.load(std::sync::atomic::Ordering::Relaxed) {
                let rows = read(&mgr, &clock, &mut cache, &wake_tx);
                // Track GSMTC sessions that switched track before their thumbnail was ready so we poll at 150 ms until art arrives.
                cache.pending_cover.retain(|app, _| rows.iter().any(|r| &r.app == app && r.cover.is_none()));
                for r in &rows {
                    if cache.desktop_hwnds.contains_key(&r.app) {
                        continue;
                    }
                    if r.cover.is_some() {
                        cache.pending_cover.remove(&r.app);
                    } else if last_rows
                        .iter()
                        .find(|p| p.app == r.app)
                        .is_some_and(|p| p.title != r.title || p.artist != r.artist || p.cover.is_some())
                    {
                        cache.pending_cover.insert(r.app.clone(), Instant::now());
                    }
                }
                let elapsed = last_sent.elapsed().as_secs_f64();
                if force || rows_changed(&last_rows, &rows, elapsed) {
                    last_rows = rows.clone();
                    last_sent = Instant::now();
                    if !tx.send(Event::Media(rows)) {
                        return;
                    }
                }
            } else if force || !last_rows.is_empty() {
                last_rows.clear();
                last_sent = Instant::now();
                if !tx.send(Event::Media(Vec::new())) {
                    return;
                }
            }
        }
    });
    cmd_tx
}
