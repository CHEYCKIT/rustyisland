//! The island's window and view: turns `island-core`'s decisions into pixels.
//!
//! Frames: while anything moves, `render` asks for the next frame itself (`request_animation_frame`), so the motion is
//! paced by the display (60, 120, 144 Hz) and not by a timer. An adaptive poll reads inputs (8 ms while active/near top,
//! 32 ms while idle) and wakes the view only when something changed.
//!
//! Window transparency: we open the window directly with `cx.open_window_sync` instead of `gpui_kit::open_window`, so
//! `gpui_component`'s `RootPlugin` never paints an opaque white background across the overlay.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use island_core::calendar::{self, CalDate, CalOccurrence};
use island_core::clipboard::{Entry as ClipEntry, History, preview};
use island_core::clock;
use island_core::cover::{Cover, Rect};
use island_core::devices::Kind;
use island_core::flip;
use island_core::wash;
use island_core::geometry::{self, Layout, RectF};
use island_core::i18n::{Arg, Catalog};
use island_core::look::{RustyLook, blend_over};
use island_core::marquee::{self, Marquee};
use island_core::media::{self, AppFilter, AutoPause};
use island_core::motion::{Anim, Spring};
use island_core::notifications::{Feed, Notif, RelativeAge, is_own, own_id, relative_age};
use island_core::settings::{Backdrop, ClipLayout, FilterMode, IdleMode, IdleNotch, Monitor, ProgressStyle, Settings, Style, TimerView, VisualizerStyle};
use island_core::shelf::{self, Shelf};
use island_core::waveform::{self, BeatDetector};
use island_core::stopwatch::{self, Stopwatch};
use island_core::state::{Island, Mode, Tab, Timing};
use island_core::timer::{FOCUS_PRESETS_SECS, PRESETS_SECS, Timer, TimerPhase};
use island_core::track_change::{self, TrackChange};
use windows::Win32::Foundation::HWND;

use crate::glass::{self, Poll, ShapeGlass};
use crate::win::{
    self, Event,
    media::{Cmd, Row},
    sysinfo::SysInfo,
    unix_now,
};

const ACCENT: u32 = 0xffa31a;
const BADGE_FG: u32 = 0x1a1204;
const RUSTY_EMBER: u32 = 0xff6a1a;
const RUSTY_EMBER_DARK: u32 = 0xd9480f;

static BRICOLAGE_FONT: &[u8] = include_bytes!("../fonts/BricolageGrotesque-Regular.otf");
static RUSTY_FONT_READY: AtomicBool = AtomicBool::new(false);

fn register_rusty_font(cx: &App) {
    if RUSTY_FONT_READY.swap(true, Ordering::Relaxed) {
        return;
    }
    if cx
        .text_system()
        .add_fonts(vec![std::borrow::Cow::Borrowed(BRICOLAGE_FONT)])
        .is_err()
    {
        RUSTY_FONT_READY.store(false, Ordering::Relaxed);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum OsdKind {
    Volume { muted: bool },
    Brightness,
    LockKey { key: LockKeyKind, on: bool },
    Toggle {
        icon: &'static str,
        label: String,
        state: ToggleState,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToggleState {
    On,
    Off,
    Muted,
    Unmuted,
    Toggled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LockKeyKind {
    Caps,
    Num,
    Scroll,
}

fn pick_font(installed: &[String], candidates: &[&str], fallback: &str) -> SharedString {
    for &c in candidates {
        if installed.iter().any(|n| n.eq_ignore_ascii_case(c)) {
            return SharedString::from(c.to_string());
        }
    }
    SharedString::from(fallback.to_string())
}


/// Theme colors for dark and light modes.
#[derive(Clone, Copy)]
struct Pal {
    text: u32,
    dim: u32,
    chip: u32,
    card: u32,
    hover: u32,
    ctl: u32,
    track: u32,
    prog: u32,
    search: u32,
    sep: u32,
    chip_on_bg: u32,
    chip_on_text: u32,
    chip_off_bg: u32,
    toggle_border: u32,
    /// Large text that says a countdown is over: the accent, darkened where the accent is too pale to read.
    done: u32,
}

fn look_json_path() -> Option<PathBuf> {
    if let Ok(base) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(base).join("rustyfiles-addons").join("look.json");
        if p.is_file() {
            return Some(p);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let p = exe.parent()?.parent()?.parent()?.join("look.json");
    p.is_file().then_some(p)
}

fn read_rusty_look() -> (Option<RustyLook>, Option<std::time::SystemTime>) {
    let Some(path) = look_json_path() else {
        return (None, None);
    };
    let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    let look = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| RustyLook::from_json(&s));
    (look, mtime)
}

fn palette(dark: bool, rusty: bool, look: Option<&RustyLook>) -> Pal {
    if rusty {
        if let Some(l) = look {
            let base = if dark { 0x18181cu32 } else { 0xf3f3f3u32 };
            return Pal {
                text: l.text,
                dim: l.text_secondary,
                chip: blend_over(l.card, base),
                card: l.card,
                hover: l.hover,
                ctl: l.selection,
                track: if dark { 0xffffff24 } else { 0x00000024 },
                prog: (l.accent << 8) | 0xf2,
                search: l.hover,
                sep: l.border,
                chip_on_bg: (l.accent << 8) | 0xe6,
                chip_on_text: l.accent_text,
                chip_off_bg: l.hover,
                toggle_border: (l.accent << 8) | 0x88,
                done: l.accent,
            };
        }
        return if dark {
            Pal {
                text: 0xf2f0ec,
                dim: 0x9d9ba2,
                chip: 0x1c1c1f,
                card: 0xffffff0b,
                hover: 0xff6a1a1f,
                ctl: 0xffffff14,
                track: 0xffffff1c,
                prog: 0xff6a1af2,
                search: 0xffffff12,
                sep: 0xffffff17,
                chip_on_bg: 0xff6a1ae6,
                chip_on_text: 0x050505,
                chip_off_bg: 0xffffff0f,
                toggle_border: 0xff6a1a88,
                done: RUSTY_EMBER,
            }
        } else {
            Pal {
                text: 0x141416,
                dim: 0x6c6a72,
                chip: 0xeae8e4,
                card: 0x1414160d,
                hover: 0xff6a1a18,
                ctl: 0x14141612,
                track: 0x14141622,
                prog: 0xd9480ff2,
                search: 0x14141610,
                sep: 0x1414161a,
                chip_on_bg: 0xd9480feb,
                chip_on_text: 0xf2f0ec,
                chip_off_bg: 0x1414160f,
                toggle_border: 0xd9480f88,
                done: RUSTY_EMBER_DARK,
            }
        };
    }
    if dark {
        Pal {
            text: 0xf2f2f5,
            dim: 0x9a9aa6,
            chip: 0x23232b,
            card: 0xffffff14,
            hover: 0xffffff18,
            ctl: 0xffffff24,
            track: 0xffffff30,
            prog: 0xffffffe6,
            search: 0xffffff1a,
            sep: 0xffffff30,
            chip_on_bg: 0xffffffe6,
            chip_on_text: 0x111114,
            chip_off_bg: 0xffffff16,
            toggle_border: 0xffffff60,
            done: ACCENT,
        }
    } else {
        Pal {
            text: 0x1c1c22,
            dim: 0x5d5d6a,
            chip: 0xe2e2ea,
            card: 0x0000000f,
            hover: 0x00000014,
            ctl: 0x0000001f,
            track: 0x00000026,
            prog: 0x000000cc,
            search: 0x00000012,
            sep: 0x00000026,
            chip_on_bg: 0x1c1c22e6,
            chip_on_text: 0xf2f2f5,
            chip_off_bg: 0x0000000f,
            toggle_border: 0x00000050,
            done: 0xa35c00,
        }
    }
}

fn frac_in(b: &Bounds<Pixels>, x: Pixels) -> f32 {
    let w = f32::from(b.size.width).max(1.0);
    ((f32::from(x) - f32::from(b.origin.x)) / w).clamp(0.0, 1.0)
}

fn seek_frac_for_style(b: &Bounds<Pixels>, x: Pixels, style: ProgressStyle, scale: f32) -> f32 {
    if style != ProgressStyle::Hearts {
        return frac_in(b, x);
    }
    let pad = 5.0 * scale;
    let w = f32::from(b.size.width);
    let span = (w - pad * 2.0).max(1.0);
    let count = ((span / (12.8 * scale)).floor() as usize).clamp(18, 30);
    let rel = (f32::from(x) - f32::from(b.origin.x) - pad).clamp(0.0, span);
    let raw = rel / span;
    if count <= 1 {
        return raw;
    }
    let idx = (raw * (count - 1) as f32).round().clamp(0.0, (count - 1) as f32);
    idx / (count - 1) as f32
}

/// Set when rustyfiles is a portable copy: the island then keeps its files in `<data>\rustyisland` outside the add-on folder.
pub fn portable() -> Option<&'static island_core::portable::Portable> {
    static P: std::sync::OnceLock<Option<island_core::portable::Portable>> = std::sync::OnceLock::new();
    P.get_or_init(|| {
        let exe = std::env::current_exe().ok()?;
        let cfg = std::env::var_os("RUSTYFILES_CONFIG_DIR").filter(|d| !d.is_empty()).map(PathBuf::from);
        let p = island_core::portable::detect(&exe, cfg.as_deref(), &|p| p.is_file())?;
        island_core::portable::migrate_legacy(&p);
        Some(p)
    })
    .as_ref()
}

/// The island's data folder: `%APPDATA%\rustyisland`, or `<data>\rustyisland` in a portable copy.
pub fn data_dir() -> Option<PathBuf> {
    if let Some(p) = portable() {
        return Some(p.own.clone());
    }
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("rustyisland"))
}

pub fn settings_path() -> Option<PathBuf> {
    Some(data_dir()?.join("settings.toml"))
}

/// rustyfiles passes `--lang <code>` ("fr-FR", "zh-CN", "tr", or "system") when launching the island.
fn lang_arg() -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--lang" {
            return args.next();
        }
    }
    None
}

/// The locale code to translate to: what rustyfiles passed, or the Windows UI language for "system" / nothing.
fn locale_code() -> String {
    match lang_arg() {
        Some(c) if !c.trim().is_empty() && !c.eq_ignore_ascii_case("system") => c,
        _ => win::sysinfo::system_locale_code().to_string(),
    }
}

/// Paths of the user's translation override files for a locale, next to the executable (`i18n/fr.toml`, `i18n/fr-FR.toml`).
fn translation_paths(code: &str) -> Vec<PathBuf> {
    let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.join("i18n"))) else { return Vec::new() };
    let stem = island_core::i18n::file_stem(code);
    let mut names = vec![format!("{stem}.toml")];
    if !code.eq_ignore_ascii_case(&stem) {
        names.push(format!("{code}.toml"));
    }
    names.into_iter().map(|n| dir.join(n)).collect()
}

/// Builds the active catalog: the built-in one for the language (if any), plus the user's override files.
///
/// An override file is optional and may be hand-edited; a missing or malformed file is logged and ignored, so a broken
/// translation can never keep the island from starting.
fn load_catalog() -> Catalog {
    let code = locale_code();
    let mut catalog = island_core::i18n::builtin_for(&code).unwrap_or_default();
    for path in translation_paths(&code) {
        match std::fs::read_to_string(&path) {
            Ok(text) => match Catalog::from_toml(&text) {
                Ok(user) => catalog.merge(user),
                Err(e) => win::log::log(&format!("translation file not read ({e}); using the built-in baseline")),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => win::log::log(&format!("translation file not read ({e}); using the built-in baseline")),
        }
    }
    catalog
}

fn history_path() -> Option<PathBuf> {
    Some(settings_path()?.with_file_name("clipboard.json"))
}

fn clips_dir() -> Option<PathBuf> {
    Some(settings_path()?.with_file_name("clips"))
}

fn clip_png_path(hash: u64) -> Option<PathBuf> {
    Some(clips_dir()?.join(format!("{hash:016x}.png")))
}

fn clip_asset_path(hash: u64, gif: bool) -> Option<PathBuf> {
    let ext = if gif { "gif" } else { "png" };
    Some(clips_dir()?.join(format!("{hash:016x}.{ext}")))
}

/// The settings file as it is right now, without `load_settings`' first-start side effects (the log
/// line and the Run-key rewrite). `reconcile` polls this every couple of seconds; `None` while the
/// file is missing or mid-write, so callers keep the windows they already have.
fn read_settings() -> Option<Settings> {
    let path = settings_path()?;
    let text = std::fs::read_to_string(path).ok()?;
    Settings::parse(&text).ok()
}

fn load_settings() -> Settings {
    let Some(path) = settings_path() else {
        return Settings::default();
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => match Settings::parse(&text) {
            Ok(s) => {
                win::log::log(&format!(
                    "start with Windows: {}{}",
                    s.start_with_windows,
                    if win::startup::disabled_by_windows() { " (disabled in Task Manager)" } else { "" }
                ));
                // The store keeps each version in its own folder, so the Run entry written by an older version points at a
                // folder that no longer exists after an update: write it again at every start.
                if s.start_with_windows {
                    win::startup::set(true);
                }
                s
            }
            Err(e) => {
                win::log::log(&format!("settings.toml not read ({e}); using the defaults"));
                Settings::default()
            }
        },
        Err(_) => {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            // Starting with Windows is the user's choice, off until they turn it on in Settings.
            let s = Settings::default();
            let _ = std::fs::write(&path, s.to_toml());
            win::startup::set(s.start_with_windows);
            s
        }
    }
}

fn save_settings(s: &Settings) {
    if let Some(p) = settings_path() {
        let _ = std::fs::write(p, s.to_toml());
    }
}

fn timing(s: &Settings) -> Timing {
    Timing {
        open_on_hover: s.open_on_hover,
        hover_delay: s.hover_delay_ms as f64 / 1000.0,
        close_delay: s.close_delay_ms as f64 / 1000.0,
        peek_secs: s.notification_seconds as f64,
        // "Always show" overrides the three ways of hiding.
        hide_on_fullscreen: s.hide_on_fullscreen && !s.always_show,
        hide_on_maximized: s.hide_on_maximized && !s.always_show,
        always_hide: s.always_hide && !s.always_show,
    }
}

/// The island's fill over `rf-glass` (or opaque for `Solid` / before glass starts).
fn fill(b: Backdrop, dark: bool, glass_running: bool, rusty: bool, look: Option<&RustyLook>) -> Rgba {
    if b == Backdrop::Solid || !glass_running {
        if rusty {
            if let Some(l) = look {
                if l.black {
                    return rgba(0x000000ff);
                }
                let base = if dark { 0x1c1c1cu32 } else { 0xf3f3f3u32 };
                return rgba((blend_over(l.window_bg, base) << 8) | 0xff);
            }
        }
        return match (dark, rusty) {
            (true, true) => rgba(0x08080aff),
            (false, true) => rgba(0xf2f0ecff),
            (true, false) => rgba(0x0b0b0eff),
            (false, false) => rgba(0xf5f5f8ff),
        };
    }
    if b == Backdrop::HyperGlass && rusty {
        if let Some(g) = look.and_then(|l| l.glass) {
            let (rgb, base_a) = if dark { (0x202020u32, 0x2eu32) } else { (0xf3f3f3u32, 0x33u32) };
            let a = ((base_a as f32 * (g.surface / 50.0)).round().clamp(0.0, 255.0)) as u32;
            return rgba((rgb << 8) | a);
        }
    }
    match (b, dark) {
        // Exact veil opacity of rustyfiles' theme.rs::glass_washes(dark, 50).
        (Backdrop::HyperGlass, true) => rgba(0x2020202e),
        (Backdrop::HyperGlass, false) => rgba(0xf3f3f333),
        (Backdrop::Acrylic, true) => rgba(0x0b0b0e78),
        (Backdrop::Acrylic, false) => rgba(0xffffff8c),
        (Backdrop::Mica, true) => rgba(0x16161b99),
        (Backdrop::Mica, false) => rgba(0xf0f0f5a8),
        (Backdrop::MicaAlt, true) => rgba(0x101015a6),
        (Backdrop::MicaAlt, false) => rgba(0xe8e8efa8),
        (Backdrop::Solid, _) => rgba(0x0b0b0eff),
    }
}

/// rustyfiles passes `--theme light|dark|black|system` when launching the island.
fn theme_arg() -> Option<bool> {
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--theme" {
            return args.next().and_then(|t| match t.as_str() {
                "light" => Some(false),
                "dark" | "black" => Some(true),
                _ => None,
            });
        }
    }
    None
}

/// rustyfiles can pass `--quit-with <pid>`: the island exits when that process exits.
fn owner_arg() -> Option<u32> {
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--quit-with" {
            return args.next().and_then(|p| p.parse().ok());
        }
    }
    None
}

fn dark_now(window: &Window, override_dark: Option<bool>) -> bool {
    override_dark.unwrap_or_else(|| {
        matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        )
    })
}

pub fn run() {
    win::log::install_panic_hook();
    let quit = std::env::args().any(|a| a == "--quit");
    // taking over from an older version: wait for it to leave
    let mut args = std::env::args();
    if args.any(|a| a == "--after") {
        if let Some(pid) = args.next().and_then(|p| p.parse().ok()) {
            let mut old = win::owner::OwnerWatch::pid(pid);
            for _ in 0..100 {
                if old.gone() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    let Some(_guard) = win::instance::acquire(quit) else {
        return;
    };
    win::log::log(&format!(
        "start v{} (rf-gpui frameless)",
        env!("CARGO_PKG_VERSION")
    ));
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let theme = theme_arg();
            let owner_pid = owner_arg();

            // The watcher threads run once and broadcast to every island view (one per monitor in
            // "every monitor" mode). Each view also gets a private channel for its menu and cover.
            let events = win::Tx::new(win::kept);
            win::instance::listen(events.clone());
            win::clipboard::spawn(events.clone());
            let toast_cmd = win::toasts::spawn(events.clone());
            win::volume::spawn(events.clone());
            win::mic::spawn(events.clone());
            win::brightness::spawn(events.clone());
            win::sysinfo::spawn(events.clone());
            win::lockkeys::spawn(events.clone());
            win::calendar::spawn(events.clone());
            win::osd::spawn();
            win::devices::spawn(events.clone());
            let media_cmd = win::media::spawn(events.clone());
            win::CLIPBOARD_ON.store(true, Ordering::Relaxed);
            win::TOASTS_ON.store(true, Ordering::Relaxed);
            win::MUSIC_ON.store(true, Ordering::Relaxed);

            // right after sign-in the display may not be there yet
            let mut found = cx.primary_display();
            for _ in 0..40 {
                if found.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
                found = cx.primary_display();
            }
            if found.is_none() {
                win::log::log("no display");
                return;
            }

            let shared = Shared {
                events,
                media_cmd,
                toast_cmd,
            };
            let wins = Rc::new(RefCell::new(Vec::<AnyWindowHandle>::new()));
            reconcile(cx, &shared, theme, owner_pid, &wins);
            // Keep the window set in step with the displays and the Monitor setting (hot-plug included).
            let shared_loop = shared.clone();
            let wins_loop = wins.clone();
            cx.spawn(async move |cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_secs(4))
                        .await;
                    cx.update(|app| reconcile(app, &shared_loop, theme, owner_pid, &wins_loop));
                }
            })
            .detach();
        });
}

/// Opens the island window on one display.
fn open_island(
    app: &mut App,
    display: &Rc<dyn PlatformDisplay>,
    shared: &Shared,
    theme: Option<bool>,
    owner_pid: Option<u32>,
    is_primary: bool,
) -> Option<AnyWindowHandle> {
    let s = load_settings();
    let b = display.bounds();
    let m = RectF::new(
        f32::from(b.origin.x),
        f32::from(b.origin.y),
        f32::from(b.size.width),
        f32::from(b.size.height),
    );
    let layout = geometry::layout(s.style, s.size_percent, s.pill_gap, m);
    let w = layout.window;
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(w.x), px(w.y)),
            size: size(px(w.w), px(w.h)),
        })),
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_min_size: Some(size(px(1.0), px(1.0))),
        // draw at display refresh rate even while another app has keyboard focus
        inactive_frame_interval: None,
        // ALWAYS Transparent: DWM Mica/Acrylic turn flat grey on WS_EX_NOACTIVATE tool windows;
        // all glass backdrops are rendered by rf-glass behind the exact island shape.
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    // Open directly via open_window_sync (NOT gpui_kit::open_window) so gpui_base::Root /
    // gpui_component::WindowState never paint an opaque white #FFFFFF background behind the island.
    match app.open_window_sync(options, move |window, cx| {
        cx.new(|cx| {
            IslandView::new(s, layout, m, theme, owner_pid, shared.clone(), is_primary, window, cx)
        })
    }) {
        Ok(h) => {
            win::log::log("window open");
            Some(h.into())
        }
        Err(e) => {
            win::log::log(&format!("window failed: {e:#}"));
            None
        }
    }
}

/// Displays sorted left-to-right, top-to-bottom so `Monitor::Specific(1..)` always refers to the same physical monitor (#46).
fn sorted_displays(app: &App) -> Vec<Rc<dyn PlatformDisplay>> {
    let mut displays = app.displays();
    displays.sort_by(|a, b| {
        let (ba, bb) = (a.bounds(), b.bounds());
        f32::from(ba.origin.x)
            .total_cmp(&f32::from(bb.origin.x))
            .then_with(|| f32::from(ba.origin.y).total_cmp(&f32::from(bb.origin.y)))
    });
    displays
}

/// Makes the open island windows match the Monitor setting and the connected displays:
/// "every monitor" keeps one per display, the others keep a single island (which moves itself
/// under "follows pointer"). Runs at startup and every couple of seconds for display changes.
fn reconcile(
    app: &mut App,
    shared: &Shared,
    theme: Option<bool>,
    owner_pid: Option<u32>,
    wins: &Rc<RefCell<Vec<AnyWindowHandle>>>,
) {
    // A missing or half-written settings file keeps the windows already open rather than flapping. With none open
    // yet there is nothing to keep: a first run has no file, and load_settings is what writes it (#22).
    let s = match read_settings() {
        Some(s) => s,
        None if wins.borrow().is_empty() => load_settings(),
        None => return,
    };
    let displays = sorted_displays(app);
    let primary_id = app.primary_display().map(|d| d.id());

    // Which display each open window is actually on (it can move under "follows pointer").
    let mut entries: Vec<(Option<DisplayId>, AnyWindowHandle)> = Vec::new();
    for &h in wins.borrow().iter() {
        let disp = app
            .update_window(h, |_, w, cx| w.display(cx).map(|d| d.id()))
            .ok()
            .flatten();
        entries.push((disp, h));
    }

    // The displays that should have an island right now.
    let desired: Vec<DisplayId> = match s.monitor {
        Monitor::Every => displays.iter().map(|d| d.id()).collect(),
        Monitor::Primary => primary_id.into_iter().collect(),
        Monitor::FollowPointer => entries
            .first()
            .and_then(|(d, _)| *d)
            .or(primary_id)
            .into_iter()
            .collect(),
        Monitor::Specific(n) => displays
            .get(n.saturating_sub(1))
            .map(|d| d.id())
            .or(primary_id)
            .into_iter()
            .collect(),
    };

    // Close windows on displays that are gone or no longer wanted.
    let mut keep: Vec<(Option<DisplayId>, AnyWindowHandle)> = Vec::new();
    for (disp, h) in entries {
        if disp.map(|id| desired.contains(&id)).unwrap_or(false) {
            keep.push((disp, h));
        } else {
            let _ = app.update_window(h, |_, w, _| w.remove_window());
        }
    }

    // Open islands on wanted displays that have none.
    let single = desired.len() == 1;
    for id in desired {
        if keep.iter().any(|(d, _)| *d == Some(id)) {
            continue;
        }
        if let Some(d) = displays.iter().find(|d| d.id() == id) {
            if let Some(h) = open_island(app, d, shared, theme, owner_pid, single || Some(id) == primary_id) {
                keep.push((Some(id), h));
            }
        }
    }

    *wins.borrow_mut() = keep.into_iter().map(|(_, h)| h).collect();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipView {
    All,
    Snippets,
}

/// A running focus session holds notification pop-ups on every monitor's island, not only the one it was started on.
/// The session's view renews the hold on each poll, so the hold lapses by itself if that view goes away.
static POPUP_HOLD_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
const POPUP_HOLD_MS: u64 = 1000;

fn hold_clock_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

fn popups_held() -> bool {
    hold_clock_ms() < POPUP_HOLD_UNTIL_MS.load(Ordering::Relaxed)
}

/// Where one of the island's own notifications came from, in the place of an app's id.
const TIMER_SOURCE: &str = "rustyisland.timer";
const FOCUS_SOURCE: &str = "rustyisland.focus";

/// What every island view shares: the broadcast event bus and the worker command channels.
/// One view exists per monitor in "every monitor" mode; the watchers themselves run once.
#[derive(Clone)]
struct Shared {
    events: win::Tx,
    media_cmd: Sender<Cmd>,
    toast_cmd: Sender<win::toasts::ToastCmd>,
}

struct IslandView {
    settings: Settings,
    island: Island,
    layout: Layout,
    monitor: RectF,
    /// The island's monitor in physical px, shared with the background cover watcher thread.
    mon_phys: Rect,
    cover_mon: Arc<Mutex<Rect>>,
    scale: f32,
    hwnd: Option<HWND>,
    pending_place: Option<(i32, i32, i32, i32)>,
    theme: Option<bool>,
    dark: bool,
    pal: Pal,
    rusty_look: Option<RustyLook>,
    rusty_look_mtime: Option<std::time::SystemTime>,
    last_look_check: f64,
    owner_pid: Option<u32>,
    owner: Option<win::owner::OwnerWatch>,
    last_owner_check: f64,
    glass: ShapeGlass,
    glass_watch: u64,
    applied_backdrop: Option<Backdrop>,
    start: Instant,
    open: Anim,
    peek: Anim,
    mini: Anim,
    reveal: Anim,
    tuck: Anim,
    oh: Anim,
    animating: bool,
    last_clock_tick: f64,
    last_timer_tick: f64,
    last_eq_tick: f64,
    last_trim: f64,
    startup_trimmed: bool,
    region: [i32; 7],
    ui_font: SharedString,
    display_font: SharedString,
    mono_font: SharedString,
    rusty_font: SharedString,
    feed: Feed,
    history: History,
    clip_view: ClipView,
    filter_page: bool,
    clip_images: HashMap<u64, (Vec<u8>, Arc<win::image::Raw>)>,
    /// Thumbnail or shell icon per clipboard file-drop entry id: `(raw, is_visual_preview)`.
    clip_file_thumbs: HashMap<u64, (Arc<win::image::Raw>, bool)>,
    search: String,
    searching: bool,
    focus: FocusHandle,
    rx: Receiver<Event>,
    /// This view's private channel: its context-menu choice and its own monitor's cover state.
    rx_ui: Receiver<Event>,
    ui_tx: Sender<Event>,
    tx: win::Tx,
    /// On the primary display: second-launch settings and update hand-overs land here only.
    is_primary: bool,
    /// The right-click menu is up: the panel stays as it is.
    menu_open: bool,
    devices: Vec<island_core::devices::Device>,
    last_update_check: f64,
    last_topmost: f64,
    last_region: f64,
    /// The foreign window last seen over the island at the pointer (dead-zone diagnosis).
    cover_hit: Option<isize>,
    media_cmd: Sender<Cmd>,
    toast_cmd: Sender<win::toasts::ToastCmd>,
    rows: Vec<Row>,
    selected_media: Option<String>,
    tab_wheel_acc: f32,
    tab_wheel_at: f64,
    autopause: AutoPause,
    filter: AppFilter,
    toast_access: Option<bool>,
    imgs: HashMap<usize, (Arc<win::image::Raw>, Arc<RenderImage>)>,
    toast_icons: HashMap<u32, Arc<win::image::Raw>>,
    volume: f32,
    muted: bool,
    drag_vol: Option<f32>,
    row_at: Instant,
    seek_b: Rc<Cell<Bounds<Pixels>>>,
    vol_b: Rc<Cell<Bounds<Pixels>>>,
    /// Smoothed playback position per app: (title, seconds, instant).
    shown: HashMap<String, (String, f64, Instant)>,
    /// Hold player reports briefly after a user seek so the bar never snaps back.
    seek_hold: HashMap<String, Instant>,
    drag_seek: Option<f32>,
    /// Tracks `(forward, at)` for invisible ±5s double-click zones flanking the volume slider.
    last_seek_tap: Option<(bool, Instant)>,
    /// Tracks prior hidden state so returning from hidden snaps straight into the mini bar (#65).
    was_hidden: bool,
    /// Tracks whether the island was open on the previous tick so closing arms default-tab reset.
    was_open: bool,
    /// Reset back to `settings.default_tab()` once the close animation fades out (or on next normal reopen).
    pending_default_tab: bool,
    notif_scroll: ScrollHandle,
    device_scroll: ScrollHandle,
    clip_scroll: ScrollHandle,
    shelf_scroll: ScrollHandle,
    settings_scroll: ScrollHandle,
    /// Temporary NotchPixel-style file drop shelf (#44).
    shelf: Shelf,
    shelf_icons: HashMap<PathBuf, Arc<win::image::Raw>>,
    drag_hover_until: f64,
    shelf_press: Option<win::shelf::PressState>,
    shelf_copied_until: f64,
    pin_hover: bool,
    seek_hover: Option<f32>,
    /// Briefly show the mini bar when the song changes.
    mini_flash: f64,
    last_sig: Option<(String, String, String)>,
    media_seen: bool,
    /// Smooth cover grow/brighten (1.0 playing, 0.0 paused).
    play_anim: Anim,
    /// Smooth blur wash fade (1.0 on, 0.0 off).
    blur_anim: Anim,
    /// Live Core Audio beat detector & current pulse (`0.0..=1.0`), used only by Comet.
    beat: BeatDetector,
    last_beat_t: f64,
    beat_pulse: f32,
    /// The running song change (cover flip, title/artist leaving and rising), with the text that is leaving.
    change: Option<TrackChange>,
    leaving: (SharedString, String),
    /// Outgoing track cover/blur held across late-thumbnail track changes and used for the first half of the flip.
    leaving_cover: Option<Arc<win::image::Raw>>,
    leaving_blur: Option<Arc<win::image::Raw>>,
    last_cover_hash: u64,
    /// The cover's current flip picture, dropped from the GPU atlas when the next one replaces it.
    flip_img: RefCell<Option<Arc<RenderImage>>>,
    /// Silhouette-masked music blur wash cached by `(blur_ptr, w_px, h_px, ear_10, top_10, bot_10)`.
    wash_img: RefCell<Option<((usize, u32, u32, i32, i32, i32), Arc<RenderImage>)>>,
    /// Optimistic play/pause override right after clicking toggle (app, expected_playing, expiry_secs).
    play_override: Option<(String, bool, f64)>,
    /// Calendar state read from rustyfiles' cached `.ics` feeds.
    cal_has_feeds: bool,
    cal_events: Vec<CalOccurrence>,
    cal_selected: Option<CalDate>,
    /// The Calendar tab shows the whole month instead of one week.
    cal_month: bool,
    /// Active microphone-using apps and Windows default mic mute state.
    mic: win::mic::MicState,
    /// When true on the Music tab (and mic is active), show the Mic/Deafen control page.
    music_page_mic: bool,
    /// Preferred mic-using app exe when multiple apps use the mic simultaneously.
    selected_mic_exe: Option<String>,
    /// System battery, 12h/24h locale time, date, and calendar names.
    sysinfo: SysInfo,
    /// Caps/Num/Scroll Lock toggle state, for the lock-key OSD (#34).
    lock_keys: win::lockkeys::LockKeys,
    /// Countdown timer state machine.
    timer: Timer,
    timer_done_until: f64,
    /// The Focus view's countdown, apart from the Timer view's so both can run.
    focus_timer: Timer,
    /// Whether the "done" banner is for the focus session rather than the timer.
    focus_done: bool,
    /// Stopwatch of the Timer tab's Stopwatch view.
    stopwatch: Stopwatch,
    last_sw_tick: f64,
    /// System volume / brightness OSD mini-island.
    osd_kind: Option<OsdKind>,
    osd_until: f64,
    osd_anim: Anim,
    osd_val: Anim,
    /// Measured boxes for marquee scrolling texts.
    mq_boxes: RefCell<HashMap<String, Rc<Cell<Bounds<Pixels>>>>>,
    /// Scroll state per scrolling text: the machine, when it last moved, and whether the text overflows its box.
    mq: RefCell<HashMap<String, (Marquee, Instant, bool)>>,
    /// Set while some text is scrolling, so the loop keeps drawing.
    mq_active: Cell<bool>,
    /// Active translation catalog, resolved from the system language and user override file.
    catalog: Catalog,
}

impl IslandView {
    /// Translates an English source string via the active catalog.
    fn tr(&self, key: &str) -> String {
        self.catalog.tr(key).to_string()
    }

    /// Translates an English source string and substitutes its placeholders.
    fn trf(&self, key: &str, args: &[Arg<'_>]) -> String {
        self.catalog.tr_args(key, args).into_owned()
    }

    /// Formats a relative age using the shared boundary logic and active catalog.
    fn ago_text(&self, now: u64, at: u64) -> String {
        match relative_age(now, at) {
            RelativeAge::Now => self.tr("now"),
            RelativeAge::Minutes(m) => self.trf("{} min", &[Arg::Pos(&m.to_string())]),
            RelativeAge::Hours(h) => self.trf("{} h", &[Arg::Pos(&h.to_string())]),
            RelativeAge::Yesterday => self.tr("yesterday"),
            RelativeAge::Days(d) => self.trf("{} d", &[Arg::Pos(&d.to_string())]),
        }
    }

    fn owner_for(pid: Option<u32>, s: &Settings) -> Option<win::owner::OwnerWatch> {
        if let Some(p) = pid {
            Some(win::owner::OwnerWatch::pid(p))
        } else if s.close_with_rustyfiles {
            Some(win::owner::OwnerWatch::exe("rustyfiles.exe"))
        } else {
            None
        }
    }

    fn new(
        settings: Settings,
        layout: Layout,
        monitor: RectF,
        theme: Option<bool>,
        owner_pid: Option<u32>,
        shared: Shared,
        is_primary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hwnd = win::window::hwnd(window);
        let dark = dark_now(window, theme);
        let scale = window.scale_factor();
        win::log::log(&format!(
            "hwnd {:?}, scale {}, dark {}, theme {}",
            hwnd.map(|h| h.0 as usize),
            scale,
            dark,
            if theme.is_some() { "arg" } else { "system" }
        ));
        if let Some(h) = hwnd {
            win::window::make_overlay(h);
        }
        let (mon_phys, scale, monitor, layout) = if let Some((rect, mon_scale)) =
            hwnd.and_then(win::window::monitor_for_window)
        {
            let r = Rect::new(rect.0, rect.1, rect.2, rect.3);
            let s = if (window.scale_factor() - mon_scale).abs() > 0.001 {
                window.scale_factor()
            } else {
                mon_scale
            };
            let m = RectF::new(
                r.left as f32 / s,
                r.top as f32 / s,
                (r.right - r.left) as f32 / s,
                (r.bottom - r.top) as f32 / s,
            );
            let l = geometry::layout(settings.style, settings.size_percent, settings.pill_gap, m);
            (r, s, m, l)
        } else {
            let s = window.scale_factor();
            let r = Rect::new(
                (monitor.x * s).round() as i32,
                (monitor.y * s).round() as i32,
                (monitor.right() * s).round() as i32,
                (monitor.bottom() * s).round() as i32,
            );
            (r, s, monitor, layout)
        };
        let cover_mon = Arc::new(Mutex::new(mon_phys));

        let mut island = Island::new(timing(&settings));
        let mut tabs = settings.tabs();
        tabs.push(Tab::Settings);
        island.set_available(&tabs);
        if let Some(def) = settings.default_tab() {
            island.select_tab(def);
        }

        // The watcher threads run once for the whole app and broadcast to every view; this view
        // subscribes its own channel and keeps a private one for its menu and monitor cover.
        let (ui_tx, rx_ui) = channel();
        let rx = shared.events.subscribe();
        win::cover::spawn(ui_tx.clone(), cover_mon.clone());
        let toast_cmd = shared.toast_cmd.clone();
        let media_cmd = shared.media_cmd.clone();

        let installed = cx.text_system().all_font_names();
        let ui_font = pick_font(
            &installed,
            &[
                "Segoe UI Variable Text",
                "Segoe UI Variable Display",
                "Segoe UI Variable",
                "Inter",
                "Segoe UI",
            ],
            ".SystemUIFont",
        );
        let display_font = pick_font(
            &installed,
            &[
                "Segoe UI Variable Display",
                "Inter",
                "Segoe UI Variable",
                "Segoe UI",
            ],
            ui_font.as_ref(),
        );
        let mono_font = pick_font(
            &installed,
            &["Cascadia Mono", "JetBrains Mono", "Consolas", "Courier New"],
            ui_font.as_ref(),
        );
        if settings.rusty_theme {
            register_rusty_font(cx);
        }
        let rusty_font: SharedString = "Bricolage Grotesque".into();
        win::sysinfo::set_metrics_enabled(settings.idle_info_active());
        let clipboard_enabled = settings.tab_shown(Tab::Clipboard);
        win::CLIPBOARD_ON.store(clipboard_enabled, std::sync::atomic::Ordering::Relaxed);
        let sysinfo = win::sysinfo::read_now();
        let lock_keys = win::lockkeys::read_now();
        let catalog = load_catalog();

        let mut clip_images: HashMap<u64, (Vec<u8>, Arc<win::image::Raw>)> = HashMap::new();
        let mut clip_file_thumbs: HashMap<u64, (Arc<win::image::Raw>, bool)> = HashMap::new();
        let mut imgs: HashMap<usize, (Arc<win::image::Raw>, Arc<RenderImage>)> = HashMap::new();
        let history = if settings.clipboard_persist && clipboard_enabled {
            let h = history_path()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .map(|t| History::from_json(&t, settings.clipboard_max as usize))
                .unwrap_or_default();
            for e in h.entries() {
                if let Some(meta) = e.image {
                    if let Some(path) = clip_asset_path(meta.hash, meta.gif) {
                        if let Ok(png) = std::fs::read(&path).or_else(|_| {
                            clip_png_path(meta.hash)
                                .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))
                                .and_then(std::fs::read)
                        }) {
                            if let Some(thumb) = win::clipboard::decode_thumb(&png) {
                                let key = Arc::as_ptr(&thumb) as usize;
                                if let Some(buf) =
                                    image::RgbaImage::from_raw(thumb.w, thumb.h, thumb.bgra.clone())
                                {
                                    imgs.insert(
                                        key,
                                        (
                                            thumb.clone(),
                                            Arc::new(RenderImage::new(vec![image::Frame::new(
                                                buf,
                                            )])),
                                        ),
                                    );
                                }
                                clip_images.insert(meta.hash, (png, thumb));
                            }
                        }
                    }
                } else if let Some(first) = e.files.first() {
                    let (thumb, is_preview) = win::clipboard::file_preview(std::path::Path::new(first), true);
                    if let Some(thumb) = thumb {
                        let key = Arc::as_ptr(&thumb) as usize;
                        if let Some(buf) = image::RgbaImage::from_raw(thumb.w, thumb.h, thumb.bgra.clone()) {
                            imgs.insert(
                                key,
                                (thumb.clone(), Arc::new(RenderImage::new(vec![image::Frame::new(buf)]))),
                            );
                        }
                        clip_file_thumbs.insert(e.id, (thumb, is_preview));
                    }
                }
            }
            h
        } else {
            History::new()
        };

        cx.spawn_in(window, async move |this, cx| {
            let mut wait = Duration::from_millis(8);
            loop {
                cx.background_executor().timer(wait).await;
                match this.update_in(cx, |this, window, cx| this.poll(window, cx)) {
                    Ok(next) => wait = next,
                    Err(_) => break,
                }
            }
        })
        .detach();

        let k = layout.scale as f64;
        let owner = Self::owner_for(owner_pid, &settings);
        let blur_init = if settings.music_blur { 1.0 } else { 0.0 };
        let (rusty_look, rusty_look_mtime) = read_rusty_look();
        let init_tab = island.tab();
        let mut this = IslandView {
            island,
            layout,
            monitor,
            mon_phys,
            cover_mon,
            scale,
            hwnd,
            pending_place: None,
            theme,
            dark,
            pal: palette(dark, settings.rusty_theme, rusty_look.as_ref()),
            rusty_look,
            rusty_look_mtime,
            last_look_check: 0.0,
            owner_pid,
            owner,
            last_owner_check: 0.0,
            glass: ShapeGlass::default(),
            glass_watch: 0,
            applied_backdrop: None,
            start: Instant::now(),
            open: Anim::new(0.0, Spring::CLOSE),
            peek: Anim::new(0.0, Spring::SNAP),
            mini: Anim::new(0.0, Spring::SNAP),
            reveal: Anim::new(1.0, Spring::OPEN),
            tuck: Anim::new(0.0, Spring::CLOSE),
            oh: Anim::new(
                geometry::open_height(init_tab, 1) as f64 * k,
                Spring::OPEN,
            ),
            animating: false,
            last_clock_tick: 0.0,
            last_timer_tick: 0.0,
            last_eq_tick: 0.0,
            last_trim: 0.0,
            startup_trimmed: false,
            region: [i32::MIN; 7],
            ui_font,
            display_font,
            mono_font,
            rusty_font,
            feed: Feed::new(50),
            history,
            clip_view: ClipView::All,
            filter_page: false,
            clip_images,
            clip_file_thumbs,
            search: String::new(),
            searching: false,
            focus: cx.focus_handle(),
            rx,
            rx_ui,
            ui_tx,
            tx: shared.events,
            is_primary,
            menu_open: false,
            devices: Vec::new(),
            last_update_check: 0.0,
            last_topmost: 0.0,
            last_region: 0.0,
            cover_hit: None,
            media_cmd,
            toast_cmd,
            rows: Vec::new(),
            selected_media: None,
            tab_wheel_acc: 0.0,
            tab_wheel_at: 0.0,
            autopause: AutoPause::new(),
            filter: settings.music_app_filter(),
            toast_access: None,
            imgs,
            toast_icons: HashMap::new(),
            volume: 0.5,
            muted: false,
            drag_vol: None,
            row_at: Instant::now(),
            seek_b: Rc::new(Cell::new(Bounds::default())),
            vol_b: Rc::new(Cell::new(Bounds::default())),
            shown: HashMap::new(),
            seek_hold: HashMap::new(),
            drag_seek: None,
            last_seek_tap: None,
            was_hidden: false,
            was_open: false,
            pending_default_tab: false,
            notif_scroll: ScrollHandle::new(),
            device_scroll: ScrollHandle::new(),
            clip_scroll: ScrollHandle::new(),
            shelf_scroll: ScrollHandle::new(),
            settings_scroll: ScrollHandle::new(),
            shelf: Shelf::new(),
            shelf_icons: HashMap::new(),
            drag_hover_until: 0.0,
            shelf_press: None,
            shelf_copied_until: 0.0,
            pin_hover: false,
            seek_hover: None,
            mini_flash: 0.0,
            last_sig: None,
            media_seen: false,
            play_anim: Anim::new(0.0, Spring::new(26.0, 0.82)),
            blur_anim: Anim::new(blur_init, Spring::new(14.0, 1.0)),
            beat: BeatDetector::new(),
            last_beat_t: 0.0,
            beat_pulse: 0.0,
            change: None,
            leaving: (SharedString::default(), String::new()),
            leaving_cover: None,
            leaving_blur: None,
            last_cover_hash: 0,
            flip_img: RefCell::new(None),
            wash_img: RefCell::new(None),
            play_override: None,
            cal_has_feeds: false,
            cal_events: Vec::new(),
            cal_selected: None,
            cal_month: false,
            mic: win::mic::MicState::default(),
            music_page_mic: false,
            selected_mic_exe: None,
            sysinfo,
            lock_keys,
            timer: Timer::new(),
            timer_done_until: 0.0,
            focus_timer: Timer::focus(),
            focus_done: false,
            stopwatch: Stopwatch::new(),
            last_sw_tick: 0.0,
            osd_kind: None,
            osd_until: 0.0,
            osd_anim: Anim::new(0.0, Spring::SNAP),
            osd_val: Anim::new(0.5, Spring::new(32.0, 1.0)),
            mq_boxes: RefCell::new(HashMap::new()),
            mq: RefCell::new(HashMap::new()),
            mq_active: Cell::new(false),
            catalog,
            settings,
        };
        this.place_window(cx);
        this.apply_backdrop(window, cx);
        this
    }

    fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    // ------------------------------------------------------------------ inputs

    /// Returns the delay until the next poll (8 ms while active/near top edge, 32 ms while idle).
    fn poll(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Duration {
        let now = self.now();
        let ws = window.scale_factor();
        if (ws - self.scale).abs() > 0.001 {
            let m = self.mon_phys;
            self.set_monitor(m, ws, cx);
        }

        if self.focus_timer.phase() == TimerPhase::Running {
            POPUP_HOLD_UNTIL_MS.fetch_max(hold_clock_ms() + POPUP_HOLD_MS, Ordering::Relaxed);
        }
        let mut changed = self.drain(now, window, cx);
        if self.place_window(cx) {
            self.region = [i32::MIN; 7];
            changed = true;
        }

        let timer_done = self.timer.tick(now);
        let focus_done = self.focus_timer.tick(now);
        if timer_done || focus_done {
            win::sysinfo::chime();
            // The banner below lasts 6 s and stays away in full screen; a notification also peeks there and is kept
            // in its tab (#20).
            if timer_done {
                self.post_timer_done(false);
            }
            if focus_done {
                self.post_timer_done(true);
            }
            if !self.island.hidden_by_fullscreen() {
                self.timer_done_until = now + 6.0;
                self.focus_done = focus_done;
            }
            changed = true;
        }
        if self.stopwatch.running()
            && self.island.mode() == Mode::Open
            && self.island.tab() == Tab::Timer
            && self.settings.timer_view == TimerView::Stopwatch
            && now - self.last_sw_tick >= 0.04
        {
            self.last_sw_tick = now;
            changed = true;
        }
        if self.countdown().is_some() && now - self.last_timer_tick >= 0.25 {
            self.last_timer_tick = now;
            changed = true;
        }

        let dark = dark_now(window, self.theme);
        if dark != self.dark {
            self.dark = dark;
            self.pal = palette(dark, self.settings.rusty_theme, self.rusty_look.as_ref());
            self.glass.set_dark(dark);
            changed = true;
        }

        // Follow live RustyFiles theme/accent/font edits in look.json while rusty_theme is active.
        if self.settings.rusty_theme && now - self.last_look_check > 2.0 {
            self.last_look_check = now;
            if let Some(path) = look_json_path() {
                let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
                if mtime != self.rusty_look_mtime {
                    self.rusty_look_mtime = mtime;
                    let next = std::fs::read_to_string(&path)
                        .ok()
                        .and_then(|s| RustyLook::from_json(&s));
                    if next != self.rusty_look {
                        let prev_mat = self.rusty_look.as_ref().and_then(|l| l.material);
                        let next_mat = next.as_ref().and_then(|l| l.material);
                        self.rusty_look = next;
                        self.pal = palette(self.dark, true, self.rusty_look.as_ref());
                        if next_mat != prev_mat {
                            if let Some(m) = next_mat {
                                self.settings.backdrop = m;
                                save_settings(&self.settings);
                                self.tx.send(Event::Settings(self.settings.clone()));
                            }
                        }
                        self.apply_backdrop(window, cx);
                        if self.glass.is_on() {
                            self.glass.set_look(self.settings.backdrop, self.settings.style, self.active_glass_params());
                        }
                        changed = true;
                    }
                }
            }
        }

        // Exit if rustyfiles exited (--quit-with or close_with_rustyfiles).
        if now - self.last_owner_check > 2.0 {
            self.last_owner_check = now;
            if let Some(o) = &mut self.owner {
                if o.gone() {
                    cx.quit();
                    return Duration::from_millis(32);
                }
            }
        }

        // The store installed a newer version beside this one (and is deleting this one): move over to it.
        // Only the primary view does this — every view would race to hand over.
        if self.is_primary && now - self.last_update_check > 15.0 {
            self.last_update_check = now;
            if let Some(exe) = win::update::installed_elsewhere() {
                if self.settings.start_with_windows {
                    win::startup::set_to(&exe);
                }
                if win::update::hand_over(&exe) {
                    cx.quit();
                    return Duration::from_millis(32);
                }
            }
        }

        // Trim cold startup pages once after the window has settled.
        if self.is_primary && !self.startup_trimmed && now >= 8.0 {
            self.startup_trimmed = true;
            self.last_trim = now;
            cx.background_executor()
                .spawn(async {
                    win::window::trim_working_set();
                })
                .detach();
        }

        // Another topmost window (an OSD, a tooltip, another app's overlay) can land above the island and stay
        // there — nothing tells us it happened, so while the island is on screen re-assert topmost every 2 s.
        // Not while our own context menu is up, tucked into mini mode, or concealed.
        if self.island.visible()
            && !win::window::is_concealed()
            && !self.menu_open
            && (!self.island.tucked() || self.osd_active(now))
            && now - self.last_topmost > 2.0
        {
            self.last_topmost = now;
            if let Some(h) = self.hwnd {
                win::window::ensure_topmost(h);
            }
        }

        // The window was taken out of the window list while nothing is drawn (#35): bring it back before anything is due.
        if win::window::is_concealed() {
            let wanted = self.should_show(
                now,
                self.open.value(now) as f32,
                self.peek.value(now) as f32,
                self.mini.value(now) as f32,
                self.osd_anim.value(now) as f32,
            );
            if wanted {
                if let Some(h) = self.hwnd {
                    win::window::set_concealed(h, false);
                    win::window::force_topmost(h);
                    self.glass.shown();
                    self.glass.wake();
                    self.region = [i32::MIN; 7];
                    cx.notify();
                }
            }
        }

        // The stored shape is the only thing a click can land outside of (#23); re-assert it every 5 s
        // while on screen in case anything else has touched the window's GDI region in the meantime.
        if self.island.visible() && !win::window::is_concealed() && now - self.last_region > 5.0 {
            self.last_region = now;
            if let Some((h, key)) = self.region_target(now) {
                self.region = key;
                let hwnd_val = h.0 as isize;
                cx.spawn(async move |_, _| {
                    win::window::set_shape(HWND(hwnd_val as *mut _), key[0], key[1], key[2], key[3], key[4], key[5], key[6]);
                })
                .detach();
            }
        }

        let cursor = win::window::cursor();
        let scale = self.scale;
        let (mut px_, mut py_) = cursor
            .map(|(x, y)| (x as f32 / scale, y as f32 / scale))
            .unwrap_or((-1.0, -1.0));
        if self.settings.monitor == Monitor::FollowPointer
            && self.island.mode() == Mode::Closed
            && cursor.is_some_and(|c| {
                c.0 < self.mon_phys.left
                    || c.0 >= self.mon_phys.right
                    || c.1 < self.mon_phys.top
                    || c.1 >= self.mon_phys.bottom
            })
        {
            if self.follow_pointer(cursor.unwrap_or((0, 0)), cx) {
                changed = true;
                let s = self.scale;
                if let Some((x, y)) = cursor {
                    px_ = x as f32 / s;
                    py_ = y as f32 / s;
                }
            }
        }

        let l_hit = self.hit_layout(now);
        let shape_screen = Self::on_screen(
            &l_hit,
            geometry::shape(
                &l_hit,
                self.open.value(now) as f32,
                self.peek.value(now) as f32,
            ),
        );
        let hidden_now = self.island.hidden()
            && !self.island.revealed()
            && self.island.mode() != Mode::Peek
            && !self.mini_flash_reveal(now)
            && !(self.osd_reveal(now) && !self.island.hidden_by_fullscreen())
            && !self.timer_done_reveal(now);
        // The mini notch opens from the same thin strip as the hidden one; once the pointer is in, its whole body counts.
        let strip_only = hidden_now || (self.island.mode() == Mode::Closed && !self.island.pointer_inside());
        let inside = geometry::hit_hover(
            &l_hit,
            shape_screen,
            self.island.mode() == Mode::Open,
            strip_only,
            px_,
            py_,
        );

        // Dead-zone watch: with the pointer inside the open island, ask Windows what a click there
        // would hit. Anything but our hwnd is what eats the clicks — log it once per window.
        if inside && self.island.mode() == Mode::Open {
            let hit = self
                .hwnd
                .and_then(|h| win::window::cover_at((px_ * scale) as i32, (py_ * scale) as i32, h));
            let id = hit.as_ref().map(|(h, _, _)| h.0 as isize);
            if id != self.cover_hit {
                self.cover_hit = id;
                if let Some((_, name, topmost)) = hit {
                    win::log::log(&format!(
                        "cover over island: {name} topmost={topmost} at ({},{})",
                        (px_ * scale) as i32,
                        (py_ * scale) as i32
                    ));
                }
            }
        } else if self.cover_hit.is_some() {
            self.cover_hit = None;
        }

        let mode_before = self.island.mode();
        let vis_before = self.island.visible();
        let rev_before = self.island.revealed();
        let was_inside = self.island.pointer_inside();
        changed |= self.tick_shelf_press(now);
        if self.shelf_copied_until > 0.0 && now >= self.shelf_copied_until {
            self.shelf_copied_until = 0.0;
            changed = true;
        }
        let shelf_busy = self.shelf_press.is_some() || win::shelf::is_dragging();
        self.island.pointer(now, inside || self.menu_open || shelf_busy);
        self.island.tick(now);
        if self.was_open && self.island.mode() == Mode::Closed {
            self.pending_default_tab = true;
        }
        if mode_before == Mode::Closed && self.island.mode() == Mode::Open && self.pending_default_tab {
            self.pending_default_tab = false;
            if let Some(def) = self.settings.default_tab() {
                self.island.select_tab(def);
                changed = true;
            }
        } else if mode_before == Mode::Peek && self.island.mode() == Mode::Open {
            self.pending_default_tab = false;
        }
        if self.island.mode() == Mode::Closed && self.pending_default_tab && self.open.value(now) < 0.45 {
            self.pending_default_tab = false;
            if let Some(def) = self.settings.default_tab() {
                self.island.select_tab(def);
                let oh_to = (self.open_height_now() * self.layout.scale) as f64;
                self.oh = Anim::new(oh_to, Spring::OPEN);
            }
        }
        self.was_open = self.island.mode() == Mode::Open;
        if (inside && !was_inside) || mode_before != self.island.mode() {
            self.glass.wake();
        }
        if mode_before == Mode::Open && self.island.mode() == Mode::Closed && self.is_primary && now - self.last_trim > 30.0 {
            self.last_trim = now;
            cx.background_executor()
                .spawn(async {
                    win::window::trim_working_set();
                })
                .detach();
        }
        if !rev_before && self.island.revealed() && self.island.hidden_by_fullscreen() {
            if let Some(h) = self.hwnd {
                win::window::force_topmost(h);
            }
        }
        changed |= mode_before != self.island.mode() || vis_before != self.island.visible();
        if self.searching && self.island.mode() != Mode::Open {
            self.end_search();
        }

        // Refresh the closed mini equalizer at ~20 FPS (not every vsync) and only when actually visible.
        let eq_active = !self.settings.reduce_motion
            && self.settings.visualizer_style != VisualizerStyle::Off
            && !self.island.tucked()
            && (!self.island.hidden() || self.mini_flash_reveal(now))
            && self.island.mode() == Mode::Closed
            && !self.osd_active(now)
            && self.music_mini_active(now)
            && self.current_row().is_some_and(|r| r.playing);
        if eq_active && now - self.last_eq_tick >= 0.05 {
            self.last_eq_tick = now;
            changed = true;
        }

        // Refresh the playback elapsed/remaining clock 4x/sec only while open on Music tab and playing.
        if self.island.mode() == Mode::Open
            && self.island.tab() == Tab::Music
            && self.current_row().is_some_and(|r| r.playing)
            && now - self.last_clock_tick >= 0.25
        {
            self.last_clock_tick = now;
            changed = true;
        }

        // targets of the springs
        let t = self.island.target();
        let (open_to, peek_to) = (
            if t.open { 1.0 } else { 0.0 },
            if t.peek { 1.0 } else { 0.0 },
        );
        if self.open.target() != open_to {
            self.open.retarget(
                now,
                open_to,
                if t.open { Spring::OPEN } else { Spring::CLOSE },
            );
            changed = true;
        }
        if self.peek.target() != peek_to {
            self.peek.retarget(now, peek_to, Spring::SNAP);
            changed = true;
        }
        if self.sync_hidden_transition(now) {
            changed = true;
        }
        let mini_to = if self.mini_active(now) { 1.0 } else { 0.0 };
        if self.mini.target() != mini_to {
            self.mini.retarget(now, mini_to, Spring::SNAP);
            changed = true;
        }
        let tuck_to = if self.island.tucked() { 1.0 } else { 0.0 };
        if self.tuck.target() != tuck_to {
            self.tuck.retarget(
                now,
                tuck_to,
                if tuck_to > 0.5 { Spring::CLOSE } else { Spring::OPEN },
            );
            changed = true;
        }
        let osd_to = if self.osd_active(now) { 1.0 } else { 0.0 };
        if self.osd_anim.target() != osd_to {
            self.osd_anim.retarget(now, osd_to, Spring::SNAP);
            if osd_to > 0.5 && (self.island.hidden_by_fullscreen() || self.island.tucked()) {
                if let Some(h) = self.hwnd {
                    win::window::force_topmost(h);
                }
            }
            changed = true;
        }
        let play_to = if self.current_row().is_some_and(|r| r.playing) { 1.0 } else { 0.0 };
        if self.play_anim.target() != play_to {
            self.play_anim.retarget(now, play_to, Spring::new(22.0, 0.85));
            changed = true;
        }
        let mut change_done = false;
        if let Some(c) = &mut self.change {
            // a skip the player never answered: bring the same text back
            if c.gave_up(now) {
                c.arrive(now);
                changed = true;
            }
            if c.done(now) {
                change_done = true;
            }
        }
        if change_done {
            self.change = None;
            self.leaving_cover = None;
            self.leaving_blur = None;
            self.prune_imgs();
            changed = true;
        }
        let oh_to = (self.open_height_now() * self.layout.scale) as f64;
        if (self.oh.target() - oh_to).abs() > 0.5 {
            self.oh.retarget(now, oh_to, Spring::OPEN);
            changed = true;
        }

        if win::window::is_concealed()
            && self.should_show(
                now,
                self.open.value(now) as f32,
                self.peek.value(now) as f32,
                self.mini.value(now) as f32,
                self.osd_anim.value(now) as f32,
            )
        {
            if let Some(h) = self.hwnd {
                win::window::set_concealed(h, false);
                win::window::force_topmost(h);
                self.glass.shown();
                self.glass.wake();
                self.region = [i32::MIN; 7];
                changed = true;
            }
        }

        let scrolling = self.mq_active.replace(false);
        changed |= scrolling;
        if changed {
            cx.notify();
        }

        let near_top = py_ >= self.monitor.y - 2.0 && py_ <= self.monitor.y + 80.0;
        let busy = self.animating
            || scrolling
            || self.island.mode() != Mode::Closed
            || near_top
            || self.drag_seek.is_some()
            || self.drag_vol.is_some()
            || shelf_busy
            || self.osd_active(now)
            || self.open.value(now) > 0.005
            || self.peek.value(now) > 0.005;
        Duration::from_millis(if busy { 8 } else { 64 })
    }

    fn drain(&mut self, now: f64, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        // The broadcast bus first, then this view's private events (menu choice, own-monitor cover).
        while let Ok(ev) = self.rx.try_recv().or_else(|_| self.rx_ui.try_recv()) {
            changed = true;
            match ev {
                Event::Clip(text) => {
                    if !self.settings.tab_shown(Tab::Clipboard) {
                        continue;
                    }
                    if self
                        .history
                        .push(&text, unix_now(), self.settings.clipboard_max as usize)
                    {
                        self.prune_clip_images();
                        if self.is_primary {
                            self.save_history();
                        }
                    }
                }
                Event::ClipImage(ci) => {
                    if !self.settings.tab_shown(Tab::Clipboard) {
                        continue;
                    }
                    self.keep_img(&ci.thumb);
                    let res = if ci.is_gif {
                        self.history.push_gif(
                            ci.width,
                            ci.height,
                            ci.hash,
                            unix_now(),
                            self.settings.clipboard_max as usize,
                        )
                    } else {
                        self.history.push_image(
                            ci.width,
                            ci.height,
                            ci.hash,
                            unix_now(),
                            self.settings.clipboard_max as usize,
                        )
                    };
                    self.clip_images
                        .entry(ci.hash)
                        .or_insert((ci.png.clone(), ci.thumb));
                    if res.is_some() {
                        if self.settings.clipboard_persist && self.is_primary {
                            if let Some(dir) = clips_dir() {
                                let _ = std::fs::create_dir_all(dir);
                            }
                            if let Some(p) = clip_asset_path(ci.hash, ci.is_gif) {
                                let _ = std::fs::write(p, &ci.png);
                            }
                        }
                        self.prune_clip_images();
                        if self.is_primary {
                            self.save_history();
                        }
                    }
                    self.prune_imgs();
                }
                Event::ClipFiles(cf) => {
                    if !self.settings.tab_shown(Tab::Clipboard) {
                        continue;
                    }
                    let path_strs: Vec<String> = cf
                        .paths
                        .iter()
                        .map(|p| p.to_string_lossy().into_owned())
                        .collect();
                    let res = self.history.push_files(
                        &path_strs,
                        unix_now(),
                        self.settings.clipboard_max as usize,
                    );
                    let entry_id = res.or_else(|| {
                        self.history
                            .entries()
                            .first()
                            .filter(|e| e.files == path_strs)
                            .map(|e| e.id)
                    });
                    if let (Some(id), Some(raw)) = (entry_id, cf.thumb) {
                        self.keep_img(&raw);
                        self.clip_file_thumbs.insert(id, (raw, cf.thumb_is_preview));
                    }
                    if res.is_some() {
                        self.prune_clip_images();
                        if self.is_primary {
                            self.save_history();
                        }
                    }
                    self.prune_imgs();
                }
                Event::Toast { notif, icon, peek, silent } => {
                    let id = notif.id;
                    if self.feed.push(notif) {
                        if let Some(i) = icon {
                            self.keep_img(&i);
                            self.toast_icons.insert(id, i);
                        }
                        let live_ids: HashSet<u32> = self.feed.items().map(|x| x.id).collect();
                        self.toast_icons.retain(|k, _| live_ids.contains(k));
                        self.prune_imgs();
                        // A running focus session, the Notifications popup toggle, fullscreen hiding, or Windows
                        // Do Not Disturb / exclusive fullscreen holds the pop-up; the notification is still listed in its tab (#63).
                        // One view makes the sound, however many monitors show the island. The island's own
                        // notifications already chime.
                        let suppress_popup = !self.settings.notification_popups
                            || self.island.hidden_by_fullscreen()
                            || win::window::suppress_notification_popup();
                        if peek
                            && !silent
                            && self.is_primary
                            && self.settings.notification_sound
                            && !is_own(id)
                            && !popups_held()
                            && !suppress_popup
                        {
                            win::sound::notification();
                        }
                        if peek && (is_own(id) || (!popups_held() && !suppress_popup)) {
                            self.island.notification(now);
                            if self.island.hidden() && !self.island.hidden_by_fullscreen() {
                                if let Some(h) = self.hwnd {
                                    win::window::force_topmost(h);
                                }
                            }
                        }
                    }
                }
                Event::Volume {
                    level,
                    muted,
                    external,
                } => {
                    if external {
                        win::log::log(&format!("volume event: {level:.2} muted={muted}"));
                    }
                    let prev_level = self.volume;
                    let prev_muted = self.muted;
                    if self.drag_vol.is_none() {
                        self.volume = level;
                        self.muted = muted;
                    }
                    if external && self.osd_here() {
                        let mute_toggled = muted != prev_muted && (level - prev_level).abs() < 0.005;
                        if mute_toggled {
                            self.osd_kind = Some(OsdKind::Toggle {
                                icon: if muted { "icons/volume-x.svg" } else { "icons/volume-2.svg" },
                                label: self.tr("Audio"),
                                state: if muted { ToggleState::Muted } else { ToggleState::Unmuted },
                            });
                            self.osd_until = now + 2.2;
                        } else {
                            let was_osd = self.osd_active(now);
                            self.osd_kind = Some(OsdKind::Volume { muted });
                            self.osd_until = now + 2.2;
                            let target = if muted { 0.0 } else { level as f64 };
                            if was_osd {
                                self.osd_val.retarget(now, target, Spring::new(32.0, 1.0));
                            } else {
                                self.osd_val = Anim::new(target, Spring::new(32.0, 1.0));
                            }
                        }
                    }
                }
                Event::Brightness(level) => {
                    if self.osd_here() {
                        let was_osd = self.osd_active(now);
                        self.osd_kind = Some(OsdKind::Brightness);
                        self.osd_until = now + 2.2;
                        let target = level as f64;
                        if was_osd {
                            self.osd_val.retarget(now, target, Spring::new(32.0, 1.0));
                        } else {
                            self.osd_val = Anim::new(target, Spring::new(32.0, 1.0));
                        }
                    }
                }
                Event::LockKeys(keys) => {
                    // Only ever one real toggle per event (the watcher itself only sends on a change), but check in a
                    // fixed order in case more than one somehow flipped between polls (e.g. right at startup).
                    let changed = [
                        (self.lock_keys.caps != keys.caps).then_some((LockKeyKind::Caps, keys.caps)),
                        (self.lock_keys.num != keys.num).then_some((LockKeyKind::Num, keys.num)),
                        (self.lock_keys.scroll != keys.scroll).then_some((LockKeyKind::Scroll, keys.scroll)),
                    ]
                    .into_iter()
                    .flatten()
                    .next();
                    self.lock_keys = keys;
                    if let Some((key, on)) = changed {
                        if self.osd_here() {
                            self.osd_kind = Some(OsdKind::LockKey { key, on });
                            self.osd_until = now + 2.2;
                        }
                    }
                }
                Event::FnLock(state) => {
                    if self.osd_here() {
                        self.osd_kind = Some(OsdKind::Toggle {
                            icon: "icons/keyboard.svg",
                            label: self.tr("Fn Lock"),
                            state: match state {
                                Some(true) => ToggleState::On,
                                Some(false) => ToggleState::Off,
                                None => ToggleState::Toggled,
                            },
                        });
                        self.osd_until = now + 2.2;
                    }
                }
                Event::Mic { state, notice } => {
                    let had_apps = !self.mic.apps.is_empty();
                    for app in &state.apps {
                        if let Some(icon) = &app.icon {
                            self.keep_img(icon);
                        }
                    }
                    self.mic = state;
                    if self.mic.apps.is_empty() {
                        self.music_page_mic = false;
                        self.selected_mic_exe = None;
                    } else if !had_apps && self.current_row().is_none() {
                        self.music_page_mic = true;
                    }
                    self.prune_imgs();
                    if let Some(n) = notice {
                        if self.osd_here() {
                            self.osd_kind = Some(match n {
                                win::mic::MicNotice::MicMute(muted) => OsdKind::Toggle {
                                    icon: if muted { "icons/mic-off.svg" } else { "icons/mic.svg" },
                                    label: self.tr("Microphone"),
                                    state: if muted { ToggleState::Muted } else { ToggleState::Unmuted },
                                },
                                win::mic::MicNotice::AppMute { app, muted } => OsdKind::Toggle {
                                    icon: if muted { "icons/volume-x.svg" } else { "icons/volume-2.svg" },
                                    label: app,
                                    state: if muted { ToggleState::Muted } else { ToggleState::Unmuted },
                                },
                                win::mic::MicNotice::Deafen(on) => OsdKind::Toggle {
                                    icon: if on { "icons/headphone-off.svg" } else { "icons/headphones.svg" },
                                    label: self.tr("Deafen"),
                                    state: if on { ToggleState::On } else { ToggleState::Off },
                                },
                            });
                            self.osd_until = now + 2.2;
                        }
                    }
                }
                Event::SysInfo(info) => {
                    self.sysinfo = info;
                }
                Event::Calendar {
                    has_feeds,
                    occurrences,
                } => {
                    self.cal_has_feeds = has_feeds;
                    self.cal_events = occurrences;
                }
                Event::ToastAccess(ok) => self.toast_access = Some(ok),
                Event::Devices(found) => self.devices = found,
                Event::Menu(choice) => {
                    self.menu_open = false;
                    match choice {
                        Some(1) => {
                            self.pending_default_tab = false;
                            self.island.pointer(now, true);
                            self.island.click(now);
                            self.island.select_tab(Tab::Settings);
                            self.was_open = true;
                        }
                        Some(2) => self.island.toggle_pin(now),
                        Some(3) => cx.quit(),
                        Some(4) => {
                            self.island.toggle_tucked();
                            let to = if self.island.tucked() { 1.0 } else { 0.0 };
                            self.tuck.retarget(now, to, if to > 0.5 { Spring::CLOSE } else { Spring::OPEN });
                        }
                        _ => {}
                    }
                }
                Event::ToastIcon { id, icon } => {
                    if self.feed.items().any(|x| x.id == id) {
                        self.keep_img(&icon);
                        self.toast_icons.insert(id, icon);
                        self.prune_imgs();
                        changed = true;
                    }
                }
                Event::Cover(cover) => {
                    let was_fs = self.island.hidden_by_fullscreen();
                    self.island.fullscreen(cover == Cover::FullScreen);
                    self.island.maximized(cover == Cover::Maximized);
                    self.sync_hidden_transition(now);
                    if self.island.tucked() && !self.island.hidden_by_fullscreen() {
                        self.last_region = now;
                        win::window::wish_concealed(false);
                        if let Some(h) = self.hwnd {
                            let hwnd_val = h.0 as isize;
                            if let Some((_, key)) = self.region_target(now) {
                                self.region = key;
                                cx.spawn(async move |_, _| {
                                    let hwnd = HWND(hwnd_val as *mut _);
                                    win::window::apply_concealed(hwnd);
                                    win::window::set_shape(hwnd, key[0], key[1], key[2], key[3], key[4], key[5], key[6]);
                                    win::window::force_topmost(hwnd);
                                })
                                .detach();
                            } else {
                                cx.spawn(async move |_, _| {
                                    let hwnd = HWND(hwnd_val as *mut _);
                                    win::window::apply_concealed(hwnd);
                                    win::window::force_topmost(hwnd);
                                })
                                .detach();
                            }
                        }
                    }
                    if self.island.hidden_by_fullscreen() {
                        self.mini_flash = 0.0;
                        self.timer_done_until = 0.0;
                        self.mini = Anim::new(0.0, Spring::SNAP);
                        self.reveal = Anim::new(0.0, Spring::OPEN);
                        if !self.settings.fullscreen_osd || win::window::is_exclusive_d3d_fullscreen() {
                            self.osd_until = 0.0;
                            self.osd_anim = Anim::new(0.0, Spring::SNAP);
                        }
                    }
                    // also when the island is held over a full-screen program that just took the foreground back (#24)
                    if (was_fs || cover == Cover::FullScreen)
                        && !self.island.hidden_by_fullscreen()
                        && self.island.visible()
                    {
                        if let Some(h) = self.hwnd {
                            win::window::force_topmost(h);
                        }
                    }
                }
                Event::Media(mut rows) => {
                    let before = self.track_text();
                    let (before_app, before_cover, before_blur) = match self.current_row() {
                        Some(r) => (Some(r.app.clone()), r.cover.clone(), r.blur.clone()),
                        None => (None, None, None),
                    };
                    if let Some((ov_app, ov_play, until)) = self.play_override.clone() {
                        if let Some(r) = rows.iter_mut().find(|r| r.app == ov_app) {
                            if r.playing == ov_play {
                                self.play_override = None;
                            } else if now < until {
                                r.playing = ov_play;
                            } else {
                                self.play_override = None;
                            }
                        } else {
                            self.play_override = None;
                        }
                    }
                    for r in &rows {
                        for raw in [&r.cover, &r.blur, &r.icon].into_iter().flatten() {
                            self.keep_img(raw);
                        }
                    }
                    let rows = self.settle(rows);
                    self.rows = rows;
                    self.row_at = Instant::now();
                    // Flash mini player briefly & flip cover / fade-up text on song change.
                    let (sig, cur_has_cover, cur_cover_hash, same_app) = match self.current_row() {
                        Some(r) => (
                            Some((r.app.clone(), r.title.clone(), r.artist.clone())),
                            r.cover.is_some(),
                            r.cover_hash,
                            before_app.as_deref() == Some(r.app.as_str()),
                        ),
                        None => (None, false, 0, false),
                    };
                    if sig != self.last_sig {
                        if self.media_seen && sig.is_some() {
                            // Carry forward any still-held cover on rapid skips in the same player,
                            // never carrying one player's artwork onto another.
                            let hold_cover = if same_app {
                                before_cover.or_else(|| self.leaving_cover.clone())
                            } else {
                                before_cover
                            };
                            let hold_blur = if same_app {
                                before_blur.or_else(|| self.leaving_blur.clone())
                            } else {
                                before_blur
                            };
                            let wait_cover = same_app && !cur_has_cover;
                            match &mut self.change {
                                Some(c) if c.waiting() => {
                                    if self.leaving_cover.is_none() {
                                        self.leaving_cover = hold_cover;
                                        self.leaving_blur = hold_blur;
                                    }
                                    c.arrive_with_cover(now, !wait_cover);
                                }
                                _ => {
                                    if let Some(before) = before {
                                        self.leaving = before;
                                        self.leaving_cover = if wait_cover || cur_has_cover { hold_cover } else { None };
                                        self.leaving_blur = if wait_cover { hold_blur } else { None };
                                        self.change = Some(if wait_cover {
                                            TrackChange::changed_waiting_cover(now)
                                        } else {
                                            TrackChange::changed(now)
                                        });
                                    }
                                }
                            }
                            if self.settings.mini_on_change && !self.island.hidden_by_fullscreen() {
                                self.mini_flash = now + 6.0;
                            }
                        } else if sig.is_none() {
                            self.mini_flash = 0.0;
                            self.change = None;
                            self.leaving_cover = None;
                            self.leaving_blur = None;
                            self.play_override = None;
                        }
                        self.last_sig = sig;
                        self.last_cover_hash = cur_cover_hash;
                    } else if self.media_seen && sig.is_some() && cur_has_cover && cur_cover_hash != self.last_cover_hash {
                        // Delayed thumbnail arrived (after cover: None or replacing stale artwork from the prior track).
                        match &mut self.change {
                            Some(c) if c.waiting_cover(now) => c.cover_arrived(now),
                            Some(c) => {
                                self.leaving_cover = before_cover.or_else(|| self.leaving_cover.clone());
                                self.leaving_blur = before_blur.or_else(|| self.leaving_blur.clone());
                                c.restart_cover_flip(now);
                            }
                            None => {
                                self.leaving_cover = before_cover.or_else(|| self.leaving_cover.clone());
                                self.leaving_blur = before_blur.or_else(|| self.leaving_blur.clone());
                                self.change = Some(TrackChange::cover_only(now));
                            }
                        }
                        self.last_cover_hash = cur_cover_hash;
                    }
                    if let Some(ref sel) = self.selected_media {
                        if !self.rows.iter().any(|r| &r.app == sel && self.filter.allows(&r.app)) {
                            self.selected_media = None;
                        }
                    }
                    let play_to = if self.current_row().is_some_and(|r| r.playing) { 1.0 } else { 0.0 };
                    if self.play_anim.target() != play_to {
                        self.play_anim.retarget(now, play_to, Spring::new(26.0, 0.82));
                    }
                    self.prune_imgs();
                    self.media_seen = true;
                    let sessions = self.sessions();
                    let stop = self
                        .autopause
                        .update(&sessions, self.settings.music_pause_others);
                    if !stop.is_empty() && self.is_primary {
                        let _ = self.media_cmd.send(Cmd::Pause(stop));
                    }
                }
                Event::OpenSettings => {
                    if self.is_primary {
                        self.pending_default_tab = false;
                        self.island.select_tab(Tab::Settings);
                        self.island.reveal_and_open();
                        self.was_open = true;
                        if let Some(h) = self.hwnd {
                            win::window::force_topmost(h);
                        }
                    }
                }
                Event::Settings(s) => {
                    let before = self.settings.clone();
                    self.apply_settings(s, before, window, cx);
                }
                Event::HistoryPin { id, pinned } => {
                    self.history.set_pinned(id, pinned);
                }
                Event::HistoryRemove { id } => {
                    self.history.remove(id);
                    self.prune_clip_images();
                }
                Event::HistoryClearUnpinned => {
                    self.history.clear_unpinned();
                    self.prune_clip_images();
                }
                Event::ShelfAdd(paths) => {
                    self.apply_shelf_paths(paths);
                }
                Event::ShelfRemove(id) => {
                    self.shelf.remove(id);
                    self.prune_shelf_icons();
                }
                Event::ShelfClear => {
                    self.shelf.clear();
                    self.shelf_icons.clear();
                    self.prune_imgs();
                }
                Event::Quit => {
                    cx.quit();
                }
            }
        }
        let _ = window;
        changed
    }

    // ------------------------------------------------------------------ data

    fn settle(&mut self, mut rows: Vec<Row>) -> Vec<Row> {
        let was_playing: HashMap<String, bool> = self
            .rows
            .iter()
            .map(|r| (r.app.clone(), r.playing))
            .collect();
        for r in rows.iter_mut() {
            let held = self
                .seek_hold
                .get(&r.app)
                .is_some_and(|t| t.elapsed() < Duration::from_millis(2500));
            if let Some((title, pos, at)) = self.shown.get(&r.app) {
                if *title == r.title {
                    let est = if was_playing.get(&r.app).copied().unwrap_or(false) {
                        *pos + at.elapsed().as_secs_f64()
                    } else {
                        *pos
                    };
                    let est = if r.duration > 0.0 {
                        est.min(r.duration)
                    } else {
                        est
                    };
                    if held {
                        r.position = est;
                    } else if r.playing && (r.position - est).abs() < 3.0 {
                        r.position = est + (r.position - est) * 0.2;
                    }
                }
            }
            self.shown
                .insert(r.app.clone(), (r.title.clone(), r.position, Instant::now()));
        }
        self.shown
            .retain(|app, _| rows.iter().any(|r| &r.app == app));
        rows
    }

    fn transport(&mut self, cmd: Cmd, cx: &mut Context<Self>) {
        let now = self.now();
        match &cmd {
            Cmd::Toggle(app) => {
                let elapsed = self.row_at.elapsed().as_secs_f64();
                for r in &mut self.rows {
                    if r.playing {
                        r.position += elapsed;
                        if r.duration > 0.0 {
                            r.position = r.position.min(r.duration);
                        }
                    }
                }
                self.row_at = Instant::now();
                if let Some(r) = self.rows.iter_mut().find(|r| r.app == *app) {
                    let new_playing = !r.playing;
                    r.playing = new_playing;
                    self.shown.insert(r.app.clone(), (r.title.clone(), r.position, self.row_at));
                    self.play_override = Some((app.clone(), new_playing, now + 0.65));
                    self.play_anim.retarget(now, if new_playing { 1.0 } else { 0.0 }, Spring::new(26.0, 0.82));
                    cx.notify();
                }
            }
            // Previous often just restarts the song, so only Next starts the text leaving before the player answers.
            Cmd::Next(_) => {
                if !self.change.is_some_and(|c| c.waiting()) {
                    if let Some(before) = self.track_text() {
                        self.leaving = before;
                        self.leaving_cover = self.current_row().and_then(|r| r.cover.clone()).or_else(|| self.leaving_cover.clone());
                        self.leaving_blur = self.current_row().and_then(|r| r.blur.clone()).or_else(|| self.leaving_blur.clone());
                        self.change = Some(TrackChange::skipping(now));
                        cx.notify();
                    }
                }
            }
            _ => {}
        }
        let _ = self.media_cmd.send(cmd);
    }

    /// The title and artist of the current track, as the player tab words them.
    fn track_text(&self) -> Option<(SharedString, String)> {
        self.current_row().map(|r| {
            let title = if r.title.is_empty() { &r.app } else { &r.title };
            (title.clone().into(), r.artist.clone())
        })
    }

    fn keep_img(&mut self, raw: &Arc<win::image::Raw>) {
        let key = Arc::as_ptr(raw) as usize;
        if self.imgs.contains_key(&key) {
            return;
        }
        if let Some(buf) = image::RgbaImage::from_raw(raw.w, raw.h, raw.bgra.clone()) {
            let ri = RenderImage::new(vec![image::Frame::new(buf)]);
            self.imgs.insert(key, (raw.clone(), Arc::new(ri)));
        }
    }

    fn prune_imgs(&mut self) {
        let live: HashSet<usize> = self
            .rows
            .iter()
            .flat_map(|r| [&r.cover, &r.blur, &r.icon])
            .chain([&self.leaving_cover, &self.leaving_blur])
            .flatten()
            .map(|a| Arc::as_ptr(a) as usize)
            .chain(self.toast_icons.values().map(|a| Arc::as_ptr(a) as usize))
            .chain(self.shelf_icons.values().map(|a| Arc::as_ptr(a) as usize))
            .chain(self.mic.apps.iter().filter_map(|a| a.icon.as_ref()).map(|a| Arc::as_ptr(a) as usize))
            .chain(
                self.clip_images
                    .values()
                    .map(|(_, a)| Arc::as_ptr(a) as usize),
            )
            .chain(
                self.clip_file_thumbs
                    .values()
                    .map(|(a, _)| Arc::as_ptr(a) as usize),
            )
            .collect();
        self.imgs.retain(|k, _| live.contains(k));
    }

    fn prune_clip_images(&mut self) {
        let live_ids: HashSet<u64> = self.history.entries().iter().map(|e| e.id).collect();
        self.clip_file_thumbs.retain(|id, _| live_ids.contains(id));
        let live_hashes: HashSet<u64> = self
            .history
            .entries()
            .iter()
            .filter_map(|e| e.image.map(|m| m.hash))
            .collect();
        let removed: Vec<u64> = self
            .clip_images
            .keys()
            .copied()
            .filter(|h| !live_hashes.contains(h))
            .collect();
        for h in removed {
            self.clip_images.remove(&h);
            if self.settings.clipboard_persist {
                for gif in [false, true] {
                    if let Some(p) = clip_asset_path(h, gif) {
                        let _ = std::fs::remove_file(p);
                    }
                }
            }
        }
        self.prune_imgs();
    }

    fn pic(&self, raw: &Option<Arc<win::image::Raw>>) -> Option<Arc<RenderImage>> {
        raw.as_ref()
            .and_then(|r| self.imgs.get(&(Arc::as_ptr(r) as usize)))
            .map(|(_, i)| i.clone())
    }

    fn sessions(&self) -> Vec<media::Session> {
        self.rows
            .iter()
            .map(|r| media::Session {
                app: r.app.clone(),
                title: r.title.clone(),
                artist: r.artist.clone(),
                playing: r.playing,
                since: r.since,
            })
            .collect()
    }

    fn current_row(&self) -> Option<&Row> {
        let sessions = self.sessions();
        let app = media::pick_with_preferred(&sessions, &self.filter, self.selected_media.as_deref())?
            .app
            .clone();
        self.rows.iter().find(|r| r.app == app)
    }

    fn cycle_media(&mut self, cx: &mut Context<Self>) {
        let sessions = self.sessions();
        let current = self.current_row().map(|r| r.app.as_str());
        let has_mic = !self.mic.apps.is_empty();
        let allowed = media::allowed_sessions(&sessions, &self.filter);
        if self.music_page_mic {
            if let Some(first) = allowed.first() {
                self.music_page_mic = false;
                self.selected_media = Some(first.app.clone());
                self.drag_seek = None;
                self.play_override = None;
                self.change = None;
                self.leaving_cover = None;
                self.leaving_blur = None;
                let (sig, hash) = match self.current_row() {
                    Some(r) => (Some((r.app.clone(), r.title.clone(), r.artist.clone())), r.cover_hash),
                    None => (None, 0),
                };
                self.last_sig = sig;
                self.last_cover_hash = hash;
                self.wash_img.borrow_mut().take();
                self.prune_imgs();
                cx.notify();
            }
            return;
        }
        let is_last_media = allowed.len() <= 1
            || current.is_some_and(|cur| allowed.last().is_some_and(|last| last.app == cur));
        if has_mic && is_last_media {
            self.music_page_mic = true;
            self.drag_seek = None;
            self.wash_img.borrow_mut().take();
            cx.notify();
            return;
        }
        if let Some(next) = media::cycle_next(&sessions, &self.filter, current) {
            self.selected_media = Some(next);
            self.drag_seek = None;
            self.play_override = None;
            self.change = None;
            self.leaving_cover = None;
            self.leaving_blur = None;
            let (sig, hash) = match self.current_row() {
                Some(r) => (Some((r.app.clone(), r.title.clone(), r.artist.clone())), r.cover_hash),
                None => (None, 0),
            };
            self.last_sig = sig;
            self.last_cover_hash = hash;
            self.wash_img.borrow_mut().take();
            self.prune_imgs();
            cx.notify();
        }
    }

    fn upcoming_event(&self) -> Option<calendar::UpcomingEvent> {
        calendar::upcoming_reminder(
            &self.cal_events,
            self.sysinfo.cal_date,
            self.sysinfo.cal_time,
            15,
        )
    }

    /// The OSD (volume/brightness/lock/mic) shows only on the pointer's monitor, and never
    /// over an exclusive D3D fullscreen game (or when `fullscreen_osd = false` in `settings.toml`).
    fn osd_here(&self) -> bool {
        if self.island.hidden_by_fullscreen()
            && (!self.settings.fullscreen_osd || win::window::is_exclusive_d3d_fullscreen())
        {
            return false;
        }
        win::window::cursor()
            .map(|(x, y)| self.monitor.contains(x as f32 / self.scale, y as f32 / self.scale))
            .unwrap_or(true)
    }

    fn osd_active(&self, now: f64) -> bool {
        now < self.osd_until
            && self.osd_kind.is_some()
            && self.island.mode() == Mode::Closed
            && !(self.island.hidden_by_fullscreen() && !self.settings.fullscreen_osd)
    }

    fn osd_reveal(&self, now: f64) -> bool {
        self.osd_active(now) && self.island.hidden()
    }

    fn music_mini_active(&self, now: f64) -> bool {
        let Some(r) = self.current_row() else {
            return false;
        };
        if self.island.hidden() {
            return self.mini_flash_reveal(now);
        }
        let flash = self.settings.mini_on_change && now < self.mini_flash;
        match self.settings.idle_mode {
            IdleMode::Off => r.playing || flash,
            IdleMode::Music | IdleMode::Always => flash,
        }
    }

    fn mini_flash_reveal(&self, now: f64) -> bool {
        self.settings.mini_on_change
            && now < self.mini_flash
            && self.current_row().is_some()
            && self.island.hidden_soft()
    }

    fn timer_done_reveal(&self, now: f64) -> bool {
        now < self.timer_done_until
            && self.settings.idle_mode != IdleMode::Always
            && self.island.hidden_soft()
    }

    fn timer_mini_active(&self) -> bool {
        self.settings.idle_mode != IdleMode::Always && self.countdown().is_some()
    }

    fn calendar_mini_active(&self) -> bool {
        self.settings.idle_mode != IdleMode::Always && self.upcoming_event().is_some()
    }

    fn mini_active(&self, now: f64) -> bool {
        if self.island.hidden() {
            return self.mini_flash_reveal(now) || self.timer_done_reveal(now);
        }
        self.music_mini_active(now)
            || (self.settings.idle_mode != IdleMode::Always && now < self.timer_done_until)
            || self.timer_mini_active()
            || self.calendar_mini_active()
    }

    /// The running countdown the closed notch shows: the focus session first, else the timer.
    fn countdown(&self) -> Option<&Timer> {
        [&self.focus_timer, &self.timer].into_iter().find(|t| t.phase() == TimerPhase::Running)
    }

    fn apply_shelf_paths(&mut self, paths: Vec<PathBuf>) {
        for path in paths {
            let Some((is_dir, size)) = win::shelf::inspect(&path) else {
                continue;
            };
            if self.shelf.add(path.clone(), is_dir, size).is_some()
                && !self.shelf_icons.contains_key(&path)
            {
                if let Some(raw) = win::shelf::file_icon(&path) {
                    self.keep_img(&raw);
                    self.shelf_icons.insert(path, raw);
                }
            }
        }
        self.prune_shelf_icons();
    }

    fn prune_shelf_icons(&mut self) {
        let live_paths: HashSet<PathBuf> = self.shelf.items().iter().map(|it| it.path.clone()).collect();
        self.shelf_icons.retain(|p, _| live_paths.contains(p));
        self.prune_imgs();
    }

    fn add_shelf_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        self.island.set_tucked(false);
        if self.tuck.target() != 0.0 {
            self.tuck.retarget(self.now(), 0.0, Spring::OPEN);
        }
        self.pending_default_tab = false;
        self.island.pointer(self.now(), true);
        self.island.select_tab(Tab::Shelf);
        self.island.reveal_and_open();
        self.was_open = true;
        self.tx.send(Event::ShelfAdd(paths));
        cx.notify();
    }

    fn begin_shelf_press(&mut self, paths: Vec<PathBuf>, paste_on_click: bool) {
        if win::shelf::is_dragging() {
            return;
        }
        let valid: Vec<PathBuf> = paths.into_iter().filter(|p| p.exists()).collect();
        if valid.is_empty() {
            return;
        }
        if let Some(start) = win::window::cursor() {
            self.shelf_press = Some(win::shelf::PressState { paths: valid, start, paste_on_click });
        }
    }

    fn tick_shelf_press(&mut self, now: f64) -> bool {
        let Some(press) = &self.shelf_press else {
            return false;
        };
        if win::shelf::is_dragging() {
            self.shelf_press = None;
            return false;
        }
        if win::shelf::lmb_down() {
            if let Some((cx_pos, cy_pos)) = win::window::cursor() {
                if (cx_pos - press.start.0).abs() >= 6 || (cy_pos - press.start.1).abs() >= 6 {
                    let press = self.shelf_press.take().unwrap();
                    if let Some(hwnd) = self.hwnd {
                        win::shelf::request_drag(hwnd, press.paths);
                    }
                }
            }
            return false;
        }
        // Released before crossing the 6 px drag threshold -> click-to-paste.
        let press = self.shelf_press.take().unwrap();
        if press.paste_on_click {
            let hwnd_val = self.hwnd.map(|h| h.0 as isize);
            let paths = press.paths;
            let _ = std::thread::Builder::new().name("ri-shelf-paste".into()).spawn(move || {
                let hwnd = hwnd_val.map(|v| HWND(v as *mut _));
                if win::shelf::copy_files_to_clipboard(hwnd, &paths) {
                    win::clipboard::paste_into_foreground();
                }
            });
            self.shelf_copied_until = now + 1.2;
            return true;
        }
        false
    }

    fn rows_in_tab(&self) -> usize {
        match self.island.tab() {
            Tab::Notifications => self.feed.len(),
            Tab::Devices => self.devices.len() + usize::from(self.pc_battery().is_some()),
            Tab::Clipboard => self.clip_entries().len(),
            Tab::Shelf => self.shelf.len(),
            _ => 1,
        }
    }

    /// This PC's own battery, when it has one: listed with the devices.
    fn pc_battery(&self) -> Option<(u8, bool)> {
        let b = self.sysinfo.battery;
        b.percent.filter(|_| b.present).map(|p| (p, b.charging))
    }

    fn open_height_now(&self) -> f32 {
        if self.island.tab() != Tab::Calendar {
            return geometry::open_height(self.island.tab(), self.rows_in_tab());
        }
        let selected = self.cal_selected.unwrap_or(self.sysinfo.cal_date);
        let weeks = self.cal_month.then(|| calendar::month_grid(selected, self.sysinfo.first_dow).len());
        let events: Vec<bool> =
            self.cal_events.iter().filter(|e| e.day == selected).map(|e| !e.location.is_empty()).collect();
        geometry::calendar_height(weeks, self.cal_has_feeds.then_some(events.as_slice()))
    }

    fn clip_entries(&self) -> Vec<island_core::clipboard::Entry> {
        self.history
            .view(&self.search)
            .into_iter()
            .filter(|e| self.clip_view == ClipView::All || e.pinned)
            .cloned()
            .collect()
    }

    /// A local history edit (pin/remove): save it and broadcast the same edit so every monitor's island agrees.
    fn sync_history(&mut self, edit: Event) {
        self.save_history();
        self.tx.send(edit);
    }

    fn save_history(&self) {
        if self.settings.clipboard_persist && self.settings.tab_shown(Tab::Clipboard) {
            if let Some(p) = history_path() {
                let _ = std::fs::write(p, self.history.to_json());
            }
        }
    }

    fn clear_all_clipboard(&mut self) {
        self.history.clear_all();
        self.clip_images.clear();
        self.clip_file_thumbs.clear();
        self.prune_imgs();
        if self.searching {
            self.end_search();
        }
        if self.is_primary {
            if let Some(p) = history_path() {
                let _ = std::fs::remove_file(p);
            }
            if let Some(dir) = clips_dir() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    // ------------------------------------------------------------------ geometry

    fn active_glass_params(&self) -> Option<rf_glass::LookParams> {
        if !self.settings.rusty_theme {
            return None;
        }
        let g = self.rusty_look.as_ref().and_then(|l| l.glass)?;
        Some(rf_glass::LookParams {
            frost: g.frost,
            tint: g.tint,
            refraction: g.refraction,
            saturation: g.saturation,
        })
    }

    fn active_font(&self) -> SharedString {
        if self.settings.rusty_theme {
            if let Some(f) = self.rusty_look.as_ref().and_then(|l| l.font.as_deref()) {
                return SharedString::from(f.to_string());
            }
            self.rusty_font.clone()
        } else {
            self.ui_font.clone()
        }
    }

    fn accent(&self) -> u32 {
        if self.settings.rusty_theme {
            if let Some(l) = self.rusty_look.as_ref() {
                return l.accent;
            }
            if self.dark { RUSTY_EMBER } else { RUSTY_EMBER_DARK }
        } else {
            ACCENT
        }
    }

    fn badge_fg(&self) -> u32 {
        if self.settings.rusty_theme {
            if let Some(l) = self.rusty_look.as_ref() {
                return l.accent_text;
            }
            0x050505
        } else {
            BADGE_FG
        }
    }

    /// Smoothly springs the island out of the top wake strip when returning from hidden without flashing the idle pill (#65).
    fn sync_hidden_transition(&mut self, now: f64) -> bool {
        let hidden_now = self.island.hidden();
        if hidden_now == self.was_hidden {
            return false;
        }
        self.was_hidden = hidden_now;
        if hidden_now {
            self.reveal = Anim::new(0.0, Spring::OPEN);
        } else {
            let start_rev = if self.settings.reduce_motion {
                1.0
            } else if self.mini_active(now) {
                let cur = self.mini.value(now).clamp(0.0, 1.0);
                self.mini = Anim::new(1.0, Spring::SNAP);
                cur
            } else {
                0.0
            };
            self.reveal = Anim::new(start_rev, Spring::OPEN);
            if start_rev < 1.0 {
                self.reveal.retarget(now, 1.0, Spring::OPEN);
            }
        }
        true
    }

    /// True when the user turned Idle widgets Off (`Empty`), so no empty closed island should show at rest.
    fn idle_empty(&self) -> bool {
        self.settings.idle_widgets.is_empty() && self.settings.idle_notch == IdleNotch::Empty
    }

    /// True when the island has something to display on screen right now (or a retract animation is still running).
    fn should_show(&self, now: f64, p: f32, peek_v: f32, mini_v: f32, osd_v: f32) -> bool {
        let flash_shown = self.mini_flash_reveal(now)
            || self.osd_reveal(now)
            || self.timer_done_reveal(now)
            || (self.island.hidden_soft() && mini_v > 0.005)
            || (self.island.hidden() && osd_v > 0.005);
        let tucked_over_max = self.island.tucked() && !self.island.hidden_by_fullscreen();
        let base_visible = if self.idle_empty() {
            self.island.mode() != Mode::Closed
                || self.island.pinned()
                || (self.island.visible()
                    && (self.mini_active(now)
                        || self.osd_active(now)
                        || mini_v > 0.005
                        || osd_v > 0.005
                        || (!self.settings.open_on_hover && self.island.pointer_inside())))
        } else {
            self.island.visible()
        };
        base_visible || tucked_over_max || p > 0.005 || peek_v > 0.005 || flash_shown
    }

    fn live(&self, now: f64, strip: bool) -> Layout {
        let mut l = self.layout;
        if self.settings.idle_info_active() {
            let k = l.scale;
            let iw = (geometry::INFO_IDLE_SIZE.0 * k).round();
            let ih = (geometry::INFO_IDLE_SIZE.1 * k).round();
            l.closed = RectF::new(((l.window.w - iw) / 2.0).round(), l.closed.y, iw, ih);
        }
        if strip && (self.island.hidden() || self.idle_empty()) {
            // While hidden (or with Idle widgets Off), closed collapses to the thin top wake strip so open/mini/osd/peek animate smoothly out of y = 0.
            let w = geometry::wake_zone(&l);
            l.closed = RectF::new(w.x - l.window.x, w.y - l.window.y, w.w, w.h);
            if self.island.hidden() && !self.island.hidden_soft() {
                l.mini = l.closed;
            }
        }
        let target_mini = if !self.music_mini_active(now)
            && !(self.settings.idle_mode != IdleMode::Always && now < self.timer_done_until)
            && self.timer_mini_active()
        {
            let k = l.scale;
            let mw = (geometry::TIMER_MINI_SIZE.0 * k).round();
            let mh = (geometry::TIMER_MINI_SIZE.1 * k).round();
            RectF::new(((l.window.w - mw) / 2.0).round(), l.mini.y, mw, mh)
        } else {
            l.mini
        };
        let base_closed_radii = l.closed_radii;
        l.closed = RectF::lerp(l.closed, target_mini, self.mini.value(now) as f32);
        if strip && !self.island.hidden() {
            let rev_raw = self.reveal.value(now) as f32;
            if (1.0 - rev_raw).abs() > 0.001 {
                let w = geometry::wake_zone(&l);
                let wake = RectF::new(w.x - l.window.x, w.y - l.window.y, w.w, w.h);
                let rev_shape = rev_raw.clamp(0.0, 1.08);
                let rev_v = rev_raw.clamp(0.0, 1.0);
                l.closed = RectF::lerp(wake, l.closed, rev_shape);
                let (ct, cb) = l.closed_radii;
                l.closed_radii = (ct * rev_v, w.h * 0.5 + (cb - w.h * 0.5) * rev_v);
            }
        }
        let tuck_raw = self.tuck.value(now) as f32;
        let tuck_v = tuck_raw.clamp(0.0, 1.0);
        if tuck_raw.abs() > 0.001 {
            // Smoothly morph the closed/mini island to/from a ministrip matching the wake area width (#45).
            let w = geometry::wake_zone(&l);
            let tucked = RectF::new(w.x - l.window.x, w.y - l.window.y, w.w, w.h);
            let tuck_shape = tuck_raw.clamp(-0.12, 1.0);
            l.closed = RectF::lerp(l.closed, tucked, tuck_shape);
            l.mini = RectF::lerp(l.mini, tucked, tuck_v);
            let (ct, cb) = l.closed_radii;
            l.closed_radii = (ct * (1.0 - tuck_v), cb + (w.h * 0.5 - cb) * tuck_v);
        }
        // Apply OSD after reveal/tuck so volume/brightness/lock-key popups expand normally out of strip mode.
        let osd_v = self.osd_anim.value(now).clamp(0.0, 1.0) as f32;
        if osd_v > 0.001 {
            l.closed = RectF::lerp(l.closed, l.osd, osd_v);
            let (ct, cb) = l.closed_radii;
            l.closed_radii = (
                ct + (base_closed_radii.0 - ct) * osd_v,
                cb + (base_closed_radii.1 - cb) * osd_v,
            );
        }
        let h = (self.oh.value(now) as f32).clamp(32.0, l.open.h.max(32.0));
        l.open = RectF::new(l.open.x, l.open.y, l.open.w, h);
        l
    }

    fn live_layout(&self, now: f64) -> Layout {
        self.live(now, true)
    }

    fn hit_layout(&self, now: f64) -> Layout {
        self.live(now, false)
    }

    /// The shape the island wants right now — same math render() uses — as `(hwnd, key, coords)`.
    fn region_target(&self, now: f64) -> Option<(HWND, [i32; 7])> {
        let h = self.hwnd?;
        let l = self.live_layout(now);
        let scale = self.scale;
        let p = self.open.value(now) as f32;
        let peek_v = self.peek.value(now) as f32;
        let r = geometry::shape(&l, p, peek_v);
        let (top, bottom) = geometry::radii(&l, p, r);
        let ear = geometry::notch_ear(self.settings.style, l.scale, r);
        let rt = if top > 0.5 { (top * scale).round() as i32 } else { 0 };
        let rb = if bottom > 0.5 { (bottom * scale).round() as i32 } else { 0 };
        let ear_px = if ear > 0.5 && rt == 0 { (ear * scale).round() as i32 } else { 0 };
        let max_w = (l.window.w * scale).round() as i32;
        let max_h = (l.window.h * scale).round() as i32;
        let max_w = max_w.max(0);
        let max_h = max_h.max(0);
        let x0 = ((r.x * scale).round() as i32).clamp(0, max_w);
        let y0 = ((r.y * scale).round() as i32).clamp(0, max_h);
        let x1 = ((r.right() * scale).round() as i32).clamp(x0, max_w);
        let y1 = ((r.bottom() * scale).round() as i32).clamp(y0, max_h);
        Some((h, [x0, y0, x1, y1, rt, rb, ear_px]))
    }

    fn on_screen(l: &Layout, r: RectF) -> RectF {
        RectF::new(l.window.x + r.x, l.window.y + r.y, r.w, r.h)
    }

    fn follow_pointer(&mut self, cursor: (i32, i32), cx: &mut Context<Self>) -> bool {
        let Some((rect, scale)) = win::window::monitor_at(cursor.0, cursor.1) else {
            return false;
        };
        let rect = Rect::new(rect.0, rect.1, rect.2, rect.3);
        if rect == self.mon_phys || cursor.1 > rect.top + 4 {
            return false;
        }
        self.set_monitor(rect, scale, cx);
        true
    }

    fn set_monitor(&mut self, rect: Rect, scale: f32, cx: &mut Context<Self>) {
        self.mon_phys = rect;
        *self.cover_mon.lock().unwrap_or_else(|e| e.into_inner()) = rect;
        self.scale = scale;
        self.monitor = RectF::new(
            rect.left as f32 / scale,
            rect.top as f32 / scale,
            (rect.right - rect.left) as f32 / scale,
            (rect.bottom - rect.top) as f32 / scale,
        );
        self.layout = geometry::layout(
            self.settings.style,
            self.settings.size_percent,
            self.settings.pill_gap,
            self.monitor,
        );
        self.region = [i32::MIN; 7];
        self.pending_place = None;
        self.place_window(cx);
        if let Some(h) = self.hwnd {
            win::window::force_topmost(h);
        }
    }

    fn place_window(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(h) = self.hwnd else { return false };
        let (w, scale) = (self.layout.window, self.scale);
        let (pw, ph) = ((w.w * scale).round() as i32, (w.h * scale).round() as i32);
        let m = self.mon_phys;
        let x = m.left + ((m.right - m.left) - pw) / 2;
        let target = (x, m.top, pw, ph);
        if win::window::placement(h) == Some(target) || self.pending_place == Some(target) {
            return false;
        }
        self.pending_place = Some(target);
        let hwnd_val = h.0 as isize;
        // Run SetWindowPos in a GPUI task so rf-gpui's TaskGuard queues WM_GPUI_REPLAY_BOUNDS instead of hitting a re-entrant borrow.
        cx.spawn(async move |this, cx| {
            win::window::place(
                HWND(hwnd_val as *mut _),
                target.0,
                target.1,
                target.2,
                target.3,
            );
            let _ = this.update(cx, |this, cx| {
                if this.pending_place == Some(target) {
                    this.pending_place = None;
                }
                this.region = [i32::MIN; 7];
                cx.notify();
            });
        })
        .detach();
        true
    }

    /// Applies a settings snapshot to this view only (layout, tabs, anims). Used for the local edit
    /// `before` is the settings this view had until now — `edit` passes its pre-edit clone, an
    /// `Event::Settings` from another monitor passes the current ones — so the diff branches below
    /// fire for the view that made the change too, not only for the other monitors.
    fn apply_settings(&mut self, s: Settings, before: Settings, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = s.sanitized();
        self.island.set_timing(timing(&self.settings));
        let mut tabs = self.settings.tabs();
        tabs.push(Tab::Settings);
        self.island.set_available(&tabs);
        self.filter = self.settings.music_app_filter();
        if self.settings.music_blur != before.music_blur {
            self.blur_anim.retarget(
                self.now(),
                if self.settings.music_blur { 1.0 } else { 0.0 },
                Spring::new(14.0, 1.0),
            );
        }
        if self.settings.rusty_theme != before.rusty_theme {
            if self.settings.rusty_theme {
                register_rusty_font(cx);
                let (look, mtime) = read_rusty_look();
                self.rusty_look = look;
                self.rusty_look_mtime = mtime;
            }
            self.pal = palette(self.dark, self.settings.rusty_theme, self.rusty_look.as_ref());
            self.apply_backdrop(window, cx);
            if self.glass.is_on() {
                self.glass.set_look(self.settings.backdrop, self.settings.style, self.active_glass_params());
            }
        }
        if self.settings.backdrop != before.backdrop {
            self.apply_backdrop(window, cx);
        } else if self.settings.style != before.style && self.glass.is_on() {
            self.glass.set_look(self.settings.backdrop, self.settings.style, self.active_glass_params());
        }
        if self.settings.close_with_rustyfiles != before.close_with_rustyfiles {
            self.owner = Self::owner_for(self.owner_pid, &self.settings);
        }
        if !self.settings.mini_on_change && before.mini_on_change {
            self.mini_flash = 0.0;
        }
        if self.settings.idle_info_active() != before.idle_info_active() {
            win::sysinfo::set_metrics_enabled(self.settings.idle_info_active());
        }
        let clip_on = self.settings.tab_shown(Tab::Clipboard);
        if clip_on != before.tab_shown(Tab::Clipboard) {
            win::CLIPBOARD_ON.store(clip_on, std::sync::atomic::Ordering::Relaxed);
            if !clip_on {
                self.clear_all_clipboard();
            }
        }
        if (self.settings.style, self.settings.size_percent, self.settings.pill_gap)
            != (before.style, before.size_percent, before.pill_gap)
        {
            self.layout = geometry::layout(
                self.settings.style,
                self.settings.size_percent,
                self.settings.pill_gap,
                self.monitor,
            );
            self.region = [i32::MIN; 7];
            self.pending_place = None;
            self.place_window(cx);
            let oh_to = (self.open_height_now() * self.layout.scale) as f64;
            self.oh.retarget(self.now(), oh_to, Spring::OPEN);
        }
        cx.notify();
    }

    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>, f: impl FnOnce(&mut Settings)) {
        let before = self.settings.clone();
        f(&mut self.settings);
        if self.settings.rusty_theme && !before.rusty_theme {
            let (look, mtime) = read_rusty_look();
            self.rusty_look = look;
            self.rusty_look_mtime = mtime;
            if let Some(m) = self.rusty_look.as_ref().and_then(|l| l.material) {
                self.settings.backdrop = m;
            }
        }
        self.settings = self.settings.clone().sanitized();
        save_settings(&self.settings);
        if self.settings.start_with_windows && !before.start_with_windows {
            win::startup::allow();
        }
        if self.settings.start_with_windows != before.start_with_windows {
            win::startup::set(self.settings.start_with_windows);
        }
        if self.settings.clipboard_persist && !before.clipboard_persist && self.settings.tab_shown(Tab::Clipboard) {
            self.save_history();
            if let Some(dir) = clips_dir() {
                let _ = std::fs::create_dir_all(dir);
            }
            for (&hash, (png, _)) in &self.clip_images {
                let gif = win::clipboard::is_gif_bytes(png);
                if let Some(p) = clip_asset_path(hash, gif) {
                    let _ = std::fs::write(p, png);
                }
            }
        }
        // The other monitors' islands apply the same settings.
        self.tx.send(Event::Settings(self.settings.clone()));
        self.apply_settings(self.settings.clone(), before, window, cx);
    }

    // ------------------------------------------------------------------ backdrop

    /// Every glass backdrop (`HyperGlass`, `Acrylic`, `Mica`, `MicaAlt`) runs on `rf-glass` with its own optical look
    /// while the GPUI window itself stays `Transparent`. `Solid` detaches the glass engine.
    fn apply_backdrop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let backdrop = self.settings.backdrop;
        if self.applied_backdrop == Some(backdrop) {
            return;
        }
        self.applied_backdrop = Some(backdrop);
        self.region = [i32::MIN; 7];
        if backdrop == Backdrop::Solid {
            self.glass.stop();
        } else if self.glass.is_on() {
            self.glass.set_look(backdrop, self.settings.style, self.active_glass_params());
        } else if let Some(h) = self.hwnd {
            self.glass.clear_failure();
            let (rect, radius) = self.glass_rect();
            let (ct, _) = geometry::radii(&self.layout, 0.0, self.layout.closed);
            let ear = self.glass_ear(self.layout.closed, ct);
            if self.glass.start(
                h.0 as isize,
                backdrop,
                self.settings.style,
                glass::options(self.dark, rect, radius, ear),
                self.active_glass_params(),
            ) {
                self.watch_glass(window, cx);
            }
        }
        cx.notify();
    }

    /// Concentrically insets the `rf-glass` shape by 1 device px inside the island's outer edge (except the flat top of a Notch)
    /// so glass anti-aliasing never pokes past GPUI's rounded corners or 1 px border.
    fn inset_glass_shape(&self, r: RectF, (top, bottom): (f32, f32)) -> ([f32; 4], f32) {
        let scale = self.scale;
        let (g, radius) = geometry::glass_shape(r, (top, bottom));
        // No inset: a ring between the glass and the shape's edge shows the raw desktop as a pale outline (issue 13); the exact
        // window region already cuts the glass at the shape.
        let inset = 0.0_f32;
        let top_inset = 0.0_f32;
        let gx = g.x * scale + inset;
        let gy = g.y * scale + top_inset;
        let gw = (g.w * scale - 2.0 * inset).max(0.0);
        let gh = (g.h * scale - top_inset - inset).max(0.0);
        let gr = (radius * scale - inset).max(0.0);
        ([gx, gy, gw, gh], gr)
    }

    fn glass_rect(&self) -> ([f32; 4], f32) {
        let l = self.layout;
        self.inset_glass_shape(l.closed, geometry::radii(&l, 0.0, l.closed))
    }

    /// The notch-ear option for `rf-glass`, the same curve the island's own shape has: `[size, top]` in device px,
    /// `top` the y of the shape's visible top edge from the client area's top. `None` when the shape has no ears
    /// (pill style, a round top, or too small to see) — exactly when `set_shape` is given none.
    fn glass_ear(&self, r: RectF, top_radius: f32) -> Option<[f32; 2]> {
        let scale = self.scale;
        let ear = geometry::notch_ear(self.settings.style, self.layout.scale, r);
        let rt = if top_radius > 0.5 { (top_radius * scale).round() as i32 } else { 0 };
        if ear <= 0.5 || rt != 0 {
            return None;
        }
        let size = (ear * scale).round();
        (size > 0.0).then(|| [size, r.y * scale])
    }

    fn watch_glass(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.glass_watch += 1;
        let watch = self.glass_watch;
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let Ok(running) = this.update(cx, |t, _| t.glass.running()) else {
                    break;
                };
                cx.background_executor()
                    .timer(Duration::from_millis(if running { 500 } else { 50 }))
                    .await;
                let Ok(go_on) = this.update(cx, |t, cx| {
                    if t.glass_watch != watch {
                        return false;
                    }
                    let was = t.glass.running();
                    let poll = t.glass.poll();
                    if was != t.glass.running() || poll == Poll::Failed {
                        t.region = [i32::MIN; 7];
                        cx.notify();
                    }
                    !matches!(poll, Poll::Stop | Poll::Failed)
                }) else {
                    break;
                };
                if !go_on {
                    break;
                }
            }
        })
        .detach();
    }

    // ------------------------------------------------------------------ search field

    fn begin_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.searching = true;
        if let Some(h) = self.hwnd {
            win::window::set_focusable(h, true);
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn end_search(&mut self) {
        self.searching = false;
        self.search.clear();
        if let Some(h) = self.hwnd {
            win::window::set_focusable(h, false);
        }
    }

    // ------------------------------------------------------------------ views

    fn icon(path: impl Into<SharedString>, size: f32, color: u32) -> Svg {
        svg()
            .path(path.into())
            .size(px(size))
            .flex_none()
            .text_color(rgb(color))
    }

    /// The notch's outline filled with one color, anti-aliased: the body with its corner radii and, when `ear` is
    /// not zero, the two concave shoulders in the `ear` px on each side of it.
    fn silhouette(color: Rgba, ear: f32, top: f32, bottom: f32) -> impl IntoElement {
        canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                // how far along a tangent a Bezier's control point sits to draw a quarter circle
                const K: f32 = 0.5523;
                let x0 = f32::from(b.origin.x) + ear;
                let x1 = f32::from(b.origin.x) + f32::from(b.size.width) - ear;
                let y0 = f32::from(b.origin.y);
                let y1 = y0 + f32::from(b.size.height);
                let w = (x1 - x0).max(0.0);
                let h = (y1 - y0).max(0.0);
                let half = (w * 0.5).min(h * 0.5).max(0.0);
                let t = top.clamp(0.0, half);
                let u = bottom.clamp(0.0, half);
                let e = ear.clamp(0.0, (h - u).max(0.0).min((h * 0.45).max(0.0)));
                let at = |x: f32, y: f32| point(px(x), px(y));
                let mut pb = PathBuilder::fill();
                pb.move_to(at(x0 + t - e, y0));
                if e > 0.0 {
                    pb.line_to(at(x1 + e, y0));
                    pb.cubic_bezier_to(at(x1, y0 + e), at(x1 + e - e * K, y0), at(x1, y0 + e - e * K));
                } else {
                    pb.line_to(at(x1 - t, y0));
                    pb.cubic_bezier_to(at(x1, y0 + t), at(x1 - t + t * K, y0), at(x1, y0 + t - t * K));
                }
                pb.line_to(at(x1, y1 - u));
                pb.cubic_bezier_to(at(x1 - u, y1), at(x1, y1 - u + u * K), at(x1 - u + u * K, y1));
                pb.line_to(at(x0 + u, y1));
                pb.cubic_bezier_to(at(x0, y1 - u), at(x0 + u - u * K, y1), at(x0, y1 - u + u * K));
                if e > 0.0 {
                    pb.line_to(at(x0, y0 + e));
                    pb.cubic_bezier_to(at(x0 - e, y0), at(x0, y0 + e - e * K), at(x0 - e + e * K, y0));
                } else {
                    pb.line_to(at(x0, y0 + t));
                    pb.cubic_bezier_to(at(x0 + t, y0), at(x0, y0 + t - t * K), at(x0 + t - t * K, y0));
                }
                pb.close();
                if let Ok(path) = pb.build() {
                    window.paint_path(path, color);
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// Tiny wave glyph for the Settings progress-bar style cycle chip.
    fn viz_chip_icon(sz: f32, color: u32) -> impl IntoElement {
        let hs = [0.46_f32, 0.92, 0.64];
        let mut row = div()
            .w(px(sz))
            .h(px(sz))
            .flex_none()
            .flex()
            .flex_row()
            .items_end()
            .justify_center()
            .gap(px((sz * 0.14).max(1.0)));
        for h in hs {
            row = row.child(
                div()
                    .w(px((sz * 0.21).max(1.5)))
                    .h(px((sz * h).max(2.0)))
                    .rounded_full()
                    .bg(rgb(color)),
            );
        }
        row
    }

    fn wave_chip_icon(sz: f32, color: u32) -> impl IntoElement {
        canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                let ox = f32::from(b.origin.x);
                let oy = f32::from(b.origin.y);
                let w = f32::from(b.size.width);
                let h = f32::from(b.size.height);
                let cy = oy + h * 0.5;
                let n = 16usize;
                let pts: Vec<(f32, f32)> = (0..=n)
                    .map(|i| {
                        let t = i as f32 / n as f32;
                        let x = ox + 0.8 + t * (w - 1.6);
                        let y = cy - (t * std::f32::consts::TAU).sin() * (h * 0.30);
                        (x, y)
                    })
                    .collect();
                let hw = vec![(h * 0.085).max(0.75); pts.len()];
                Self::paint_ribbon(window, &pts, &hw, rgb(color));
            },
        )
        .w(px(sz))
        .h(px(sz))
        .flex_none()
    }

    fn paint_circle(window: &mut Window, cx: f32, cy: f32, r: f32, color: Rgba) {
        if r <= 0.15 {
            return;
        }
        const K: f32 = 0.5523;
        let c = r * K;
        let at = |x: f32, y: f32| point(px(x), px(y));
        let mut pb = PathBuilder::fill();
        pb.move_to(at(cx, cy - r));
        pb.cubic_bezier_to(at(cx + r, cy), at(cx + c, cy - r), at(cx + r, cy - c));
        pb.cubic_bezier_to(at(cx, cy + r), at(cx + r, cy + c), at(cx + c, cy + r));
        pb.cubic_bezier_to(at(cx - r, cy), at(cx - c, cy + r), at(cx - r, cy + c));
        pb.cubic_bezier_to(at(cx, cy - r), at(cx - r, cy - c), at(cx - c, cy - r));
        pb.close();
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
    }

    fn paint_rrect(window: &mut Window, x: f32, y: f32, w: f32, h: f32, r: f32, color: Rgba) {
        if w <= 0.15 || h <= 0.15 {
            return;
        }
        const K: f32 = 0.5523;
        let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
        let at = |px_: f32, py_: f32| point(px(px_), px(py_));
        let (x1, y1) = (x + w, y + h);
        let mut pb = PathBuilder::fill();
        if r <= 0.1 {
            pb.move_to(at(x, y));
            pb.line_to(at(x1, y));
            pb.line_to(at(x1, y1));
            pb.line_to(at(x, y1));
        } else {
            let rk = r * K;
            pb.move_to(at(x + r, y));
            pb.line_to(at(x1 - r, y));
            pb.cubic_bezier_to(at(x1, y + r), at(x1 - r + rk, y), at(x1, y + r - rk));
            pb.line_to(at(x1, y1 - r));
            pb.cubic_bezier_to(at(x1 - r, y1), at(x1, y1 - r + rk), at(x1 - r + rk, y1));
            pb.line_to(at(x + r, y1));
            pb.cubic_bezier_to(at(x, y1 - r), at(x + r - rk, y1), at(x, y1 - r + rk));
            pb.line_to(at(x, y + r));
            pb.cubic_bezier_to(at(x + r, y), at(x, y + r - rk), at(x + r - rk, y));
        }
        pb.close();
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
    }

    fn paint_ribbon(window: &mut Window, pts: &[(f32, f32)], half_w: &[f32], color: Rgba) {
        if pts.len() < 2 || pts.len() != half_w.len() {
            return;
        }
        let n = pts.len();
        let mut upper = Vec::with_capacity(n);
        let mut lower = Vec::with_capacity(n);
        for i in 0..n {
            let (ax, ay) = pts[i.saturating_sub(1)];
            let (bx, by) = pts[(i + 1).min(n - 1)];
            let (dx, dy) = (bx - ax, by - ay);
            let len = (dx * dx + dy * dy).sqrt();
            let (nx, ny) = if len > 1e-4 { (-dy / len, dx / len) } else { (0.0, 1.0) };
            let hw = half_w[i].max(0.2);
            upper.push((pts[i].0 + nx * hw, pts[i].1 + ny * hw));
            lower.push((pts[i].0 - nx * hw, pts[i].1 - ny * hw));
        }
        let at = |p: (f32, f32)| point(px(p.0), px(p.1));
        let mut pb = PathBuilder::fill();
        pb.move_to(at(upper[0]));
        for &p in &upper[1..] {
            pb.line_to(at(p));
        }
        for &p in lower.iter().rev() {
            pb.line_to(at(p));
        }
        pb.close();
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
        Self::paint_circle(window, pts[0].0, pts[0].1, half_w[0], color);
        Self::paint_circle(window, pts[n - 1].0, pts[n - 1].1, half_w[n - 1], color);
    }

    fn paint_heart(window: &mut Window, cx: f32, cy: f32, size: f32, color: Rgba) {
        if size <= 0.5 {
            return;
        }
        let s = size * 0.5;
        let at = |x: f32, y: f32| point(px(x), px(y));
        let mut pb = PathBuilder::fill();
        pb.move_to(at(cx, cy - s * 0.36));
        pb.cubic_bezier_to(
            at(cx - s, cy - s * 0.16),
            at(cx - s * 0.25, cy - s * 1.02),
            at(cx - s, cy - s * 0.86),
        );
        pb.cubic_bezier_to(
            at(cx, cy + s * 0.84),
            at(cx - s, cy + s * 0.34),
            at(cx - s * 0.32, cy + s * 0.60),
        );
        pb.cubic_bezier_to(
            at(cx + s, cy - s * 0.16),
            at(cx + s * 0.32, cy + s * 0.60),
            at(cx + s, cy + s * 0.34),
        );
        pb.cubic_bezier_to(
            at(cx, cy - s * 0.36),
            at(cx + s, cy - s * 0.86),
            at(cx + s * 0.25, cy - s * 1.02),
        );
        pb.close();
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
    }

    fn paint_heart_outline(window: &mut Window, cx: f32, cy: f32, size: f32, stroke: f32, color: Rgba) {
        if size <= 0.5 {
            return;
        }
        let s = size * 0.5;
        let cubic = |p0: (f32, f32), c1: (f32, f32), c2: (f32, f32), p1: (f32, f32), t: f32| {
            let u = 1.0 - t;
            let x = u * u * u * p0.0 + 3.0 * u * u * t * c1.0 + 3.0 * u * t * t * c2.0 + t * t * t * p1.0;
            let y = u * u * u * p0.1 + 3.0 * u * u * t * c1.1 + 3.0 * u * t * t * c2.1 + t * t * t * p1.1;
            (x, y)
        };
        let p0 = (cx, cy - s * 0.36);
        let p1 = (cx - s, cy - s * 0.16);
        let p2 = (cx, cy + s * 0.84);
        let c1 = (cx - s * 0.25, cy - s * 1.02);
        let c2 = (cx - s, cy - s * 0.86);
        let c3 = (cx - s, cy + s * 0.34);
        let c4 = (cx - s * 0.32, cy + s * 0.60);

        let seg = 10usize;
        let mut left = Vec::with_capacity(seg * 2 + 1);
        for i in 0..=seg {
            left.push(cubic(p0, c1, c2, p1, i as f32 / seg as f32));
        }
        for i in 1..=seg {
            left.push(cubic(p1, c3, c4, p2, i as f32 / seg as f32));
        }
        let right: Vec<(f32, f32)> = left.iter().map(|&(x, y)| (2.0 * cx - x, y)).collect();
        let hw = vec![(stroke * 0.5).max(0.42); left.len()];
        Self::paint_ribbon(window, &left, &hw, color);
        Self::paint_ribbon(window, &right, &hw, color);
    }

    fn color_alpha(hex_rgba: u32, alpha: f32) -> Rgba {
        let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
        rgba((hex_rgba & 0xffff_ff00) | a)
    }

    fn color_glow(hex_rgba: u32, whiten: f32, alpha: f32) -> Rgba {
        let m = whiten.clamp(0.0, 1.0);
        let ch = |shift: u32| -> u32 {
            let v = ((hex_rgba >> shift) & 0xff) as f32;
            (v + (255.0 - v) * m).round().clamp(0.0, 255.0) as u32
        };
        let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
        rgba((ch(24) << 24) | (ch(16) << 16) | (ch(8) << 8) | a)
    }

    #[allow(clippy::too_many_arguments)]
    fn seekbar_canvas(
        &self,
        seek_b: Rc<Cell<Bounds<Pixels>>>,
        style: ProgressStyle,
        frac: f32,
        playing: bool,
        play_v: f32,
        now: f64,
        seek_h: f32,
        hovered: bool,
        fill_col: u32,
        track_col: u32,
        title: String,
        artist: String,
        duration: f64,
    ) -> impl IntoElement {
        let k = self.layout.scale;
        let reduce = self.settings.reduce_motion;
        let beat = if style == ProgressStyle::Comet && !reduce { self.beat_pulse } else { 0.0 };
        let t_now = now as f32;
        canvas(
            move |b, _, _| seek_b.set(b),
            move |b, _, window, _| {
                let x0 = f32::from(b.origin.x);
                let y0 = f32::from(b.origin.y);
                let w = f32::from(b.size.width).max(1.0);
                let h = f32::from(b.size.height).max(1.0);
                let cy = y0 + h * 0.5;
                let frac = frac.clamp(0.0, 1.0);
                let head_x = x0 + w * frac;
                let thumb_r = if hovered { 4.2 * k } else { 3.5 * k };

                match style {
                    ProgressStyle::Simple => {
                        let th = seek_h;
                        Self::paint_rrect(window, x0, cy - th * 0.5, w, th, th * 0.5, rgba(track_col));
                        if head_x > x0 + 0.5 {
                            Self::paint_rrect(window, x0, cy - th * 0.5, head_x - x0, th, th * 0.5, rgba(fill_col));
                        }
                        Self::paint_circle(window, head_x, cy, thumb_r, rgba(fill_col));
                    }
                    ProgressStyle::Wave => {
                        let th = (seek_h * 0.72).max(2.6 * k);
                        let rem_w = (x0 + w - head_x).max(0.0);
                        if rem_w > 0.5 {
                            Self::paint_rrect(window, head_x, cy - th * 0.45, rem_w, th * 0.9, th * 0.45, rgba(track_col));
                        }
                        let fill_w = (head_x - x0).max(0.0);
                        let amp = if reduce { 0.0 } else { 3.2 * k * play_v };
                        if fill_w > 1.0 {
                            let steps = ((fill_w / (2.5 * k)).ceil() as usize).clamp(8, 140);
                            let phase = t_now * 5.2;
                            let wavelength = (18.0 * k).max(8.0);
                            let mut pts = Vec::with_capacity(steps + 1);
                            let mut hw = Vec::with_capacity(steps + 1);
                            for i in 0..=steps {
                                let u = i as f32 / steps as f32;
                                let x = x0 + u * fill_w;
                                // Taper softly into the playhead so the wave joins the thumb smoothly.
                                let edge = ((1.0 - u) * 7.0).min(1.0) * (u * 12.0).min(1.0);
                                let y = cy + ((x - x0) / wavelength * std::f32::consts::TAU - phase).sin() * amp * edge;
                                pts.push((x, y));
                                hw.push(th * 0.5);
                            }
                            Self::paint_ribbon(window, &pts, &hw, rgba(fill_col));
                        }
                        Self::paint_circle(window, head_x, cy, thumb_r, rgba(fill_col));
                    }
                    ProgressStyle::Pixels => {
                        let cell = (3.4 * k).max(2.4);
                        let pitch = (5.4 * k).max(3.8);
                        let cols = ((w - cell) / pitch).floor().max(1.0) as usize;
                        for c in 0..=cols {
                            let px_ = x0 + c as f32 * pitch + cell * 0.5;
                            if px_ > x0 + w - cell * 0.5 {
                                continue;
                            }
                            let col = if px_ <= head_x {
                                let hash = (c as u32).wrapping_mul(37) as f32;
                                let shimmer = if playing && !reduce {
                                    0.52 + 0.48 * (t_now * 4.8 + hash * 0.73).sin()
                                } else {
                                    0.82
                                };
                                let near = (1.0 - ((head_x - px_).abs() / (30.0 * k))).clamp(0.0, 1.0);
                                Self::color_glow(fill_col, near * 0.48, (0.45 + 0.52 * shimmer).min(1.0))
                            } else {
                                rgba(track_col)
                            };
                            Self::paint_rrect(window, px_ - cell * 0.5, cy - cell * 0.5, cell, cell, cell * 0.22, col);
                        }
                        // Glowing head
                        let glow_r = if hovered { 7.2 * k } else { 6.0 * k };
                        Self::paint_circle(window, head_x, cy, glow_r, Self::color_glow(fill_col, 0.45, 0.22));
                        Self::paint_circle(window, head_x, cy, glow_r * 0.62, Self::color_glow(fill_col, 0.65, 0.45));
                        let head_s = if hovered { 4.8 * k } else { 4.2 * k };
                        Self::paint_rrect(
                            window,
                            head_x - head_s * 0.5,
                            cy - head_s * 0.5,
                            head_s,
                            head_s,
                            head_s * 0.25,
                            Self::color_glow(fill_col, 0.72, 1.0),
                        );
                    }
                    ProgressStyle::Comet => {
                        let base_h = (seek_h * 0.65).max(2.3 * k);
                        let rem_w = (x0 + w - head_x).max(0.0);
                        if rem_w > 0.5 {
                            Self::paint_rrect(window, head_x, cy - base_h * 0.45, rem_w, base_h * 0.9, base_h * 0.45, rgba(track_col));
                        }
                        let fill_w = (head_x - x0).max(0.0);
                        if fill_w > 1.0 {
                            let steps = 28usize;
                            let mut pts = Vec::with_capacity(steps + 1);
                            let mut hw_outer = Vec::with_capacity(steps + 1);
                            let mut hw_core = Vec::with_capacity(steps + 1);
                            for i in 0..=steps {
                                let u = i as f32 / steps as f32;
                                pts.push((x0 + u * fill_w, cy));
                                let taper = 0.45 + 0.55 * u * u;
                                hw_core.push((base_h * 0.52 * taper) + (0.65 * k * beat * u * u));
                                hw_outer.push((base_h * 1.15 * u * u) + (1.4 * k * beat * u * u));
                            }
                            Self::paint_ribbon(window, &pts, &hw_outer, Self::color_glow(fill_col, 0.35, 0.20 + 0.16 * beat));
                            Self::paint_ribbon(window, &pts, &hw_core, rgba(fill_col));
                        }
                        // Shed sparks drifting behind the comet head while playing
                        if playing && !reduce && fill_w > 6.0 * k {
                            let spark_n = 11usize;
                            let max_trail = fill_w.min(46.0 * k);
                            for i in 0..spark_n {
                                let seed = i as f32 * 0.618_034;
                                let age = (t_now * (1.35 + (i % 3) as f32 * 0.22) + seed).fract();
                                let dist = age * max_trail;
                                let spread = ((i as f32 * 2.399_96).sin()) * (2.6 + 3.4 * beat) * k * (0.25 + 0.75 * age);
                                let sx = head_x - dist - 2.0 * k;
                                let sy = cy + spread;
                                let sr = (1.55 + 0.55 * beat) * k * (1.0 - age * 0.72);
                                let alpha = (1.0 - age) * (0.72 + 0.28 * beat);
                                Self::paint_circle(window, sx, sy, sr, Self::color_glow(fill_col, 0.65, alpha));
                            }
                        }
                        // Beat-pulsing comet head (real Core Audio beat pulse)
                        let r_aura = (5.4 + 4.4 * beat + if hovered { 1.0 } else { 0.0 }) * k;
                        let r_mid = (3.8 + 2.3 * beat + if hovered { 0.6 } else { 0.0 }) * k;
                        let r_core = (3.0 + 1.15 * beat + if hovered { 0.5 } else { 0.0 }) * k;
                        Self::paint_circle(window, head_x, cy, r_aura, Self::color_glow(fill_col, 0.35, 0.16 + 0.28 * beat));
                        Self::paint_circle(window, head_x, cy, r_mid, Self::color_glow(fill_col, 0.55, 0.38 + 0.32 * beat));
                        Self::paint_circle(window, head_x, cy, r_core, Self::color_glow(fill_col, 0.45 + 0.45 * beat, 1.0));
                    }
                    ProgressStyle::SongShape => {
                        let bar_pitch = (5.0 * k).max(3.6);
                        let bar_w = (2.6 * k).max(1.8);
                        let count = ((w / bar_pitch).floor() as usize).clamp(24, 72);
                        let bars = waveform::song_bars(&title, &artist, duration, count);
                        let max_h = (h - 2.5 * k).max(6.0 * k);
                        let step = w / count as f32;
                        for (i, &bh_norm) in bars.iter().enumerate() {
                            let bx = x0 + (i as f32 + 0.5) * step;
                            let bh = (bh_norm * max_h).max(2.8 * k);
                            let bar_frac = (i as f32 + 0.5) / count as f32;
                            let col = if bar_frac <= frac {
                                rgba(fill_col)
                            } else if (bar_frac - frac) * (count as f32) < 1.0 {
                                let blend = 1.0 - (bar_frac - frac) * count as f32;
                                Self::color_alpha(fill_col, 0.30 + 0.65 * blend)
                            } else {
                                rgba(track_col)
                            };
                            Self::paint_rrect(window, bx - bar_w * 0.5, cy - bh * 0.5, bar_w, bh, bar_w * 0.5, col);
                        }
                    }
                    ProgressStyle::Hearts => {
                        // Gentle elongated wave of hearts: played accent hearts, white beating head, hollow unplayed hearts
                        let amp = 2.3 * k;
                        let phase = if playing && !reduce { t_now * 1.4 } else { 0.0 };
                        let pad = 5.0 * k;
                        let span = (w - pad * 2.0).max(1.0);
                        let count = ((span / (12.8 * k)).floor() as usize).clamp(18, 30);
                        let head_idx = (frac * (count.saturating_sub(1) as f32)).round() as usize;
                        let hb = if playing && !reduce {
                            let ph = (t_now * 1.25).fract();
                            let lub = (-(ph - 0.12).powi(2) / 0.0035).exp();
                            let dub = 0.65 * (-(ph - 0.28).powi(2) / 0.0040).exp();
                            (lub + dub).min(1.0)
                        } else {
                            0.0
                        };
                        let base_a = (track_col & 0xff) as f32 / 255.0;
                        let outline_col = Self::color_alpha(track_col, base_a.max(0.32));
                        let stroke = (1.0 * k).max(0.85);
                        for i in 0..count {
                            let u = if count > 1 { i as f32 / (count - 1) as f32 } else { 0.0 };
                            let cx = x0 + pad + u * span;
                            let y = cy + waveform::hearts_wave(u, phase) * amp;
                            if i < head_idx {
                                Self::paint_heart(window, cx, y, 7.2 * k, rgba(fill_col));
                            } else if i == head_idx {
                                let white_sz = (9.6 + 2.2 * hb + if hovered { 0.8 } else { 0.0 }) * k;
                                if hb > 0.05 {
                                    Self::paint_circle(window, cx, y, white_sz * 0.72, rgba(0xffffff00 | ((hb * 42.0).round() as u32)));
                                }
                                Self::paint_heart(window, cx, y, white_sz, rgba(0xf4f4f7ff));
                            } else {
                                Self::paint_heart_outline(window, cx, y, 7.0 * k, stroke, outline_col);
                            }
                        }
                    }
                }
            },
        )
        .absolute()
        .size_full()
    }

    /// Solid filled geometric transport glyph matching the reference player 1-to-1.
    fn transport_glyph(kind: u8, sz: f32, color: u32) -> impl IntoElement {
        canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                let ox = f32::from(b.origin.x);
                let oy = f32::from(b.origin.y);
                let w = f32::from(b.size.width);
                let h = f32::from(b.size.height);
                let fill = rgb(color);
                match kind {
                    // Previous: double left triangles
                    0 => {
                        for x_shift in [0.0f32, 0.44] {
                            let mut pb = PathBuilder::fill();
                            pb.move_to(point(px(ox + w * (0.48 + x_shift)), px(oy + h * 0.14)));
                            pb.line_to(point(px(ox + w * (0.04 + x_shift)), px(oy + h * 0.50)));
                            pb.line_to(point(px(ox + w * (0.48 + x_shift)), px(oy + h * 0.86)));
                            pb.close();
                            if let Ok(path) = pb.build() {
                                window.paint_path(path, fill);
                            }
                        }
                    }
                    // Play: large right triangle
                    1 => {
                        let mut pb = PathBuilder::fill();
                        pb.move_to(point(px(ox + w * 0.18), px(oy + h * 0.08)));
                        pb.line_to(point(px(ox + w * 0.90), px(oy + h * 0.50)));
                        pb.line_to(point(px(ox + w * 0.18), px(oy + h * 0.92)));
                        pb.close();
                        if let Ok(path) = pb.build() {
                            window.paint_path(path, fill);
                        }
                    }
                    // Pause: two bold vertical bars
                    2 => {
                        for x0 in [0.18f32, 0.58] {
                            let x1 = x0 + 0.24;
                            let mut pb = PathBuilder::fill();
                            pb.move_to(point(px(ox + w * x0), px(oy + h * 0.12)));
                            pb.line_to(point(px(ox + w * x1), px(oy + h * 0.12)));
                            pb.line_to(point(px(ox + w * x1), px(oy + h * 0.88)));
                            pb.line_to(point(px(ox + w * x0), px(oy + h * 0.88)));
                            pb.close();
                            if let Ok(path) = pb.build() {
                                window.paint_path(path, fill);
                            }
                        }
                    }
                    // Next: double right triangles
                    _ => {
                        for x_shift in [0.0f32, 0.44] {
                            let mut pb = PathBuilder::fill();
                            pb.move_to(point(px(ox + w * (0.08 + x_shift)), px(oy + h * 0.14)));
                            pb.line_to(point(px(ox + w * (0.52 + x_shift)), px(oy + h * 0.50)));
                            pb.line_to(point(px(ox + w * (0.08 + x_shift)), px(oy + h * 0.86)));
                            pb.close();
                            if let Ok(path) = pb.build() {
                                window.paint_path(path, fill);
                            }
                        }
                    }
                }
            },
        )
        .size(px(sz))
        .flex_none()
    }

    /// Text that scrolls when wider than its box (see `island_core::marquee`). With `auto` it loops by itself (mini bar,
    /// notifications); otherwise a hover starts one round trip, which goes on without the pointer, and a pointer that returns
    /// while it moves holds it still. With `animate` false it stays at its start.
    #[allow(clippy::too_many_arguments)]
    fn scroll_text(
        &self,
        id: String,
        text: SharedString,
        size: f32,
        bold: bool,
        color: u32,
        family: &SharedString,
        grow: bool,
        animate: bool,
        auto: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let k = self.layout.scale;
        let font_size = px(size * k);
        let mut font = Font {
            family: family.clone(),
            ..Font::default()
        };
        if bold {
            font = font.bold();
        }
        let run = TextRun {
            len: text.len(),
            font,
            color: hsla(0.0, 0.0, 0.0, 1.0),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let text_w = f32::from(
            window
                .text_system()
                .layout_line(&text, font_size, std::slice::from_ref(&run), None)
                .width,
        );
        let cell = self
            .mq_boxes
            .borrow_mut()
            .entry(id.clone())
            .or_default()
            .clone();
        let box_w = f32::from(cell.get().size.width);
        let overflow = text_w - box_w;
        let can = animate && box_w > 1.0 && overflow > 2.0;
        let dist = overflow + 14.0 * k;
        let off = {
            let mut all = self.mq.borrow_mut();
            let e = all
                .entry(id.clone())
                .or_insert((Marquee::default(), Instant::now(), false));
            let dt = e.1.elapsed().as_secs_f32();
            e.1 = Instant::now();
            e.2 = can;
            let o = if can {
                e.0.advance(dt, dist, marquee::SPEED * k, auto)
            } else {
                e.0.advance(dt, 0.0, 1.0, auto)
            };
            if e.0.moving() {
                self.mq_active.set(true);
            }
            o
        };
        let strip = div()
            .flex_none()
            .flex()
            .items_center()
            .relative()
            .left(px(-off))
            .child(
                div()
                    .font_family(family.clone())
                    .text_size(font_size)
                    .text_color(rgb(color))
                    .when(bold, |d| d.font_weight(FontWeight::BOLD))
                    .child(text),
            );
        let hover_id = id.clone();
        let mut outer = div()
            .id(SharedString::from(format!("mq-{id}")))
            .min_w(px(0.0))
            .h(font_size * 1.35)
            .flex()
            .items_center()
            .overflow_hidden()
            .relative()
            .child(
                canvas(move |b, _, _| cell.set(b), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(strip);
        if !auto {
            outer = outer.on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                let mut all = this.mq.borrow_mut();
                let e = all.entry(hover_id.clone()).or_insert((
                    Marquee::default(),
                    Instant::now(),
                    false,
                ));
                let was = e.0.moving();
                let can = e.2;
                e.0.hover(*inside, can);
                if !was && e.0.moving() {
                    e.1 = Instant::now();
                }
                drop(all);
                cx.notify();
            }));
        }
        let outer = if grow { outer.flex_1() } else { outer.w_full() };
        outer.into_any_element()
    }

    fn tab_icon(
        &self,
        tab: Tab,
        id: &'static str,
        path: SharedString,
        on_dark_media: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let k = self.layout.scale;
        let on = self.island.tab() == tab;
        let (fg_on, fg_off) = if on_dark_media {
            (0xf2f2f5, 0xc8c8d2)
        } else {
            (self.pal.text, self.pal.dim)
        };
        div()
            .id(id)
            .w(px(26.0 * k))
            .h(px(26.0 * k))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(1.5 * k))
            .cursor_pointer()
            .child(Self::icon(path, 14.0 * k, if on { fg_on } else { fg_off }))
            .child(
                div()
                    .size(px(3.0 * k))
                    .rounded_full()
                    .bg(rgb(if on { fg_on } else { 0x000000 }))
                    .opacity(if on { 1.0 } else { 0.0 }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.island.select_tab(tab);
                cx.notify();
            }))
    }

    fn tab_bar(&self, on_dark_media: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let pinned = self.island.pinned();
        let sep_color = if on_dark_media {
            0xffffff38
        } else {
            self.pal.sep
        };
        let mut icons = div().flex().flex_row().items_center().gap(px(3.0 * k));
        for tab in self.settings.tabs() {
            let (id, path) = match tab {
                Tab::Music => ("tab-music", IconName::Music.path()),
                Tab::Calendar => ("tab-calendar", IconName::Calendar.path()),
                Tab::Timer => ("tab-timer", IconName::Timer.path()),
                Tab::Notifications => ("tab-notif", IconName::Bell.path()),
                Tab::Clipboard => ("tab-clip", IconName::Clipboard.path()),
                Tab::Shelf => ("tab-shelf", "icons/inbox.svg".into()),
                Tab::Devices => ("tab-devices", "icons/bluetooth.svg".into()),
                Tab::Settings => ("tab-settings", IconName::Settings.path()),
            };
            icons = icons.child(self.tab_icon(tab, id, path, on_dark_media, cx));
        }
        icons = icons
            .child(
                div()
                    .w(px(1.0))
                    .h(px(11.0 * k))
                    .mx(px(3.0 * k))
                    .bg(rgba(sep_color)),
            )
            .child(self.tab_icon(
                Tab::Settings,
                "tab-settings-btn",
                IconName::Settings.path(),
                on_dark_media,
                cx,
            ));

        let show_palette = self.island.tab() == Tab::Music && !self.show_mic_page();
        let pal_on = self.settings.music_blur;
        let pal_bg = if on_dark_media {
            if pal_on { 0xffffff22 } else { 0xffffff0e }
        } else if pal_on {
            self.pal.ctl
        } else {
            self.pal.chip_off_bg
        };
        let pal_fg = if on_dark_media {
            if pal_on { 0xf4f4f7 } else { 0xa0a0ae }
        } else if pal_on {
            self.pal.text
        } else {
            self.pal.dim
        };

        let hwnd = self.hwnd;
        let view_scale = self.scale;
        let has_mic = !self.mic.apps.is_empty();
        let media_pages = media::allowed_sessions(&self.sessions(), &self.filter).len() + usize::from(has_mic);
        let multi_media = self.island.tab() == Tab::Music && media_pages > 1;
        div()
            .w_full()
            .flex_none()
            .h(px(26.0 * k))
            .on_mouse_down(MouseButton::Left, move |e, window, _| {
                let at = hwnd.map(|h| (win::window::placement(h), win::window::client_origin_in_window(h), win::window::cursor()));
                win::log::log(&format!(
                    "tab click at {:?}, scale {}/{}, window/origin/cursor {at:?}",
                    e.position,
                    window.scale_factor(),
                    view_scale
                ));
            })
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .relative()
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                let now = this.now();
                if now - this.tab_wheel_at > 0.35 {
                    this.tab_wheel_acc = 0.0;
                }
                this.tab_wheel_at = now;
                let dy = match ev.delta {
                    ScrollDelta::Lines(p) => {
                        (p.y / 3.0).clamp(-1.0, 1.0) * island_core::state::TAB_WHEEL_STEP
                    }
                    ScrollDelta::Pixels(p) => f32::from(p.y),
                };
                if let Some(next) = island_core::state::wheel_step_tab(
                    &mut this.tab_wheel_acc,
                    &this.settings.tabs(),
                    this.island.tab(),
                    dy,
                ) {
                    this.island.select_tab(next);
                    let oh_to = (this.open_height_now() * this.layout.scale) as f64;
                    this.oh.retarget(now, oh_to, Spring::OPEN);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(
                div()
                    .id("pin")
                    .absolute()
                    .left(px(0.0))
                    .top(px(3.0 * k))
                    .size(px(20.0 * k))
                    .rounded(px(6.0 * k))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    // faint until it is on: a soft chip and a bright pin say "kept open"
                    .when(pinned, |d| d.bg(rgba(if on_dark_media { 0xffffff1f } else { self.pal.hover })))
                    .child(
                        div().opacity(if pinned { 1.0 } else if self.pin_hover { 0.75 } else { 0.32 }).child(Self::icon(
                            "icons/pin.svg",
                            11.0 * k,
                            if on_dark_media { 0xf2f2f5 } else { self.pal.text },
                        )),
                    )
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        this.pin_hover = *hovered;
                        cx.notify();
                    }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let now = this.now();
                        this.island.toggle_pin(now);
                        cx.notify();
                    })),
            )
            .when(multi_media, |d| {
                let hover_bg = if on_dark_media { 0xffffff1f } else { self.pal.hover };
                d.child(
                    div()
                        .id("media-cycle")
                        .absolute()
                        .left(px(24.0 * k))
                        .top(px(3.0 * k))
                        .size(px(20.0 * k))
                        .rounded(px(6.0 * k))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(rgba(hover_bg)))
                        .child(
                            div()
                                .size_full()
                                .relative()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div().opacity(0.72).child(Self::icon(
                                        "icons/arrow-left-right.svg",
                                        11.5 * k,
                                        if on_dark_media { 0xf2f2f5 } else { self.pal.text },
                                    )),
                                )
                                .when(has_mic, |d| {
                                    d.child(
                                        div()
                                            .absolute()
                                            .right(px(1.5 * k))
                                            .top(px(1.5 * k))
                                            .size(px(5.0 * k))
                                            .rounded_full()
                                            .bg(rgb(if self.mic.mic_muted { 0xef4444 } else { 0x22c55e })),
                                    )
                                }),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cycle_media(cx);
                            cx.stop_propagation();
                        })),
                )
            })
            .child(icons)
            .when(show_palette, |d| {
                d.child(
                    div()
                        .id("music-blur-toggle")
                        .absolute()
                        .right(px(0.0))
                        .top(px(0.0))
                        .size(px(26.0 * k))
                        .rounded(px(7.0 * k))
                        .bg(rgba(pal_bg))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(rgba(if on_dark_media {
                                0xffffff32
                            } else {
                                0x00000022
                            }))
                        })
                        .child(Self::icon(IconName::Palette.path(), 14.0 * k, pal_fg))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.edit(window, cx, |s| s.music_blur = !s.music_blur);
                            cx.stop_propagation();
                        })),
                )
            })
            .when(self.island.tab() == Tab::Settings, |d| {
                let rusty_on = self.settings.rusty_theme;
                let accent = self.accent();
                let bg = if rusty_on {
                    (accent << 8) | 0x38
                } else {
                    self.pal.chip_off_bg
                };
                let fg = if rusty_on { accent } else { self.pal.dim };
                let border = if rusty_on {
                    (accent << 8) | 0xa8
                } else {
                    0x00000000
                };
                d.child(
                    div()
                        .id("rusty-magic-btn")
                        .absolute()
                        .right(px(0.0))
                        .top(px(0.0))
                        .size(px(26.0 * k))
                        .rounded(px(7.0 * k))
                        .bg(rgba(bg))
                        .border_1()
                        .border_color(rgba(border))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(rgba((accent << 8) | 0x48)))
                        .child(Self::icon("icons/wand-sparkles.svg", 14.0 * k, fg))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.edit(window, cx, |s| s.rusty_theme = !s.rusty_theme);
                            cx.stop_propagation();
                        })),
                )
            })
    }

    fn body(
        &self,
        now: f64,
        on_dark_media: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.island.tab() {
            Tab::Music => self
                .music_body(now, on_dark_media, window, cx)
                .into_any_element(),
            Tab::Calendar => self.calendar_body(cx).into_any_element(),
            Tab::Timer => self.timer_body(now, cx).into_any_element(),
            Tab::Notifications => self.notifications_body(window, cx).into_any_element(),
            Tab::Clipboard => self.clipboard_body(cx).into_any_element(),
            Tab::Shelf => self.shelf_body(now, cx).into_any_element(),
            Tab::Devices => self.devices_body().into_any_element(),
            Tab::Settings => self.settings_body(cx).into_any_element(),
        }
    }

    /// Silhouette-masked blurred song cover wash and vertical shade, cached per `(blur, size, radii)`
    /// so it stays clipped to rounded corners and concave notch ears without Win32 `SetWindowRgn` (#29).
    fn music_wash(
        &self,
        alpha: f32,
        w: f32,
        h: f32,
        ear: f32,
        top: f32,
        bottom: f32,
        window: &mut Window,
    ) -> Option<AnyElement> {
        let row = self.current_row()?;
        let raw = row.blur.as_ref().or_else(|| {
            self.change
                .is_some_and(|c| c.waiting_cover(self.now()))
                .then_some(self.leaving_blur.as_ref())
                .flatten()
        })?;
        let sf = window.scale_factor();
        let w_px = (w * sf).round().max(1.0) as u32;
        let h_px = (h * sf).round().max(1.0) as u32;
        let (e_px, t_px, b_px) = (ear * sf, top * sf, bottom * sf);
        let key = (
            Arc::as_ptr(raw) as usize,
            w_px,
            h_px,
            (e_px * 10.0).round() as i32,
            (t_px * 10.0).round() as i32,
            (b_px * 10.0).round() as i32,
        );
        let cached = self.wash_img.borrow().as_ref().filter(|(k, _)| *k == key).map(|(_, ri)| ri.clone());
        let ri = match cached {
            Some(ri) => ri,
            None => {
                let px_buf = wash::render(&raw.bgra, raw.w, raw.h, w_px, h_px, e_px, t_px, b_px)?;
                let buf = image::RgbaImage::from_raw(w_px, h_px, px_buf)?;
                let ri = Arc::new(RenderImage::new(vec![image::Frame::new(buf)]));
                if let Some((_, old)) = self.wash_img.borrow_mut().replace((key, ri.clone())) {
                    let _ = window.drop_image(old);
                }
                ri
            }
        };
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .opacity(alpha)
                .child(img(ri).size_full().object_fit(ObjectFit::Fill))
                .into_any_element(),
        )
    }

    fn show_mic_page(&self) -> bool {
        !self.mic.apps.is_empty() && (self.music_page_mic || self.current_row().is_none())
    }

    fn active_mic_app(&self) -> Option<&win::mic::MicApp> {
        if let Some(exe) = self.selected_mic_exe.as_deref() {
            if let Some(found) = self.mic.apps.iter().find(|a| a.exe == exe) {
                return Some(found);
            }
        }
        self.mic.apps.first()
    }

    fn mic_body(&self, cx: &mut Context<Self>) -> Div {
        let k = self.layout.scale;
        let p = self.pal;
        let Some(app) = self.active_mic_app().cloned() else {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(p.dim))
                .child(self.tr("Nothing is playing"));
        };
        let mic_muted = self.mic.mic_muted;
        let app_muted = app.app_muted;
        let deafened = mic_muted && app_muted;
        let status_text = if deafened {
            self.tr("Deafened")
        } else if mic_muted {
            self.tr("Mic muted")
        } else if app_muted {
            self.tr("App audio muted")
        } else {
            self.tr("Using microphone")
        };
        let icon_img = app.icon.as_ref().and_then(|r| self.imgs.get(&(Arc::as_ptr(r) as usize))).map(|(_, i)| i.clone());
        let mono = app
            .name
            .chars()
            .find(|c| c.is_alphanumeric())
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "M".to_string());
        let dot_col = if mic_muted { 0xef4444 } else { 0x22c55e };

        let app_card = div()
            .size(px(44.0 * k))
            .flex_none()
            .relative()
            .rounded(px(11.0 * k))
            .bg(rgba(p.card))
            .border_1()
            .border_color(rgba(p.sep))
            .flex()
            .items_center()
            .justify_center()
            .child(match icon_img {
                Some(i) => img(i).size(px(28.0 * k)).object_fit(ObjectFit::Contain).into_any_element(),
                None => div()
                    .text_size(px(18.0 * k))
                    .font_family(self.display_font.clone())
                    .text_color(rgb(p.text))
                    .child(mono)
                    .into_any_element(),
            })
            .child(
                div()
                    .absolute()
                    .right(px(-2.0 * k))
                    .bottom(px(-2.0 * k))
                    .size(px(10.0 * k))
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(0x111114))
                    .bg(rgb(dot_col)),
            );

        let multi_mic = self.mic.apps.len() > 1;
        let header = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.0 * k))
            .child(app_card)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0 * k))
                    .child(
                        div()
                            .text_size(px(15.0 * k))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text))
                            .truncate()
                            .child(app.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.5 * k))
                            .text_color(rgb(if deafened || mic_muted { 0xef4444 } else { p.dim }))
                            .truncate()
                            .child(status_text),
                    ),
            )
            .when(multi_mic, |d| {
                let cur_exe = app.exe.clone();
                d.child(
                    div()
                        .id("mic-app-next")
                        .px(px(8.0 * k))
                        .h(px(22.0 * k))
                        .rounded_full()
                        .bg(rgba(p.chip_off_bg))
                        .hover(|s| s.bg(rgba(p.hover)))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .text_size(px(10.5 * k))
                        .text_color(rgb(p.dim))
                        .child(format!("1/{}", self.mic.apps.len()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(pos) = this.mic.apps.iter().position(|a| a.exe == cur_exe) {
                                let next = &this.mic.apps[(pos + 1) % this.mic.apps.len()];
                                this.selected_mic_exe = Some(next.exe.clone());
                                cx.stop_propagation();
                                cx.notify();
                            }
                        })),
                )
            });

        let btn = |id: &'static str, icon_path: &'static str, label: String, active: bool| {
            let bg = if active { 0xef44442e } else { p.card };
            let hover_bg = if active { 0xef444442 } else { p.hover };
            let border = if active { 0xef444478 } else { p.sep };
            let fg = if active { 0xf87171 } else { p.text };
            div()
                .id(id)
                .flex_1()
                .h(px(54.0 * k))
                .rounded(px(12.0 * k))
                .bg(rgba(bg))
                .hover(move |s| s.bg(rgba(hover_bg)))
                .border_1()
                .border_color(rgba(border))
                .cursor_pointer()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(5.0 * k))
                .child(Self::icon(icon_path, 16.0 * k, fg))
                .child(
                    div()
                        .text_size(px(10.5 * k))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(fg))
                        .truncate()
                        .child(label),
                )
        };

        let app_pid_1 = app.pid;
        let app_exe_1 = app.exe.clone();
        let app_name_1 = app.name.clone();
        let app_pid_2 = app.pid;
        let app_exe_2 = app.exe.clone();

        let controls = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0 * k))
            .child(
                btn(
                    "mic-mute-btn",
                    if mic_muted { "icons/mic-off.svg" } else { "icons/mic.svg" },
                    if mic_muted { self.tr("Unmute mic") } else { self.tr("Mute mic") },
                    mic_muted,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    win::mic::set_mic_mute(!mic_muted);
                    cx.stop_propagation();
                })),
            )
            .child(
                btn(
                    "mic-app-mute-btn",
                    if app_muted { "icons/volume-x.svg" } else { "icons/volume-2.svg" },
                    if app_muted { self.tr("Unmute app") } else { self.tr("Mute app") },
                    app_muted,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    win::mic::set_app_mute(app_pid_1, app_exe_1.clone(), app_name_1.clone(), !app_muted);
                    cx.stop_propagation();
                })),
            )
            .child(
                btn(
                    "mic-deafen-btn",
                    if deafened { "icons/headphone-off.svg" } else { "icons/headphones.svg" },
                    if deafened { self.tr("Undeafen") } else { self.tr("Deafen") },
                    deafened,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    win::mic::set_deafen(app_pid_2, app_exe_2.clone(), !deafened);
                    cx.stop_propagation();
                })),
            );

        div()
            .flex_1()
            .flex()
            .flex_col()
            .justify_between()
            .py(px(4.0 * k))
            .child(header)
            .child(controls)
    }

    fn music_body(
        &self,
        now: f64,
        on_dark_media: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if self.show_mic_page() {
            return self.mic_body(cx);
        }
        let k = self.layout.scale;
        let text_col = if on_dark_media {
            0xf4f4f7
        } else {
            self.pal.text
        };
        let dim_col = if on_dark_media {
            0xffffffb8
        } else {
            (self.pal.dim << 8) | 0xff
        };
        let dim_hex = if on_dark_media {
            0xd0d0d8
        } else {
            self.pal.dim
        };
        let track_col = if on_dark_media {
            0xffffff32
        } else {
            self.pal.track
        };
        let prog_col = if on_dark_media {
            0xffffffe8
        } else {
            self.pal.prog
        };
        let hover_col = if on_dark_media {
            0xffffff26
        } else {
            self.pal.ctl
        };

        let Some(row) = self.current_row().cloned() else {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(self.pal.dim))
                .child(self.tr("Nothing is playing"));
        };
        let pos = if row.playing {
            (row.position + self.row_at.elapsed().as_secs_f64()).min(if row.duration > 0.0 {
                row.duration
            } else {
                f64::MAX
            })
        } else {
            row.position
        };
        let dur = row.duration;
        let shown_frac = self.drag_seek.unwrap_or_else(|| media::progress(pos, dur));
        let shown_pos = if self.drag_seek.is_some() {
            shown_frac as f64 * dur
        } else {
            pos
        };
        let seek_fill_col = if self.settings.rusty_theme {
            (self.accent() << 8) | 0xf2
        } else {
            row.accent.map(|c| (c << 8) | 0xf2).unwrap_or(prog_col)
        };
        let app = row.app.clone();
        let activate_app = app.clone();
        let waiting_cover = self.change.is_some_and(|c| c.waiting_cover(now));
        let cover_turn = self.change.and_then(|c| c.cover_turn(now));
        let active_cover_raw = match cover_turn {
            Some((_, true)) => self.leaving_cover.as_ref().or(row.cover.as_ref()),
            Some((_, false)) => row.cover.as_ref().or(self.leaving_cover.as_ref()),
            None => row
                .cover
                .as_ref()
                .or_else(|| if waiting_cover { self.leaving_cover.as_ref() } else { None }),
        };
        let cover = active_cover_raw
            .and_then(|r| self.imgs.get(&(Arc::as_ptr(r) as usize)))
            .map(|(_, i)| i.clone());
        let icon = self.pic(&row.icon);
        let ctl = |id: &'static str,
                   glyph: u8,
                   sz: f32,
                   cmd: fn(String) -> Cmd,
                   a: String,
                   cx: &mut Context<Self>| {
            div()
                .id(id)
                .size(px(sz * 1.9 * k))
                .rounded(px(9.0 * k))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(rgba(hover_col)))
                .child(Self::transport_glyph(glyph, sz * k, text_col))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.transport(cmd(a.clone()), cx);
                    cx.stop_propagation();
                }))
        };
        let (seek_b, seek_b2, seek_b3, seek_b4) = (
            self.seek_b.clone(),
            self.seek_b.clone(),
            self.seek_b.clone(),
            self.seek_b.clone(),
        );
        let (vol_b, vol_b2) = (self.vol_b.clone(), self.vol_b.clone());
        let vol = if self.muted && self.drag_vol.is_none() {
            0.0
        } else {
            self.drag_vol.unwrap_or(self.volume)
        };
        let (seek_app, seek_app2) = (app.clone(), app.clone());
        let vol_icon = if vol <= 0.01 || self.muted {
            IconName::VolumeX.path()
        } else if vol < 0.5 {
            IconName::Volume1.path()
        } else {
            IconName::Volume2.path()
        };

        // Cover grow/brighten on play/pause + horizontal card flip on song change.
        let play_v = self.play_anim.value(now).clamp(0.0, 1.0) as f32;
        let base_sz = (54.0 + 8.0 * play_v) * k;
        // Widescreen art (video thumbnails are 16:9) gets a cinema card instead of a square crop.
        let cover_ar = active_cover_raw.map(|r| r.w as f32 / r.h.max(1) as f32).unwrap_or(1.0);
        let (rest_w, rest_h) = if cover_ar > 1.3 {
            let ar = cover_ar.clamp(1.0, 2.0);
            (base_sz * 0.9 * ar, base_sz * 0.9)
        } else {
            (base_sz, base_sz)
        };
        let dim = ((1.0 - play_v) * 0.28).clamp(0.0, 0.72);
        let dim_hex_a = (dim * 255.0).round() as u32;

        // While the song changes the cover turns in perspective: GPUI has no 3D, so each frame is drawn here.
        if let Some(old) = self.flip_img.borrow_mut().take() {
            let _ = window.drop_image(old);
        }
        let sf = window.scale_factor();
        let flipped = cover_turn.zip(active_cover_raw).and_then(|((angle, _), raw)| {
            let (cw, ch) = ((rest_w * sf).round() as u32, (rest_h * sf).round() as u32);
            let mut f = flip::frame(&raw.bgra, raw.w, raw.h, cw, ch, 11.0 * k * sf, angle)?;
            for px4 in f.px.chunks_exact_mut(4) {
                for v in &mut px4[..3] {
                    *v = (*v as f32 * (1.0 - dim)) as u8;
                }
            }
            let (w, h) = (f.w, f.h);
            let buf = image::RgbaImage::from_raw(w, h, f.px)?;
            Some((Arc::new(RenderImage::new(vec![image::Frame::new(buf)])), w as f32 / sf, h as f32 / sf))
        });

        let show_corner_badge = flipped.is_some() || cover.is_some();
        let cover_card = if let Some((frame, w, h)) = flipped {
            *self.flip_img.borrow_mut() = Some(frame.clone());
            div()
                .w(px(rest_w))
                .h(px(rest_h))
                .relative()
                .child(
                    img(frame)
                        .absolute()
                        .left(px((rest_w - w) / 2.0))
                        .top(px((rest_h - h) / 2.0))
                        .w(px(w))
                        .h(px(h))
                        .object_fit(ObjectFit::Fill),
                )
        } else {
            div()
                .w(px(rest_w))
                .h(px(rest_h))
                .relative()
                .rounded(px(11.0 * k))
                .overflow_hidden()
                .child(match cover.clone() {
                    Some(c) => img(c)
                        .size_full()
                        .rounded(px(11.0 * k))
                        .object_fit(ObjectFit::Cover)
                        .into_any_element(),
                    None => match icon.clone() {
                        Some(i) => div()
                            .size_full()
                            .rounded(px(11.0 * k))
                            .bg(rgba(if on_dark_media {
                                0xffffff14
                            } else {
                                self.pal.card
                            }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .p(px(10.0 * k))
                            .child(
                                img(i)
                                    .size_full()
                                    .rounded(px(7.0 * k))
                                    .object_fit(ObjectFit::Contain),
                            )
                            .into_any_element(),
                        None => {
                            let mono = row
                                .title
                                .chars()
                                .chain(row.app.chars())
                                .find(|c| c.is_alphanumeric())
                                .map(|c| c.to_uppercase().to_string())
                                .unwrap_or_else(|| "R".to_string());
                            div()
                                .size_full()
                                .rounded(px(11.0 * k))
                                .bg(rgba(if on_dark_media {
                                    0xffffff18
                                } else {
                                    self.pal.card
                                }))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(22.0 * k))
                                .font_family(self.display_font.clone())
                                .text_color(rgba(text_col))
                                .child(mono)
                                .into_any_element()
                        }
                    },
                })
                .when(dim_hex_a > 0, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .rounded(px(11.0 * k))
                            .bg(rgba(dim_hex_a)),
                    )
                })
        };

        let cover_el = div()
            .id("cover")
            .w(px(rest_w + 6.0))
            .h(px(rest_h + 6.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .relative()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                let _ = this.media_cmd.send(Cmd::Activate(activate_app.clone()));
                cx.stop_propagation();
            }))
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(cover_card)
                    .when_some(if show_corner_badge { icon } else { None }, |d, i| {
                        d.child(
                            div()
                                .absolute()
                                .right(px(-5.0 * k))
                                .bottom(px(-5.0 * k))
                                .size(px(22.0 * k))
                                .rounded(px(7.0 * k))
                                .border_2()
                                .border_color(rgba(0x0a0a0ce8))
                                .bg(rgba(0x0a0a0ce8))
                                .child(
                                    img(i)
                                        .size_full()
                                        .rounded(px(5.0 * k))
                                        .object_fit(ObjectFit::Contain),
                                ),
                        )
                    }),
            );

        let hover_tip = self.seek_hover.filter(|_| dur > 0.0).map(|f| {
            let label = media::clock(f as f64 * dur);
            let tip_w = (label.len() as f32 * 7.0 + 12.0) * k;
            let track_w = f32::from(self.seek_b.get().size.width);
            let tip_x = if track_w > tip_w {
                (f * track_w - tip_w * 0.5).clamp(0.0, track_w - tip_w)
            } else {
                0.0
            };
            div()
                .absolute()
                .top(px(-22.0 * k))
                .left(px(tip_x))
                .w(px(tip_w))
                .flex()
                .items_center()
                .justify_center()
                .py(px(1.5 * k))
                .rounded(px(6.0 * k))
                .bg(rgba(0xfafafaf2))
                .text_color(rgb(0x111114))
                .font_family(self.mono_font.clone())
                .text_size(px(10.5 * k))
                .whitespace_nowrap()
                .child(label)
        });

        let open_music = self.island.mode() == Mode::Open && self.island.tab() == Tab::Music;
        let turn = self.change.map(|c| c.text(now));
        let (title_str, artist_str) = match turn {
            Some(t) if t.old => self.leaving.clone(),
            _ => self.track_text().unwrap_or_default(),
        };
        let text_alpha = turn.map_or(1.0, |t| t.alpha);
        let text_y = turn.map_or(0.0, |t| t.offset * track_change::SHIFT * 16.5 * k);
        let seek_h = if self.seek_hover.is_some() || self.drag_seek.is_some() { 5.5 * k } else { 4.0 * k };

        div()
            .flex_1()
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(14.0 * k))
                    .child(cover_el)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .gap(px(1.0 * k))
                            // room for the text to travel without being cut off
                            .py(px(10.0 * k))
                            .child(
                                div()
                                    .relative()
                                    .top(px(text_y))
                                    .opacity(text_alpha)
                                    .child(self.scroll_text(
                                        "m-title".into(),
                                        title_str,
                                        16.5,
                                        true,
                                        text_col,
                                        &self.active_font(),
                                        false,
                                        open_music,
                                        false,
                                        window,
                                        cx,
                                    )),
                            )
                            .child(
                                div()
                                    .relative()
                                    .top(px(text_y))
                                    .opacity(text_alpha)
                                    .truncate()
                                    .font_family(self.active_font())
                                    .text_size(px(13.0 * k))
                                    .text_color(rgba(dim_col))
                                    .child(artist_str),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.0 * k))
                            .child(ctl("prev", 0, 15.0, Cmd::Previous, app.clone(), cx))
                            .child(ctl("toggle", if row.playing { 2 } else { 1 }, 20.0, Cmd::Toggle, app.clone(), cx))
                            .child(ctl("next", 3, 15.0, Cmd::Next, app.clone(), cx)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.0 * k))
                    .child(
                        div()
                            .id("seek")
                            .h(px(18.0 * k))
                            .w_full()
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .relative()
                            .child(self.seekbar_canvas(
                                seek_b,
                                self.settings.progress_style,
                                shown_frac,
                                row.playing,
                                play_v,
                                now,
                                seek_h,
                                self.seek_hover.is_some() || self.drag_seek.is_some(),
                                seek_fill_col,
                                track_col,
                                row.title.clone(),
                                row.artist.clone(),
                                row.duration,
                            ))
                            .children(hover_tip)
                            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                                if !*inside && this.seek_hover.is_some() {
                                    this.seek_hover = None;
                                    cx.notify();
                                }
                            }))
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                let f = seek_frac_for_style(&seek_b2.get(), ev.position.x, this.settings.progress_style, this.layout.scale);
                                this.drag_seek = Some(f);
                                cx.stop_propagation();
                                cx.notify();
                            }))
                            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                                let f = seek_frac_for_style(&seek_b3.get(), ev.position.x, this.settings.progress_style, this.layout.scale);
                                this.seek_hover = Some(f);
                                if this.drag_seek.is_some() {
                                    if ev.pressed_button == Some(MouseButton::Left) {
                                        this.drag_seek = Some(f);
                                    } else {
                                        this.commit_seek(&seek_app);
                                    }
                                }
                                cx.notify();
                            }))
                            .on_mouse_up(MouseButton::Left, cx.listener(move |this, ev: &MouseUpEvent, _, cx| {
                                if this.drag_seek.is_some() {
                                    this.drag_seek = Some(seek_frac_for_style(&seek_b4.get(), ev.position.x, this.settings.progress_style, this.layout.scale));
                                    this.commit_seek(&seek_app2);
                                }
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .font_family(self.mono_font.clone())
                            .text_size(px(11.0 * k))
                            .text_color(rgba(dim_col))
                            .child(div().w(px(44.0 * k)).child(media::clock(shown_pos)))
                            .child({
                                let back_app = row.app.clone();
                                let fwd_app = row.app.clone();
                                let shuf_app = row.app.clone();
                                let rep_app = row.app.clone();
                                let can_shuffle = row.can_shuffle;
                                let shuffle_on = row.shuffle;
                                let can_repeat = row.can_repeat;
                                let repeat_mode = row.repeat;
                                let active_hex = if self.settings.rusty_theme {
                                    self.accent()
                                } else {
                                    row.accent.unwrap_or(self.accent())
                                };
                                let pct_left = if can_repeat { 136.0 * k } else { 112.0 * k };
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .child(
                                        div()
                                            .id("seek-back-5")
                                            .flex_1()
                                            .h(px(20.0 * k))
                                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                                let now_t = Instant::now();
                                                let is_dbl = ev.click_count >= 2
                                                    || this.last_seek_tap.is_some_and(|(fwd, at)| !fwd && now_t.duration_since(at) <= Duration::from_millis(450));
                                                this.last_seek_tap = Some((false, now_t));
                                                if is_dbl {
                                                    this.seek_by(&back_app, -5.0);
                                                    cx.stop_propagation();
                                                    cx.notify();
                                                }
                                            })),
                                    )
                                    .when(can_shuffle, |d| {
                                        d.child(
                                            div()
                                                .id("shuffle-btn")
                                                .size(px(20.0 * k))
                                                .mr(px(4.0 * k))
                                                .rounded(px(6.0 * k))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(rgba(hover_col)))
                                                .child(Self::icon(
                                                    "icons/shuffle.svg",
                                                    12.0 * k,
                                                    if shuffle_on { active_hex } else { dim_hex },
                                                ))
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let next = !shuffle_on;
                                                    if let Some(r) = this.rows.iter_mut().find(|r| r.app == shuf_app) {
                                                        r.shuffle = next;
                                                    }
                                                    let _ = this.media_cmd.send(Cmd::Shuffle(shuf_app.clone(), next));
                                                    cx.stop_propagation();
                                                    cx.notify();
                                                })),
                                        )
                                    })
                                    .child(
                                        div()
                                            .relative()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(5.0 * k))
                                            .child(
                                                div()
                                                    .id("mute-btn")
                                                    .cursor_pointer()
                                                    .child(Self::icon(vol_icon, 13.0 * k, dim_hex))
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.muted = !this.muted;
                                                        let _ = this.media_cmd.send(Cmd::Mute(this.muted));
                                                        cx.stop_propagation();
                                                        cx.notify();
                                                    })),
                                            )
                                            .child(
                                                div()
                                                    .id("vol")
                                                    .h(px(18.0 * k))
                                                    .w(px(88.0 * k))
                                                    .flex()
                                                    .items_center()
                                                    .cursor_pointer()
                                                    .relative()
                                                    .child(canvas(move |b, _, _| vol_b.set(b), |_, _, _, _| {}).absolute().size_full())
                                                    .child(
                                                        div()
                                                            .h(px(3.5 * k))
                                                            .w_full()
                                                            .rounded_full()
                                                            .bg(rgba(track_col))
                                                            .child(div().h_full().w(relative(vol)).rounded_full().bg(rgba(prog_col))),
                                                    )
                                                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                                        this.muted = false;
                                                        this.set_vol(&vol_b2.get(), ev.position.x);
                                                        cx.stop_propagation();
                                                        cx.notify();
                                                    }))
                                                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                                                        if this.drag_vol.is_some() && ev.pressed_button == Some(MouseButton::Left) {
                                                            let b = this.vol_b.get();
                                                            this.set_vol(&b, ev.position.x);
                                                            cx.notify();
                                                        } else if this.drag_vol.is_some() {
                                                            this.drag_vol = None;
                                                            cx.notify();
                                                        }
                                                    }))
                                                    .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| {
                                                        this.drag_vol = None;
                                                        cx.notify();
                                                    }))
                                                    // Released outside the thin bar: without this the drag never ended and the slider froze.
                                                    .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| {
                                                        this.drag_vol = None;
                                                        cx.notify();
                                                    })),
                                            )
                                            .when(self.drag_vol.is_some(), |d| {
                                                d.child(
                                                    div()
                                                        .absolute()
                                                        .left(px(pct_left))
                                                        .top_0()
                                                        .h_full()
                                                        .flex()
                                                        .items_center()
                                                        .font_family(self.mono_font.clone())
                                                        .text_size(px(10.5 * k))
                                                        .child(format!("{}%", (vol * 100.0).round() as i32)),
                                                )
                                            }),
                                    )
                                    .when(can_repeat, |d| {
                                        let rep_icon = if repeat_mode == win::media::RepeatMode::One {
                                            "icons/repeat-1.svg"
                                        } else {
                                            "icons/repeat.svg"
                                        };
                                        let rep_on = repeat_mode != win::media::RepeatMode::Off;
                                        d.child(
                                            div()
                                                .id("repeat-btn")
                                                .size(px(20.0 * k))
                                                .ml(px(4.0 * k))
                                                .rounded(px(6.0 * k))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(rgba(hover_col)))
                                                .child(Self::icon(
                                                    rep_icon,
                                                    12.0 * k,
                                                    if rep_on { active_hex } else { dim_hex },
                                                ))
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let next = match repeat_mode {
                                                        win::media::RepeatMode::Off => win::media::RepeatMode::All,
                                                        win::media::RepeatMode::All => win::media::RepeatMode::One,
                                                        win::media::RepeatMode::One => win::media::RepeatMode::Off,
                                                    };
                                                    if let Some(r) = this.rows.iter_mut().find(|r| r.app == rep_app) {
                                                        r.repeat = next;
                                                    }
                                                    let _ = this.media_cmd.send(Cmd::Repeat(rep_app.clone(), next));
                                                    cx.stop_propagation();
                                                    cx.notify();
                                                })),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id("seek-fwd-5")
                                            .flex_1()
                                            .h(px(20.0 * k))
                                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                                let now_t = Instant::now();
                                                let is_dbl = ev.click_count >= 2
                                                    || this.last_seek_tap.is_some_and(|(fwd, at)| fwd && now_t.duration_since(at) <= Duration::from_millis(450));
                                                this.last_seek_tap = Some((true, now_t));
                                                if is_dbl {
                                                    this.seek_by(&fwd_app, 5.0);
                                                    cx.stop_propagation();
                                                    cx.notify();
                                                }
                                            })),
                                    )
                            })
                            .child(div().w(px(44.0 * k)).flex().justify_end().child(format!("-{}", media::clock((dur - shown_pos).max(0.0))))),
                    ),
            )
    }

    fn commit_seek(&mut self, app: &str) {
        let Some(f) = self.drag_seek.take() else {
            return;
        };
        let Some(r) = self.rows.iter_mut().find(|r| r.app == app) else {
            return;
        };
        if r.duration <= 0.0 {
            return;
        }
        let secs = f as f64 * r.duration;
        r.position = secs;
        self.row_at = Instant::now();
        self.shown
            .insert(app.to_string(), (r.title.clone(), secs, Instant::now()));
        self.seek_hold.insert(app.to_string(), Instant::now());
        let _ = self.media_cmd.send(Cmd::Seek(app.to_string(), secs));
    }

    fn seek_by(&mut self, app: &str, delta_secs: f64) {
        let elapsed = self.row_at.elapsed().as_secs_f64();
        for r in &mut self.rows {
            if r.playing {
                r.position += elapsed;
                if r.duration > 0.0 {
                    r.position = r.position.min(r.duration);
                }
            }
        }
        self.row_at = Instant::now();
        let Some(r) = self.rows.iter_mut().find(|r| r.app == app) else {
            return;
        };
        if r.duration <= 0.0 {
            return;
        }
        let secs = (r.position + delta_secs).clamp(0.0, r.duration);
        r.position = secs;
        self.shown.insert(app.to_string(), (r.title.clone(), secs, self.row_at));
        self.seek_hold.insert(app.to_string(), self.row_at);
        let _ = self.media_cmd.send(Cmd::Seek(app.to_string(), secs));
    }

    fn set_vol(&mut self, b: &Bounds<Pixels>, x: Pixels) {
        let w = f32::from(b.size.width).max(1.0);
        let v = ((f32::from(x) - f32::from(b.origin.x)) / w).clamp(0.0, 1.0);
        self.drag_vol = Some(v);
        self.volume = v;
        let _ = self.media_cmd.send(Cmd::Volume(v));
    }

    /// Tells every monitor's island that a countdown ended, as a notification of the island's own.
    fn post_timer_done(&self, focus: bool) {
        let (timer, app, title, source) = if focus {
            (&self.focus_timer, self.tr("Focus"), self.tr("Focus done"), FOCUS_SOURCE)
        } else {
            (&self.timer, self.tr("Timer"), self.tr("Timer done"), TIMER_SOURCE)
        };
        let length = island_core::timer::format_countdown(timer.selected_secs() as f64, false);
        let notif = Notif {
            id: own_id(),
            aumid: source.to_string(),
            app: app.to_string(),
            title: title.to_string(),
            body: format!("{} ({length})", self.tr("Time's up!")),
            at: win::unix_now(),
        };
        let _ = self.tx.send(win::Event::Toast { notif, icon: None, peek: true, silent: true });
    }

    fn open_notif(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        // The island's own: show the countdown it came from instead of launching an app.
        if is_own(id) {
            let focus = self.feed.get(id).is_some_and(|n| n.aumid == FOCUS_SOURCE);
            let view = if focus { TimerView::Focus } else { TimerView::Timer };
            self.feed.remove(id);
            if focus {
                self.focus_timer.dismiss();
            } else {
                self.timer.dismiss();
            }
            self.timer_done_until = 0.0;
            self.pending_default_tab = false;
            self.edit(window, cx, |s| s.timer_view = view);
            self.island.select_tab(Tab::Timer);
            self.island.click(self.now());
            self.was_open = true;
            cx.notify();
            return;
        }
        if let Some(n) = self.feed.get(id).cloned() {
            let _ = self.toast_cmd.send(win::toasts::ToastCmd::Activate { id, aumid: n.aumid, app: n.app });
        }
        self.feed.remove(id);
        self.toast_icons.remove(&id);
        self.prune_imgs();
        let now = self.now();
        self.island.close();
        self.open.retarget(now, 0.0, Spring::CLOSE);
        self.peek.retarget(now, 0.0, Spring::SNAP);
        cx.notify();
    }

    fn dismiss_notif(&mut self, id: u32, cx: &mut Context<Self>) {
        if !is_own(id) {
            let _ = self.toast_cmd.send(win::toasts::ToastCmd::Dismiss(id));
        }
        self.feed.remove(id);
        self.toast_icons.remove(&id);
        self.prune_imgs();
        if self.island.mode() == Mode::Peek {
            let now = self.now();
            self.island.close();
            self.peek.retarget(now, 0.0, Spring::SNAP);
        }
        cx.notify();
    }

    /// Empties the list (#28): each listed notification leaves Windows' notification center too, as with its own X.
    fn clear_notifs(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<u32> = self.feed.items().map(|n| n.id).collect();
        for id in ids {
            self.dismiss_notif(id, cx);
        }
    }

    fn notif_card(&self, window: &mut Window, n: &island_core::notifications::Notif, compact: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let id = n.id;
        let initial = n
            .app
            .chars()
            .next()
            .unwrap_or('!')
            .to_uppercase()
            .to_string();
        let now = unix_now();
        div()
            .id(("notif", id as usize))
            .w_full()
            .when(compact, |d| d.h_full())
            .flex()
            .flex_row()
            .gap(px(9.0 * k))
            .p(px(7.0 * k))
            .rounded_xl()
            .cursor_pointer()
            .bg(rgba(p.card))
            .hover(move |s| s.bg(rgba(p.hover)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_notif(id, window, cx);
                cx.stop_propagation();
            }))
            .child(match self.toast_icons.get(&id).and_then(|r| self.pic(&Some(r.clone()))) {
                Some(i) => div().size(px(30.0 * k)).flex_none().child(img(i).size_full().rounded(px(7.0 * k)).object_fit(ObjectFit::Contain)).into_any_element(),
                None => div()
                    .size(px(32.0 * k))
                    .flex_none()
                    .rounded(px(9.0 * k))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(if self.settings.rusty_theme { self.accent() } else { 0xf2a20c }))
                    .text_color(rgb(self.badge_fg()))
                    .text_size(px(15.0 * k))
                    .child(initial)
                    .into_any_element(),
            })
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .child(self.scroll_text(
                        format!("nt-{id}"),
                        n.title.clone().into(),
                        12.5,
                        true,
                        p.text,
                        &self.active_font(),
                        false,
                        !compact,
                        true,
                        window,
                        cx,
                    ))
                    .child(
                        div()
                            .text_color(rgb(p.dim))
                            .text_size(px(11.5 * k))
                            .line_clamp(if compact { 1 } else { 2 })
                            .child(n.body.clone()),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_end()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(10.5 * k))
                            .text_color(rgb(p.dim))
                            .child(self.ago_text(now, n.at)),
                    )
                    .child(
                        div()
                            .id(("dismiss", id as usize))
                            .cursor_pointer()
                            .child(Self::icon("icons/x.svg", 11.0 * k, p.dim))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.dismiss_notif(id, cx);
                                cx.stop_propagation();
                            })),
                    ),
            )
    }

    /// A vertically scrolling list that fills the space it is given, with a thin scrollbar thumb on its right while it overflows.
    fn scrolled(&self, id: &'static str, handle: &ScrollHandle, inner: Div) -> Div {
        let k = self.layout.scale;
        let max = f32::from(handle.max_offset().y);
        let view = f32::from(handle.bounds().size.height);
        let thumb = (max > 1.0 && view > 1.0).then(|| {
            let min_th = (18.0 * k).min(view);
            let th = (view * view / (view + max)).clamp(min_th, view);
            let at = (-f32::from(handle.offset().y) / max).clamp(0.0, 1.0) * (view - th).max(0.0);
            div().absolute().right(px(0.0)).top(px(at)).w(px(3.0 * k)).h(px(th)).rounded_full().bg(rgba(self.pal.sep))
        });
        div()
            .relative()
            .flex_1()
            .min_h(px(0.0))
            .child(inner.id(id).track_scroll(handle).overflow_y_scroll().absolute().top_0().left_0().right_0().bottom_0().pr(px(6.0 * k)))
            .children(thumb)
    }

    fn notifications_body(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let mut col = div().flex().flex_col().gap(px(6.0 * k));
        for n in self.feed.items() {
            col = col.child(self.notif_card(window, n, false, cx));
        }
        if self.feed.is_empty() {
            let msg = if self.toast_access == Some(false) {
                self.tr("Windows has not allowed notification access. Settings > Privacy & security > Notifications")
            } else {
                self.tr("No notifications")
            };
            col = col.child(
                div()
                    .p(px(8.0 * k))
                    .text_color(rgb(self.pal.dim))
                    .text_size(px(12.0 * k))
                    .child(msg),
            );
        }
        let list = self.scrolled("notif-list", &self.notif_scroll, col);
        let popups_off = !self.settings.notification_popups;
        let p = self.pal;
        let header = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(if self.feed.is_empty() {
                div().into_any_element()
            } else {
                self.chip_c("notif-clear", self.tr("Clear all"), false, cx, |t, _, cx| t.clear_notifs(cx))
                    .into_any_element()
            })
            .child(
                div()
                    .id("notif-popups")
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0 * k))
                    .px(px(6.0 * k))
                    .py(px(2.5 * k))
                    .rounded_md()
                    .cursor_pointer()
                    .bg(rgba(if popups_off { p.chip_on_bg } else { p.chip_off_bg }))
                    .text_color(rgb(if popups_off { p.chip_on_text } else { p.text }))
                    .text_size(px(10.5 * k))
                    .child(Self::icon(
                        if popups_off { "icons/bell-off.svg" } else { "icons/bell.svg" },
                        10.5 * k,
                        if popups_off { p.chip_on_text } else { p.text },
                    ))
                    .child(if popups_off { self.tr("Popups off") } else { self.tr("Popups") })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.edit(window, cx, |s| s.notification_popups = !s.notification_popups);
                        cx.stop_propagation();
                    })),
            );
        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .gap(px(4.0 * k))
            .child(header)
            .child(list)
            .into_any_element()
    }

    fn chip(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        on: bool,
        cx: &mut Context<Self>,
        f: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        div()
            .id(id)
            .flex_none()
            .px(px(8.0 * k))
            .py(px(3.0 * k))
            .rounded_lg()
            .cursor_pointer()
            .bg(rgba(if on { p.chip_on_bg } else { p.chip_off_bg }))
            .text_color(rgb(if on { p.chip_on_text } else { p.text }))
            .text_size(px(11.0 * k))
            .child(label.into())
            .on_click(cx.listener(move |this, _, window, cx| f(this, window, cx)))
    }

    /// Same as `chip` but tighter, for rows that must stay on one line.
    fn chip_c(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        on: bool,
        cx: &mut Context<Self>,
        f: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        div()
            .id(id)
            .flex_none()
            .px(px(6.0 * k))
            .py(px(2.5 * k))
            .rounded_md()
            .cursor_pointer()
            .bg(rgba(if on { p.chip_on_bg } else { p.chip_off_bg }))
            .text_color(rgb(if on { p.chip_on_text } else { p.text }))
            .text_size(px(10.5 * k))
            .child(label.into())
            .on_click(cx.listener(move |this, _, window, cx| f(this, window, cx)))
    }

    /// One rectangular clipboard card for the Cards layout (three per row, like NotchPixel): the
    /// picture fills the card, text is clamped to a few lines, and a footer holds the age plus the
    /// pin/delete buttons.
    fn clip_card(
        &self,
        e: &ClipEntry,
        w: f32,
        h: f32,
        now: u64,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let id = e.id;
        let text = e.text.clone();
        let pinned = e.pinned;
        let img_meta = e.image;
        let files = e.files.clone();
        let is_files = !files.is_empty();
        let thumb = img_meta
            .and_then(|m| self.clip_images.get(&m.hash))
            .and_then(|(_, raw)| self.pic(&Some(raw.clone())));
        let copy_png = img_meta
            .and_then(|m| self.clip_images.get(&m.hash))
            .map(|(png, _)| png.clone());
        let file_thumb = if is_files {
            self.clip_file_thumbs
                .get(&id)
                .and_then(|(raw, prev)| self.pic(&Some(raw.clone())).map(|img| (img, *prev)))
        } else {
            None
        };
        let file_badge = if is_files {
            if files.len() > 1 {
                Some(format!("{} FILES", files.len()))
            } else {
                let path = std::path::Path::new(&files[0]);
                if path.is_dir() {
                    Some("DIR".to_string())
                } else {
                    path.extension()
                        .and_then(|s| s.to_str())
                        .map(|s| s.to_ascii_uppercase())
                        .filter(|s| !s.is_empty() && s.len() <= 6)
                }
            }
        } else {
            None
        };
        let is_gif = img_meta.is_some_and(|m| m.gif);
        let dims = if let Some(m) = img_meta {
            Some(if m.gif {
                format!("GIF {}×{}", m.width, m.height)
            } else {
                self.trf("Image {}×{}", &[Arg::Pos(&m.width.to_string()), Arg::Pos(&m.height.to_string())])
            })
        } else if is_files && file_thumb.as_ref().is_some_and(|(_, prev)| *prev) {
            Some(text.clone())
        } else {
            None
        };
        let footer_h = 14.0 * k;
        let body_h = (h - 10.0 * k - 3.0 * k - footer_h).max(24.0 * k);
        let badge_el = |label: String| {
            div()
                .absolute()
                .top(px(3.0 * k))
                .left(px(3.0 * k))
                .px(px(4.0 * k))
                .py(px(1.0 * k))
                .rounded(px(3.0 * k))
                .bg(rgba(0x0000_00b8))
                .text_size(px(8.0 * k))
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(0xffff_ff))
                .child(label)
        };
        let body_el = if img_meta.is_some() {
            div()
                .relative()
                .flex_none()
                .w_full()
                .h(px(body_h))
                .overflow_hidden()
                .rounded(px(5.0 * k))
                .child(match thumb {
                    Some(t) => img(t)
                        .w_full()
                        .h(px(body_h))
                        .rounded(px(5.0 * k))
                        .object_fit(ObjectFit::Cover)
                        .into_any_element(),
                    None => div()
                        .size_full()
                        .rounded(px(5.0 * k))
                        .bg(rgba(p.search))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Self::icon("icons/image.svg", 14.0 * k, p.dim))
                        .into_any_element(),
                })
                .when(is_gif, |d| d.child(badge_el("GIF".to_string())))
                .into_any_element()
        } else if is_files {
            match file_thumb {
                Some((t, true)) => div()
                    .relative()
                    .flex_none()
                    .w_full()
                    .h(px(body_h))
                    .overflow_hidden()
                    .rounded(px(5.0 * k))
                    .child(
                        img(t)
                            .w_full()
                            .h(px(body_h))
                            .rounded(px(5.0 * k))
                            .object_fit(ObjectFit::Cover),
                    )
                    .when_some(file_badge.clone(), |d, b| d.child(badge_el(b)))
                    .into_any_element(),
                other_icon => div()
                    .relative()
                    .flex_none()
                    .w_full()
                    .h(px(body_h))
                    .overflow_hidden()
                    .rounded(px(5.0 * k))
                    .bg(rgba(p.search))
                    .px(px(5.0 * k))
                    .py(px(4.0 * k))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(3.0 * k))
                    .child(match other_icon {
                        Some((ic, false)) => img(ic)
                            .size(px(24.0 * k))
                            .object_fit(ObjectFit::Contain)
                            .into_any_element(),
                        _ => Self::icon("icons/inbox.svg", 18.0 * k, p.dim).into_any_element(),
                    })
                    .child(
                        div()
                            .w_full()
                            .line_clamp(2)
                            .text_center()
                            .text_size(px(9.5 * k))
                            .line_height(px(12.0 * k))
                            .text_color(rgb(p.text))
                            .child(text.clone()),
                    )
                    .when_some(file_badge.clone(), |d, b| d.child(badge_el(b)))
                    .into_any_element(),
            }
        } else {
            div()
                .flex_none()
                .w_full()
                .min_w(px(0.0))
                .h(px(body_h))
                .overflow_hidden()
                .child(
                    div()
                        .w_full()
                        .line_clamp(4)
                        .text_size(px(10.5 * k))
                        .line_height(px(14.5 * k))
                        .text_color(rgb(p.text))
                        .child(preview(&text, 140)),
                )
                .into_any_element()
        };
        div()
            .id(("clip", id as usize))
            .flex_none()
            .w(px(w))
            .h(px(h))
            .overflow_hidden()
            .p(px(5.0 * k))
            .flex()
            .flex_col()
            .gap(px(3.0 * k))
            .rounded_lg()
            .bg(rgba(p.card))
            .cursor_pointer()
            .hover(|s| s.bg(rgba(p.hover)))
            .child(body_el)
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .h(px(footer_h))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.0 * k))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(8.5 * k))
                            .text_color(rgb(p.dim))
                            .child(match dims {
                                Some(d) => format!("{d} · {}", self.ago_text(now, e.at)),
                                None => self.ago_text(now, e.at),
                            }),
                    )
                    .child(
                        div()
                            .id(("pin", id as usize))
                            .p(px(1.0 * k))
                            .child(Self::icon(
                                if pinned { "icons/pin.svg" } else { "icons/pin-off.svg" },
                                10.0 * k,
                                if pinned { self.accent() } else { p.dim },
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.history.toggle_pin(id);
                                let pinned = this.history.get(id).map(|e| e.pinned).unwrap_or(false);
                                this.sync_history(Event::HistoryPin { id, pinned });
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id(("del-clip", id as usize))
                            .p(px(1.0 * k))
                            .child(Self::icon("icons/x.svg", 9.0 * k, p.dim))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.history.remove(id);
                                this.prune_clip_images();
                                this.sync_history(Event::HistoryRemove { id });
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    ),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.searching {
                    this.end_search();
                }
                let ok = if !files.is_empty() {
                    let paths: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
                    win::clipboard::set_files(&paths)
                } else if let Some(png) = &copy_png {
                    win::clipboard::set_image(png)
                } else if img_meta.is_none() {
                    win::clipboard::set_text(&text)
                } else {
                    false
                };
                if ok {
                    win::clipboard::paste_into_foreground();
                }
                cx.stop_propagation();
            }))
    }

    fn clipboard_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let entries = self.clip_entries();
        let now = unix_now();
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(5.0 * k))
                    .child(self.chip(
                        "all",
                        self.tr("All"),
                        self.clip_view == ClipView::All,
                        cx,
                        |t, _, cx| {
                            t.clip_view = ClipView::All;
                            cx.notify();
                        },
                    ))
                    .child(self.chip(
                        "snippets",
                        self.tr("Pinned"),
                        self.clip_view == ClipView::Snippets,
                        cx,
                        |t, _, cx| {
                            t.clip_view = ClipView::Snippets;
                            cx.notify();
                        },
                    ))
                    .child(div().w(px(6.0 * k)))
                    .child(self.chip_c(
                        "cl-list",
                        self.tr("List"),
                        self.settings.clip_layout == ClipLayout::List,
                        cx,
                        |t, w, cx| t.edit(w, cx, |s| s.clip_layout = ClipLayout::List),
                    ))
                    .child(self.chip_c(
                        "cl-card",
                        self.tr("Cards"),
                        self.settings.clip_layout == ClipLayout::Card,
                        cx,
                        |t, w, cx| t.edit(w, cx, |s| s.clip_layout = ClipLayout::Card),
                    )),
            )
            .child({
                let has_unpinned = self.history.entries().iter().any(|e| !e.pinned);
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0 * k))
                    .when(has_unpinned && !self.searching, |d| {
                        d.child(self.chip_c("clip-clear", self.tr("Clear"), false, cx, |t, _, cx| {
                            t.history.clear_unpinned();
                            t.prune_clip_images();
                            t.sync_history(Event::HistoryClearUnpinned);
                            cx.stop_propagation();
                            cx.notify();
                        }))
                    })
                    .child(if self.searching {
                        div()
                            .id("search-field")
                            .track_focus(&self.focus)
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.0 * k))
                            .px(px(7.0 * k))
                            .py(px(2.5 * k))
                            .rounded_lg()
                            .bg(rgba(p.search))
                            .text_size(px(11.5 * k))
                            .text_color(rgb(p.text))
                            .child(Self::icon("icons/search.svg", 11.5 * k, p.dim))
                            .child(if self.search.is_empty() {
                                self.tr("Type to search")
                            } else {
                                format!("{}|", self.search)
                            })
                            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                                match ev.keystroke.key.as_str() {
                                    "escape" => this.end_search(),
                                    "backspace" => {
                                        this.search.pop();
                                    }
                                    _ => {
                                        if let Some(c) = &ev.keystroke.key_char {
                                            if !ev.keystroke.modifiers.control
                                                && !ev.keystroke.modifiers.alt
                                            {
                                                this.search.push_str(c);
                                            }
                                        }
                                    }
                                }
                                cx.notify();
                            }))
                            .into_any_element()
                    } else {
                        div()
                            .id("search")
                            .cursor_pointer()
                            .p(px(3.0 * k))
                            .child(Self::icon("icons/search.svg", 13.5 * k, p.dim))
                            .on_click(cx.listener(|this, _, window, cx| this.begin_search(window, cx)))
                            .into_any_element()
                    })
            });

        let card = self.settings.clip_layout == ClipLayout::Card;
        let mut list = div().flex().flex_col().gap(px(if card { 6.0 } else { 3.0 } * k));
        if card {
            // Three rectangular cards per row (the panel is 390 design px wide minus its padding).
            let card_w = ((self.layout.open.w - 40.0 * k) / 3.0).max(60.0);
            let card_h = 92.0 * k;
            let cards: Vec<&ClipEntry> = entries.iter().take(200).collect();
            for chunk in cards.chunks(3) {
                let mut row = div().flex().flex_row().gap(px(6.0 * k));
                for e in chunk {
                    row = row.child(self.clip_card(e, card_w, card_h, now, cx));
                }
                list = list.child(row);
            }
        }
        if !card {
            for e in entries.iter().take(200) {
            let (id, text, pinned, img_meta, files) = (e.id, e.text.clone(), e.pinned, e.image, e.files.clone());
            let is_files = !files.is_empty();
            let row_h = if img_meta.is_some() || is_files { 44.0 * k } else { 32.0 * k };
            let thumb = img_meta
                .and_then(|m| self.clip_images.get(&m.hash))
                .and_then(|(_, raw)| self.pic(&Some(raw.clone())));
            let copy_png = img_meta
                .and_then(|m| self.clip_images.get(&m.hash))
                .map(|(png, _)| png.clone());
            let file_thumb = if is_files {
                self.clip_file_thumbs
                    .get(&id)
                    .and_then(|(raw, prev)| self.pic(&Some(raw.clone())).map(|img| (img, *prev)))
            } else {
                None
            };
            let body_el = if let Some(meta) = img_meta {
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0 * k))
                    .child(
                        div()
                            .relative()
                            .w(px(52.0 * k))
                            .h(px(34.0 * k))
                            .flex_none()
                            .overflow_hidden()
                            .rounded(px(6.0 * k))
                            .child(match thumb {
                                Some(t) => img(t)
                                    .size_full()
                                    .rounded(px(6.0 * k))
                                    .object_fit(ObjectFit::Cover)
                                    .into_any_element(),
                                None => div()
                                    .size_full()
                                    .rounded(px(6.0 * k))
                                    .bg(rgba(p.card))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(Self::icon("icons/image.svg", 14.0 * k, p.dim))
                                    .into_any_element(),
                            })
                            .when(meta.gif, |d| {
                                d.child(
                                    div()
                                        .absolute()
                                        .top(px(2.0 * k))
                                        .left(px(2.0 * k))
                                        .px(px(3.0 * k))
                                        .rounded(px(2.5 * k))
                                        .bg(rgba(0x0000_00b8))
                                        .text_size(px(7.0 * k))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0xffff_ff))
                                        .child("GIF"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.0 * k))
                                    .text_color(rgb(p.text))
                                    .child(if meta.gif {
                                        format!("GIF {}×{}", meta.width, meta.height)
                                    } else {
                                        self.trf(
                                            "Image {}×{}",
                                            &[
                                                Arg::Pos(&meta.width.to_string()),
                                                Arg::Pos(&meta.height.to_string()),
                                            ],
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5 * k))
                                    .text_color(rgb(p.dim))
                                    .child(self.ago_text(now, e.at)),
                            ),
                    )
                    .into_any_element()
            } else if is_files {
                let badge = if files.len() > 1 {
                    Some(format!("×{}", files.len()))
                } else {
                    let path = std::path::Path::new(&files[0]);
                    if path.is_dir() {
                        Some("DIR".to_string())
                    } else {
                        path.extension()
                            .and_then(|s| s.to_str())
                            .map(|s| s.to_ascii_uppercase())
                            .filter(|s| !s.is_empty() && s.len() <= 5)
                    }
                };
                let subtitle = if files.len() > 1 {
                    format!("{} files · {}", files.len(), self.ago_text(now, e.at))
                } else if let Some(b) = &badge {
                    format!("{b} · {}", self.ago_text(now, e.at))
                } else {
                    self.ago_text(now, e.at)
                };
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0 * k))
                    .child(match file_thumb {
                        Some((t, true)) => div()
                            .relative()
                            .w(px(52.0 * k))
                            .h(px(34.0 * k))
                            .flex_none()
                            .overflow_hidden()
                            .rounded(px(6.0 * k))
                            .child(img(t).size_full().rounded(px(6.0 * k)).object_fit(ObjectFit::Cover))
                            .when_some(badge.clone(), |d, b| {
                                d.child(
                                    div()
                                        .absolute()
                                        .top(px(2.0 * k))
                                        .left(px(2.0 * k))
                                        .px(px(3.0 * k))
                                        .rounded(px(2.5 * k))
                                        .bg(rgba(0x0000_00b8))
                                        .text_size(px(7.0 * k))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0xffff_ff))
                                        .child(b),
                                )
                            })
                            .into_any_element(),
                        other_icon => div()
                            .w(px(34.0 * k))
                            .h(px(34.0 * k))
                            .flex_none()
                            .rounded(px(6.0 * k))
                            .bg(rgba(p.card))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(match other_icon {
                                Some((ic, false)) => img(ic)
                                    .size(px(22.0 * k))
                                    .object_fit(ObjectFit::Contain)
                                    .into_any_element(),
                                _ => Self::icon("icons/inbox.svg", 14.0 * k, p.dim).into_any_element(),
                            })
                            .into_any_element(),
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.0 * k))
                                    .text_color(rgb(p.text))
                                    .child(text.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5 * k))
                                    .text_color(rgb(p.dim))
                                    .child(subtitle),
                            ),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(12.0 * k))
                    .text_color(rgb(p.text))
                    .child(preview(&text, 64))
                    .into_any_element()
            };

            list = list.child(
                div()
                    .id(("clip", id as usize))
                    .w_full()
                    .h(px(row_h))
                    .px(px(6.0 * k))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0 * k))
                    .rounded_lg()
                    .cursor_pointer()
                    .when(card, |d| d.bg(rgba(p.card)).py(px(4.0 * k)))
                    .hover(|s| s.bg(rgba(p.hover)))
                    .child(body_el)
                    .child(
                        div()
                            .id(("pin", id as usize))
                            .p(px(3.0 * k))
                            .child(Self::icon(
                                if pinned {
                                    "icons/pin.svg"
                                } else {
                                    "icons/pin-off.svg"
                                },
                                12.0 * k,
                                if pinned { self.accent() } else { p.dim },
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.history.toggle_pin(id);
                                let pinned = this.history.get(id).map(|e| e.pinned).unwrap_or(false);
                                this.sync_history(Event::HistoryPin { id, pinned });
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id(("del-clip", id as usize))
                            .p(px(3.0 * k))
                            .child(Self::icon("icons/x.svg", 11.0 * k, p.dim))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.history.remove(id);
                                this.prune_clip_images();
                                this.sync_history(Event::HistoryRemove { id });
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.searching {
                            this.end_search();
                        }
                        let ok = if !files.is_empty() {
                            let paths: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
                            win::clipboard::set_files(&paths)
                        } else if let Some(png) = &copy_png {
                            win::clipboard::set_image(png)
                        } else if img_meta.is_none() {
                            win::clipboard::set_text(&text)
                        } else {
                            false
                        };
                        if ok {
                            win::clipboard::paste_into_foreground();
                        }
                        cx.stop_propagation();
                    })),
            );
        }
        }
        if entries.is_empty() {
            let (title, hint) = match (self.clip_view, self.search.is_empty()) {
                (_, false) => (
                    self.tr("Nothing found"),
                    self.tr("No copied item matches your search."),
                ),
                (ClipView::Snippets, _) => (
                    self.tr("No pinned entries yet"),
                    self.tr("Pin the ones you keep with the pin button."),
                ),
                _ => (
                    self.tr("Copy anything"),
                    self.tr("Ctrl+C text or images, and they land here."),
                ),
            };
            list = list.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.0 * k))
                    .child(
                        div()
                            .w(px(76.0 * k))
                            .h(px(52.0 * k))
                            .flex_none()
                            .rounded_lg()
                            .border_1()
                            .border_dashed()
                            .border_color(rgba(p.sep))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Self::icon("icons/copy.svg", 18.0 * k, p.dim)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_color(rgb(p.text))
                                    .text_size(px(13.0 * k))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_color(rgb(p.dim))
                                    .text_size(px(11.5 * k))
                                    .child(hint),
                            ),
                    ),
            );
        }
        div().flex_1().min_h(px(0.0)).flex().flex_col().gap(px(6.0 * k)).child(header).child(self.scrolled("clip-list", &self.clip_scroll, list))
    }

    fn toggle(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        on: bool,
        cx: &mut Context<Self>,
        f: impl Fn(&mut Settings) + 'static,
    ) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        div()
            .id(id)
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0 * k))
            .px(px(7.0 * k))
            .py(px(2.5 * k))
            .rounded_md()
            .cursor_pointer()
            .hover(|s| s.bg(rgba(p.hover)))
            .child(
                div()
                    .size(px(9.0 * k))
                    .flex_none()
                    .rounded_full()
                    .border_1()
                    .border_color(rgba(p.toggle_border))
                    .bg(rgba(if on { 0xffa31aff } else { 0x00000000 })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(11.5 * k))
                    .text_color(rgb(p.text))
                    .child(label.into()),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.edit(window, cx, |s| f(s))))
    }

    fn settings_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        if self.filter_page {
            return self.filter_body(cx).into_any_element();
        }
        let k = self.layout.scale;
        let p = self.pal;
        let s = &self.settings;
        let sep = rgba(p.sep);
        let group_shell = |k: f32, bg: u32, border: u32| {
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .rounded_md()
                .bg(rgba(bg))
                .border_1()
                .border_color(rgba(border))
                .overflow_hidden()
        };
        let divider = |k: f32, color| {
            div().w_full().h(px(1.0)).bg(color)
        };
        let left = group_shell(k, p.chip_off_bg, p.sep)
            .child(self.toggle(
                "t-hover",
                self.tr("Open on hover"),
                s.open_on_hover,
                cx,
                |s| s.open_on_hover = !s.open_on_hover,
            ))
            .child(divider(k, sep))
            .child(self.toggle(
                "t-visibility",
                format!(
                    "{}: {}",
                    self.tr("Visibility"),
                    if s.always_hide {
                        self.tr("Always hide")
                    } else if s.always_show {
                        self.tr("Always show")
                    } else {
                        self.tr("Normal")
                    }
                ),
                s.always_hide || s.always_show,
                cx,
                |s| {
                    if s.always_hide {
                        s.always_hide = false;
                        s.always_show = true;
                    } else if s.always_show {
                        s.always_hide = false;
                        s.always_show = false;
                    } else {
                        s.always_hide = true;
                        s.always_show = false;
                    }
                },
            ))
            .child(divider(k, sep))
            .child(self.toggle(
                "t-hide",
                format!(
                    "{}: {}",
                    self.tr("Hide"),
                    match (s.hide_on_fullscreen, s.hide_on_maximized) {
                        (true, false) => self.tr("Fullscreen"),
                        (false, true) => self.tr("Maximized"),
                        (true, true) => self.tr("Both"),
                        (false, false) => self.tr("Off"),
                    }
                ),
                s.hide_on_fullscreen || s.hide_on_maximized,
                cx,
                |s| {
                    let (fs, max) = match (s.hide_on_fullscreen, s.hide_on_maximized) {
                        (true, false) => (false, true),
                        (false, true) => (true, true),
                        (true, true) => (false, false),
                        (false, false) => (true, false),
                    };
                    s.hide_on_fullscreen = fs;
                    s.hide_on_maximized = max;
                },
            ))
            .child(divider(k, sep))
            .child(self.toggle(
                "t-idle-mode",
                format!(
                    "{}: {}",
                    self.tr("Idle"),
                    match s.idle_mode {
                        IdleMode::Always => self.tr("Always"),
                        IdleMode::Music => self.tr("Music"),
                        IdleMode::Off => self.tr("Off"),
                    }
                ),
                s.idle_mode != IdleMode::Off,
                cx,
                |s| s.idle_mode = s.idle_mode.next(),
            ))
            .child(divider(k, sep))
            .child(self.toggle(
                "t-pause",
                self.tr("Pause other players"),
                s.music_pause_others,
                cx,
                |s| s.music_pause_others = !s.music_pause_others,
            ));
        let right = group_shell(k, p.chip_off_bg, p.sep)
            .child(self.toggle(
                "t-minichange",
                self.tr("Mini player on new song"),
                s.mini_on_change,
                cx,
                |s| s.mini_on_change = !s.mini_on_change,
            ))
            .child(divider(k, sep))
            .child(self.toggle(
                "t-keep",
                self.tr("Keep clipboard history"),
                s.clipboard_persist,
                cx,
                |s| s.clipboard_persist = !s.clipboard_persist,
            ))
            .child(divider(k, sep))
            .child(self.toggle(
                "t-start",
                self.tr("Start with Windows"),
                s.start_with_windows,
                cx,
                |s| s.start_with_windows = !s.start_with_windows,
            ))
            .child(divider(k, sep))
            .child(self.toggle(
                "t-close-rf",
                self.tr("Close with rustyfiles"),
                s.close_with_rustyfiles,
                cx,
                |s| s.close_with_rustyfiles = !s.close_with_rustyfiles,
            ))
            .child(divider(k, sep))
            .child({
                let display_count = sorted_displays(cx).len();
                self.toggle(
                    "t-monitor",
                    match s.monitor {
                        Monitor::Primary => self.tr("Monitor: main"),
                        Monitor::FollowPointer => self.tr("Monitor: follows pointer"),
                        Monitor::Every => self.tr("Monitor: every monitor"),
                        Monitor::Specific(n) => {
                            let ns = n.to_string();
                            self.trf("Monitor: display {n}", &[Arg::Named("n", &ns)])
                        }
                    },
                    true,
                    cx,
                    move |s| {
                        s.monitor = s.monitor.next(display_count);
                    },
                )
            });
        let mut idle_chips = div()
            .flex()
            .flex_row()
            .items_center()
            .flex_wrap()
            .gap(px(3.0 * k))
            .child(
                div()
                    .text_size(px(10.5 * k))
                    .text_color(rgb(p.dim))
                    .mr(px(2.0 * k))
                    .child(self.tr("Idle")),
            );
        for (id, label, mode) in [
            ("idle-empty", self.tr("Off"), IdleNotch::Empty),
            ("idle-batt", self.tr("Battery"), IdleNotch::Battery),
            ("idle-time", self.tr("Time"), IdleNotch::Time),
            ("idle-date", self.tr("Date"), IdleNotch::Date),
            ("idle-info", self.tr("Info"), IdleNotch::Info),
        ] {
            let selected = if mode == IdleNotch::Empty {
                s.idle_widgets.is_empty()
            } else {
                s.idle_widgets.contains(&mode)
            };
            let capped = mode != IdleNotch::Empty
                && !selected
                && (s.idle_info_active()
                    || (mode != IdleNotch::Info && s.idle_widgets.len() >= island_core::settings::MAX_IDLE_WIDGETS));
            let chip = self.chip_c(id, label, selected, cx, move |t, w, cx| {
                if !capped {
                    t.edit(w, cx, |s| s.toggle_idle_widget(mode));
                }
            });
            idle_chips = idle_chips.child(div().when(capped, |d| d.opacity(0.4).cursor_default()).child(chip));
        }
        // In the gap between Idle chips and Sound: cycles through the Music progress-bar styles.
        let vstyle_label = match s.visualizer_style {
            VisualizerStyle::Bars => self.tr("Bars"),
            VisualizerStyle::Blocks => self.tr("Blocks"),
            VisualizerStyle::Wave => self.tr("Wave"),
            VisualizerStyle::Dots => self.tr("Dots"),
            VisualizerStyle::Pulse => self.tr("Pulse"),
            VisualizerStyle::Off => self.tr("Off"),
        };
        let pstyle = s.progress_style;
        let pstyle_label = match pstyle {
            ProgressStyle::Wave => self.tr("Wave"),
            ProgressStyle::Pixels => self.tr("Pixels"),
            ProgressStyle::Comet => self.tr("Comet"),
            ProgressStyle::SongShape => self.tr("Song shape"),
            ProgressStyle::Simple => self.tr("Simple"),
            ProgressStyle::Hearts => self.tr("Hearts"),
        };
        let mut idle_controls = div()
            .flex_shrink_1()
            .min_w(px(0.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0 * k));
        idle_controls = idle_controls.child(
            div()
                .id("mini-viz-style")
                .flex_shrink_1()
                .min_w(px(0.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(3.5 * k))
                .px(px(5.5 * k))
                .py(px(2.5 * k))
                .rounded_md()
                .cursor_pointer()
                .bg(rgba(p.chip_off_bg))
                .hover(move |st| st.bg(rgba(p.hover)))
                .child(Self::viz_chip_icon(10.5 * k, p.text))
                .child(
                    div()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(10.5 * k))
                        .text_color(rgb(p.text))
                        .child(vstyle_label),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.edit(window, cx, |s| s.visualizer_style = s.visualizer_style.next());
                })),
        );
        idle_controls = idle_controls.child(
            div()
                .id("music-progress-style")
                .flex_shrink_1()
                .min_w(px(0.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0 * k))
                .px(px(6.0 * k))
                .py(px(2.5 * k))
                .rounded_md()
                .cursor_pointer()
                .bg(rgba(p.chip_off_bg))
                .hover(move |st| st.bg(rgba(p.hover)))
                .child(Self::wave_chip_icon(11.0 * k, p.text))
                .child(
                    div()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(10.5 * k))
                        .text_color(rgb(p.text))
                        .child(pstyle_label),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.edit(window, cx, |s| s.progress_style = s.progress_style.next());
                })),
        );
        let sound = s.notification_sound;
        let sound_btn = div()
            .id("notif-sound")
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0 * k))
            .px(px(6.5 * k))
            .py(px(3.0 * k))
            .rounded_md()
            .cursor_pointer()
            .bg(rgba(if sound { p.chip_on_bg } else { p.chip_off_bg }))
            .child(Self::icon("icons/bell.svg", 11.0 * k, if sound { p.chip_on_text } else { p.text }))
            .child(
                div()
                    .text_size(px(10.5 * k))
                    .text_color(rgb(if sound { p.chip_on_text } else { p.text }))
                    .child(self.tr("Sound")),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                // turning it on plays it once, so it is known before a notification arrives
                if !this.settings.notification_sound {
                    win::sound::notification();
                }
                this.edit(window, cx, |s| s.notification_sound = !s.notification_sound);
            }));
        let idle_row = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(6.0 * k))

            .child(idle_chips)
            .child(idle_controls);
        let mut backdrops = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(3.0 * k))
;
        for (id, label, b) in [
            ("bd-glass", self.tr("HyperGlass"), Backdrop::HyperGlass),
            ("bd-mica", self.tr("Mica"), Backdrop::Mica),
            ("bd-micaalt", self.tr("Mica Alt"), Backdrop::MicaAlt),
            ("bd-acrylic", self.tr("Acrylic"), Backdrop::Acrylic),
            ("bd-solid", self.tr("Solid"), Backdrop::Solid),
        ] {
            backdrops =
                backdrops.child(
                    self.chip_c(id, label, s.backdrop == b, cx, move |t, w, cx| {
                        t.edit(w, cx, |s| s.backdrop = b)
                    }),
                );
        }
        backdrops = backdrops
            .items_center()
            .child(
                div()
                    .h(px(14.0 * k))
                    .w(px(1.0))
                    .mx(px(2.0 * k))
                    .bg(rgba(p.sep)),
            )
            .child(self.chip_c(
                "style-notch",
                self.tr("Notch"),
                s.style == Style::Notch,
                cx,
                |t, w, cx| t.edit(w, cx, |s| s.style = Style::Notch),
            ))
            .child(self.chip_c(
                "style-pill",
                self.tr("Pill"),
                s.style == Style::Pill,
                cx,
                |t, w, cx| t.edit(w, cx, |s| s.style = Style::Pill),
            ));
        let mut tab_icons = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0 * k))
            .child(
                div()
                    .text_size(px(11.0 * k))
                    .text_color(rgb(p.dim))
                    .mr(px(2.0 * k))
                    .child(self.tr("Tabs")),
            );
        let accent = self.accent();
        let badge_fg = self.badge_fg();
        for tab in Settings::ALL_MAIN_TABS {
            let on = s.tab_shown(tab);
            let is_default = s.is_default_tab(tab);
            let (id, path): (&'static str, SharedString) = match tab {
                Tab::Music => ("vis-music", IconName::Music.path()),
                Tab::Calendar => ("vis-calendar", IconName::Calendar.path()),
                Tab::Timer => ("vis-timer", IconName::Timer.path()),
                Tab::Notifications => ("vis-notif", IconName::Bell.path()),
                Tab::Clipboard => ("vis-clip", IconName::Clipboard.path()),
                Tab::Shelf => ("vis-shelf", "icons/inbox.svg".into()),
                Tab::Devices => ("vis-devices", "icons/bluetooth.svg".into()),
                Tab::Settings => continue,
            };
            let bg = if is_default {
                (accent << 8) | 0xff
            } else if on {
                p.chip_on_bg
            } else {
                p.chip_off_bg
            };
            let fg = if is_default {
                badge_fg
            } else if on {
                p.chip_on_text
            } else {
                p.dim
            };
            tab_icons = tab_icons.child(
                div()
                    .id(id)
                    .relative()
                    .px(px(7.0 * k))
                    .py(px(3.5 * k))
                    .rounded_md()
                    .cursor_pointer()
                    .bg(rgba(bg))
                    .opacity(if on { 1.0 } else { 0.45 })
                    .child(Self::icon(path, 12.5 * k, fg))
                    .when(is_default, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(2.0 * k))
                                .right(px(2.0 * k))
                                .size(px(3.0 * k))
                                .rounded_full()
                                .bg(rgb(badge_fg)),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.edit(window, cx, |s| s.toggle_tab(tab));
                    })),
            );
        }
        let tabs_row = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(6.0 * k))
            .child(tab_icons)
            .child(sound_btn);
        let page = div()
            .flex()
            .flex_col()
            .gap(px(5.5 * k))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.0 * k))
                    .child(left)
                    .child(right),
            )
            .child(idle_row)
            .child(backdrops)
            .child(tabs_row)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0 * k))
                    .px(px(6.0 * k))
                    .py(px(3.0 * k))
                    .rounded_md()
                    .bg(rgba(p.chip_off_bg))
                    .border_1()
                    .border_color(rgba(p.sep))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0 * k))
                            .child(
                                div()
                                    .text_size(px(11.0 * k))
                                    .text_color(rgb(p.dim))
                                    .child(self.tr("Size")),
                            )
                            .child(self.chip("smaller", "−", false, cx, |t, w, cx| {
                                t.edit(w, cx, |s| {
                                    s.size_percent = s.size_percent.saturating_sub(10)
                                })
                            }))
                            .child(
                                div()
                                    .text_size(px(11.0 * k))
                                    .text_color(rgb(p.text))
                                    .child(format!("{} %", s.size_percent)),
                            )
                            .child(self.chip("bigger", "+", false, cx, |t, w, cx| {
                                t.edit(w, cx, |s| s.size_percent += 10)
                            })),
                    )
                    .child(self.chip(
                        "players",
                        match s.music_filter {
                            FilterMode::Off => self.tr("Players: all"),
                            FilterMode::Allow => self.trf(
                                "Players: only {}",
                                &[Arg::Pos(&s.music_apps.len().to_string())],
                            ),
                            FilterMode::Block => self.trf(
                                "Players: except {}",
                                &[Arg::Pos(&s.music_apps.len().to_string())],
                            ),
                        },
                        false,
                        cx,
                        |t, _, cx| {
                            t.filter_page = true;
                            cx.notify();
                        },
                    ))
                    .child(self.chip(
                        "quit",
                        self.tr("Quit rustyisland"),
                        false,
                        cx,
                        |_, _, cx| cx.quit(),
                    )),
            );
        self.scrolled("settings-scroll", &self.settings_scroll, page).into_any_element()
    }

    /// Settings sub-page: which media players the island shows. `music_filter` picks the mode and
    /// `music_apps` the list; edits go through `edit` so they save and re-filter immediately.
    fn filter_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let s = &self.settings;
        let mut apps = div().flex().flex_row().flex_wrap().gap(px(5.0 * k));
        for (i, name) in s.music_apps.iter().enumerate() {
            let name = name.clone();
            apps = apps.child(
                div()
                    .id(("fapp", i))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0 * k))
                    .px(px(8.0 * k))
                    .py(px(3.0 * k))
                    .rounded_lg()
                    .bg(rgba(p.chip))
                    .text_color(rgb(p.text))
                    .text_size(px(11.0 * k))
                    .child(name.clone())
                    .child(
                        div()
                            .id(("fapp-x", i))
                            .cursor_pointer()
                            .text_color(rgb(p.dim))
                            .child("×")
                            .on_click(cx.listener(move |t, _, w, cx| {
                                let name = name.clone();
                                t.edit(w, cx, |s| s.music_apps.retain(|a| a != &name));
                            })),
                    ),
            );
        }
        if s.music_apps.is_empty() {
            apps = apps.child(
                div()
                    .text_size(px(11.0 * k))
                    .text_color(rgb(p.dim))
                    .child(self.tr("No apps listed")),
            );
        }
        let mut detected = Vec::new();
        for sess in self.sessions() {
            if !detected.contains(&sess.app) && !s.music_apps.contains(&sess.app) {
                detected.push(sess.app);
            }
        }
        let mut add = div().flex().flex_row().flex_wrap().gap(px(5.0 * k));
        for (i, name) in detected.iter().enumerate() {
            let name = name.clone();
            add = add.child(self.chip(
                ("fadd", i),
                self.trf("+ {name}", &[Arg::Named("name", &name)]),
                false,
                cx,
                move |t, w, cx| {
                    t.edit(w, cx, |s| {
                        if !s.music_apps.contains(&name) {
                            s.music_apps.push(name.clone());
                        }
                    });
                },
            ));
        }
        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(8.0 * k))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0 * k))
                    .child(
                        self.chip("fback", self.tr("< Settings"), false, cx, |t, _, cx| {
                            t.filter_page = false;
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .text_size(px(13.0 * k))
                            .text_color(rgb(p.text))
                            .child(self.tr("Music players")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(5.0 * k))
                    .child(self.chip(
                        "f-off",
                        self.tr("All players"),
                        s.music_filter == FilterMode::Off,
                        cx,
                        |t, w, cx| {
                            t.edit(w, cx, |s| s.music_filter = FilterMode::Off);
                        },
                    ))
                    .child(self.chip(
                        "f-allow",
                        self.tr("Only listed"),
                        s.music_filter == FilterMode::Allow,
                        cx,
                        |t, w, cx| {
                            t.edit(w, cx, |s| s.music_filter = FilterMode::Allow);
                        },
                    ))
                    .child(self.chip(
                        "f-block",
                        self.tr("All but listed"),
                        s.music_filter == FilterMode::Block,
                        cx,
                        |t, w, cx| {
                            t.edit(w, cx, |s| s.music_filter = FilterMode::Block);
                        },
                    )),
            )
            .child(div().text_size(px(10.0 * k)).text_color(rgb(p.dim)).child(
                match s.music_filter {
                    FilterMode::Off => self.tr("Every app that reports playback is shown."),
                    FilterMode::Allow => {
                        self.tr("Only the listed apps are shown; everything else is ignored.")
                    }
                    FilterMode::Block => {
                        self.tr("The listed apps are ignored; everything else is shown.")
                    }
                },
            ))
            .child(apps)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0 * k))
                    .child(
                        div()
                            .text_size(px(10.0 * k))
                            .text_color(rgb(p.dim))
                            .child(self.tr("Add a player:")),
                    )
                    .child(if detected.is_empty() {
                        div()
                            .text_size(px(11.0 * k))
                            .text_color(rgb(p.dim))
                            .child(self.tr("No other players detected right now"))
                            .into_any_element()
                    } else {
                        add.into_any_element()
                    }),
            )
            .child(self.chip("fdone", self.tr("Done"), false, cx, |t, _, cx| {
                t.filter_page = false;
                cx.notify();
            }))
    }

    /// The whole month as a grid of days (a dot marks a day with events); a click selects the day.
    fn month_view(&self, selected: CalDate, today: CalDate, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let first = self.sysinfo.first_dow;
        let mut col = div().flex().flex_col().gap(px(1.0 * k));
        let mut head = div().flex().flex_row();
        for i in 0..7u8 {
            let name = &self.sysinfo.names.days_short[((first + i) % 7) as usize];
            let short: String = name.chars().take(2).collect();
            head = head.child(div().flex_1().flex().justify_center().text_size(px(9.0 * k)).text_color(rgb(p.dim)).child(short));
        }
        col = col.child(head);
        for (w, week) in calendar::month_grid(selected, first).into_iter().enumerate() {
            let mut row = div().flex().flex_row();
            for (i, cell) in week.into_iter().enumerate() {
                let Some(day) = cell else {
                    row = row.child(div().flex_1().h(px(18.0 * k)));
                    continue;
                };
                let is_sel = day == selected;
                let is_today = day == today;
                let has_evt = self.cal_events.iter().any(|e| e.day == day);
                row = row.child(
                    div()
                        .id(("cal-m", w * 7 + i))
                        .flex_1()
                        .h(px(18.0 * k))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .child(
                            div()
                                .relative()
                                .size(px(17.0 * k))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_family(self.mono_font.clone())
                                .text_size(px(10.5 * k))
                                .when(is_sel && is_today, |d| d.bg(rgb(self.accent())).text_color(rgb(self.badge_fg())))
                                .when(is_sel && !is_today, |d| d.bg(rgba(p.chip_on_bg)).text_color(rgb(p.chip_on_text)))
                                .when(!is_sel && is_today, |d| d.border_1().border_color(rgb(self.accent())).text_color(rgb(self.accent())))
                                .when(!is_sel && !is_today, |d| d.text_color(rgb(p.text)))
                                .child(day.day.to_string())
                                .when(has_evt, |d| {
                                    d.child(div().absolute().bottom(px(0.0)).size(px(3.0 * k)).rounded_full().bg(rgb(self.accent())))
                                }),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.cal_selected = if day == today { None } else { Some(day) };
                            cx.stop_propagation();
                            cx.notify();
                        })),
                );
            }
            col = col.child(row);
        }
        col
    }

    /// One card per device: what it is, its name, its level and a bar.
    fn devices_body(&self) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        // name, icon, what it is, level, charging
        let mut list: Vec<(SharedString, &str, SharedString, u8, bool)> = self
            .devices
            .iter()
            .map(|d| {
                let (icon, kind) = match d.kind {
                    Kind::Mouse => ("icons/mouse.svg", "Mouse"),
                    Kind::Keyboard => ("icons/keyboard.svg", "Keyboard"),
                    Kind::Headphones => ("icons/headphones.svg", "Headphones"),
                    Kind::Speaker => ("icons/speaker.svg", "Speaker"),
                    Kind::Controller => ("icons/gamepad-2.svg", "Controller"),
                    Kind::Pen => ("icons/pen.svg", "Pen"),
                    Kind::Phone => ("icons/smartphone.svg", "Phone"),
                    Kind::Other => ("icons/bluetooth.svg", "Bluetooth"),
                };
                (d.name.clone().into(), icon, self.tr(kind).to_string().into(), d.percent, false)
            })
            .collect();
        if let Some((percent, charging)) = self.pc_battery() {
            let state = if charging { self.tr("Charging") } else { self.tr("On battery") };
            list.insert(0, (self.tr("This PC").to_string().into(), "icons/laptop.svg", state.to_string().into(), percent, charging));
        }
        if list.is_empty() {
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(4.0 * k))
                .child(Self::icon("icons/bluetooth.svg", 20.0 * k, p.dim))
                .child(div().text_color(rgb(p.text)).child(self.tr("No device reports a battery")))
                .child(
                    div()
                        .text_size(px(11.0 * k))
                        .text_color(rgb(p.dim))
                        .child(self.tr("Bluetooth devices show here; USB dongle ones can't.")),
                )
                .into_any_element();
        }
        // Few devices: a wide row each. More: two columns. The name wraps to a second line before it is ever cut.
        let wide = list.len() <= geometry::DEVICES_ONE_COLUMN;
        let height = if wide { geometry::DEVICE_ROW_H } else { geometry::DEVICE_TILE_H };
        let tiles = list.into_iter().map(|(name, icon, what, percent, charging)| {
            let level = if charging {
                0x34c759
            } else if percent <= 15 {
                0xff453a
            } else if percent <= 30 {
                0xffb020
            } else {
                0x34c759
            };
            let chip = if wide { 34.0 } else { 26.0 };
            let badge = div()
                .size(px(chip * k))
                .flex_none()
                .rounded(px(9.0 * k))
                .bg(rgba(p.chip_off_bg))
                .flex()
                .items_center()
                .justify_center()
                .child(Self::icon(icon, chip * 0.53 * k, p.text));
            let label = div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .child(
                    div()
                        .line_clamp(if wide { 1 } else { 2 })
                        .text_size(px(if wide { 12.5 } else { 11.0 } * k))
                        .line_height(px(if wide { 16.0 } else { 13.0 } * k))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.text))
                        .child(name),
                )
                .when(wide, |d| d.child(div().text_size(px(10.5 * k)).text_color(rgb(p.dim)).child(what)));
            let amount = div()
                .flex_none()
                .font_family(self.active_font())
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(if wide { 18.0 } else { 12.5 } * k))
                .text_color(rgb(if percent <= 15 && !charging { level } else { p.text }))
                .child(format!("{percent}%"));
            div()
                .w(relative(if wide { 1.0 } else { 0.49 }))
                .h(px(height * k))
                .flex_none()
                .px(px(8.0 * k))
                .rounded(px(12.0 * k))
                .bg(rgba(p.card))
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(5.0 * k))
                .child(div().flex().flex_row().items_center().gap(px(7.0 * k)).child(badge).child(label).child(amount))
                .child(
                    div().w_full().h(px(3.0 * k)).rounded_full().bg(rgba(p.track)).child(
                        div().h_full().rounded_full().w(relative(percent as f32 / 100.0)).bg(rgb(level)),
                    ),
                )
        });
        let grid = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .content_start()
            .justify_between()
            .gap_y(px(geometry::DEVICE_GAP * k))
            .children(tiles);
        self.scrolled("device-list", &self.device_scroll, grid).into_any_element()
    }

    fn calendar_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let today = self.sysinfo.cal_date;
        let selected = self.cal_selected.unwrap_or(today);
        let month_name =
            &self.sysinfo.names.months_full[(selected.month as usize).clamp(1, 12) - 1];
        let (prev_day, next_day) = if self.cal_month {
            (selected.add_months(-1), selected.add_months(1))
        } else {
            (selected.add_days(-7), selected.add_days(7))
        };

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .id("cal-today-title")
                    .cursor_pointer()
                    .font_family(self.active_font())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(13.5 * k))
                    .text_color(rgb(p.text))
                    .child(self.trf(
                        "{month_name} {}",
                        &[
                            Arg::Named("month_name", month_name),
                            Arg::Pos(&selected.year.to_string()),
                        ],
                    ))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.cal_selected = None;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0 * k))
                    .child(
                        div()
                            .id("cal-prev")
                            .size(px(22.0 * k))
                            .rounded_md()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .bg(rgba(p.chip_off_bg))
                            .hover(move |s| s.bg(rgba(p.hover)))
                            .child(Self::icon(IconName::ChevronLeft.path(), 13.0 * k, p.text))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.cal_selected = Some(prev_day);
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    )
                    .child(self.chip_c(
                        "cal-month",
                        if self.cal_month { self.tr("Week") } else { self.tr("Month") },
                        self.cal_month,
                        cx,
                        |t, _, cx| {
                            t.cal_month = !t.cal_month;
                            let now = t.now();
                            let oh = (t.open_height_now() * t.layout.scale) as f64;
                            t.oh.retarget(now, oh, Spring::OPEN);
                            cx.notify();
                        },
                    ))
                    .when(selected != today, |d| {
                        d.child(self.chip_c(
                            "cal-today",
                            self.tr("Today"),
                            false,
                            cx,
                            |t, _, cx| {
                                t.cal_selected = None;
                                cx.notify();
                            },
                        ))
                    })
                    .child(
                        div()
                            .id("cal-next")
                            .size(px(22.0 * k))
                            .rounded_md()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .bg(rgba(p.chip_off_bg))
                            .hover(move |s| s.bg(rgba(p.hover)))
                            .child(Self::icon(IconName::ChevronRight.path(), 13.0 * k, p.text))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.cal_selected = Some(next_day);
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    ),
            );

        let days = calendar::week_strip(selected, self.sysinfo.first_dow);
        let mut strip = div().flex().flex_row().items_center().gap(px(2.0 * k));
        for (i, day) in days.into_iter().enumerate() {
            let is_sel = day == selected;
            let is_today = day == today;
            let has_evt = self.cal_events.iter().any(|e| e.day == day);
            let dow_name = &self.sysinfo.names.days_short[day.weekday_mon0() as usize];
            let dow_short: String = dow_name.chars().take(2).collect();
            let pill = div()
                .size(px(24.0 * k))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .font_family(self.mono_font.clone())
                .text_size(px(11.5 * k))
                .font_weight(FontWeight::SEMIBOLD)
                .when(is_sel && is_today, |d| {
                    d.bg(rgb(self.accent())).text_color(rgb(self.badge_fg()))
                })
                .when(is_sel && !is_today, |d| {
                    d.bg(rgba(p.chip_on_bg)).text_color(rgb(p.chip_on_text))
                })
                .when(!is_sel && is_today, |d| {
                    d.border_1()
                        .border_color(rgb(self.accent()))
                        .text_color(rgb(self.accent()))
                })
                .when(!is_sel && !is_today, |d| d.text_color(rgb(p.text)))
                .child(day.day.to_string());

            strip = strip.child(
                div()
                    .id(("cal-day", i))
                    .flex_1()
                    .py(px(3.0 * k))
                    .rounded_lg()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(2.0 * k))
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgba(p.hover)))
                    .child(
                        div()
                            .text_size(px(9.5 * k))
                            .text_color(rgb(p.dim))
                            .child(dow_short),
                    )
                    .child(pill)
                    .child(
                        div()
                            .size(px(3.5 * k))
                            .rounded_full()
                            .bg(rgb(self.accent()))
                            .opacity(if has_evt { 1.0 } else { 0.0 }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.cal_selected = if day == today { None } else { Some(day) };
                        cx.stop_propagation();
                        cx.notify();
                    })),
            );
        }

        let strip = if self.cal_month {
            self.month_view(selected, today, cx).into_any_element()
        } else {
            strip.into_any_element()
        };

        let day_events: Vec<&CalOccurrence> = self
            .cal_events
            .iter()
            .filter(|e| e.day == selected)
            .collect();
        let mut agenda = div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(5.0 * k))
            .overflow_hidden();
        if !self.cal_has_feeds {
            agenda = agenda.child(
                div()
                    .flex_1()
                    .rounded_xl()
                    .bg(rgba(p.card))
                    .px(px(12.0 * k))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(4.0 * k))
                    .child(Self::icon(IconName::Calendar.path(), 18.0 * k, p.dim))
                    .child(
                        div()
                            .text_size(px(12.0 * k))
                            .text_color(rgb(p.text))
                            .child(self.tr("No calendar connected")),
                    )
                    .child(div().text_size(px(10.0 * k)).text_color(rgb(p.dim)).child(
                        self.tr("Add an iCal link in rustyfiles Settings > Dock > Calendar"),
                    )),
            );
        } else if day_events.is_empty() {
            let next_hint = self.cal_events.iter().find(|e| e.day > selected).map(|e| {
                let time_part = e
                    .start
                    .map(|t| {
                        format!(
                            " · {}",
                            clock::format_time_hm(t.hour, t.minute, &self.sysinfo.formats)
                        )
                    })
                    .unwrap_or_default();
                self.trf(
                    "Next: {}{time_part}",
                    &[Arg::Pos(&e.summary), Arg::Named("time_part", &time_part)],
                )
            });
            agenda = agenda.child(
                div()
                    .flex_1()
                    .rounded_xl()
                    .bg(rgba(p.card))
                    .px(px(12.0 * k))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(2.0 * k))
                    .child(
                        div()
                            .text_size(px(12.0 * k))
                            .text_color(rgb(p.dim))
                            .child(self.tr("No events")),
                    )
                    .when_some(next_hint, |d, hint| {
                        d.child(
                            div()
                                .max_w_full()
                                .truncate()
                                .text_size(px(10.5 * k))
                                .text_color(rgb(p.dim))
                                .child(hint),
                        )
                    }),
            );
        } else {
            for evt in day_events.iter().take(3) {
                let time_str = match evt.start {
                    Some(st) => clock::format_time_hm(st.hour, st.minute, &self.sysinfo.formats),
                    None => self.tr("All day"),
                };
                agenda = agenda.child(
                    div()
                        .w_full()
                        .px(px(8.0 * k))
                        .py(px(6.0 * k))
                        .rounded_xl()
                        .bg(rgba(p.card))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0 * k))
                        .child(
                            div()
                                .w(px(3.0 * k))
                                .h(px(24.0 * k))
                                .flex_none()
                                .rounded_full()
                                .bg(rgb(ACCENT)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.0 * k))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(p.text))
                                        .child(evt.summary.clone()),
                                )
                                .when(!evt.location.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .truncate()
                                            .text_size(px(10.0 * k))
                                            .text_color(rgb(p.dim))
                                            .child(evt.location.clone()),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex_none()
                                .font_family(self.mono_font.clone())
                                .text_size(px(10.5 * k))
                                .text_color(rgb(p.dim))
                                .child(time_str),
                        ),
                );
            }
            if day_events.len() > 3 {
                agenda = agenda.child(
                    div()
                        .flex()
                        .justify_center()
                        .text_size(px(10.0 * k))
                        .text_color(rgb(p.dim))
                        .child(
                            self.trf("+{} more", &[Arg::Pos(&(day_events.len() - 3).to_string())]),
                        ),
                );
            }
        }

        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(7.0 * k))
            .child(header)
            .child(strip)
            .child(agenda)
    }

    /// The Timer tab: a switch between the Clock, the countdown Timer and the Stopwatch, and the chosen view below it.
    fn timer_body(&self, now: f64, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let view = self.settings.timer_view;
        let mut switch = div().flex().flex_row().items_center().gap(px(4.0 * k));
        for (id, label, v) in [
            ("tv-clock", self.tr("Clock"), TimerView::Clock),
            ("tv-timer", self.tr("Timer"), TimerView::Timer),
            ("tv-stopwatch", self.tr("Stopwatch"), TimerView::Stopwatch),
            ("tv-focus", self.tr("Focus"), TimerView::Focus),
        ] {
            switch = switch.child(self.chip_c(id, label, view == v, cx, move |t, w, cx| t.edit(w, cx, |s| s.timer_view = v)));
        }
        let content = match view {
            TimerView::Timer => self.timer_countdown(now, cx).into_any_element(),
            TimerView::Stopwatch => self.stopwatch_view(now, cx).into_any_element(),
            TimerView::Clock => self.clock_view().into_any_element(),
            TimerView::Focus => self.focus_view(now, cx).into_any_element(),
        };
        div().flex_1().min_h(px(0.0)).flex().flex_col().gap(px(8.0 * k)).child(switch).child(content)
    }

    /// The time and the date, large: for those who just want a clock when they pull the notch.
    fn clock_view(&self) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(2.0 * k))
            .child(
                div()
                    .font_family(self.mono_font.clone())
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(40.0 * k))
                    .text_color(rgb(p.text))
                    .child(self.sysinfo.time_str.clone()),
            )
            .child(div().text_size(px(13.0 * k)).text_color(rgb(p.dim)).child(self.sysinfo.date_str.clone()))
    }

    fn stopwatch_view(&self, now: f64, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let running = self.stopwatch.running();
        let round_btn = |id: &'static str| {
            div().id(id).size(px(34.0 * k)).rounded_xl().flex().items_center().justify_center().cursor_pointer().bg(rgba(p.card)).hover(move |s| s.bg(rgba(p.hover)))
        };
        let controls = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(7.0 * k))
            .child(
                div()
                    .id("sw-toggle")
                    .size(px(38.0 * k))
                    .rounded_xl()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .bg(if running { rgba(p.card) } else { rgba((self.accent() << 8) | 0xff) })
                    .child(Self::transport_glyph(if running { 2 } else { 1 }, 17.0 * k, if running { p.text } else { self.badge_fg() }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let now = this.now();
                        this.stopwatch.toggle(now);
                        cx.stop_propagation();
                        cx.notify();
                    })),
            )
            .child(
                round_btn("sw-lap")
                    .w_auto()
                    .px(px(9.0 * k))
                    .opacity(if running { 1.0 } else { 0.4 })
                    .child(div().text_size(px(11.5 * k)).text_color(rgb(p.dim)).child(self.tr("Lap")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let now = this.now();
                        this.stopwatch.lap(now);
                        cx.stop_propagation();
                        cx.notify();
                    })),
            )
            .child(
                round_btn("sw-reset").child(Self::icon(IconName::RotateCcw.path(), 15.0 * k, p.dim)).on_click(cx.listener(|this, _, _, cx| {
                    this.stopwatch.reset();
                    cx.stop_propagation();
                    cx.notify();
                })),
            );
        let main_row = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .font_family(self.mono_font.clone())
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(30.0 * k))
                    .text_color(rgb(p.text))
                    .child(stopwatch::format_elapsed(self.stopwatch.elapsed(now))),
            )
            .child(controls);
        let mut laps = div().flex().flex_col().gap(px(1.0 * k)).overflow_hidden();
        for (n, split, total) in self.stopwatch.laps().into_iter().take(2) {
            laps = laps.child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .font_family(self.mono_font.clone())
                    .text_size(px(11.0 * k))
                    .text_color(rgb(p.dim))
                    .child(format!("#{n}"))
                    .child(format!("+{}", stopwatch::format_elapsed(split)))
                    .child(stopwatch::format_elapsed(total)),
            );
        }
        div().flex_1().flex().flex_col().justify_between().gap(px(6.0 * k)).child(main_row).child(laps)
    }

    /// NotchPixel-style temporary file shelf: drop files onto the island, then drag them out, copy, or open (#44).
    fn shelf_body(&self, now: f64, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let drag_over = now < self.drag_hover_until;
        let accent = self.accent();
        let border_col = if drag_over { (accent << 8) | 0xd9 } else { p.sep };
        let drop_bg = if drag_over {
            (accent << 8) | 0x22
        } else {
            p.card
        };

        if self.shelf.is_empty() {
            return div()
                .id("shelf-empty")
                .flex_1()
                .w_full()
                .rounded(px(14.0 * k))
                .border_1()
                .border_dashed()
                .border_color(rgba(border_col))
                .bg(rgba(drop_bg))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(6.0 * k))
                .child(
                    div()
                        .size(px(38.0 * k))
                        .rounded_full()
                        .bg(rgba(if drag_over { (accent << 8) | 0x33 } else { p.chip_off_bg }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Self::icon("icons/inbox.svg", 18.0 * k, if drag_over { accent } else { p.text })),
                )
                .child(
                    div()
                        .text_size(px(12.5 * k))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text))
                        .child(self.tr("Drop files here")),
                )
                .child(
                    div()
                        .text_size(px(10.5 * k))
                        .text_color(rgb(p.dim))
                        .child(self.tr("Hold files here, then drag out or click to paste")),
                )
                .into_any_element();
        }

        let items = self.shelf.items();
        let count_label = if items.len() == 1 {
            self.tr("1 file")
        } else {
            let ns = items.len().to_string();
            self.trf("{n} files", &[Arg::Named("n", &ns)])
        };
        let all_paths = self.shelf.paths();
        let copy_paths = all_paths.clone();
        let drag_paths = all_paths;
        let copied = now < self.shelf_copied_until;

        let header = div()
            .w_full()
            .flex_none()
            .h(px(26.0 * k))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .px(px(8.0 * k))
                    .h(px(20.0 * k))
                    .rounded_full()
                    .bg(rgba(p.chip_off_bg))
                    .flex()
                    .items_center()
                    .text_size(px(10.5 * k))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.dim))
                    .child(count_label),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0 * k))
                    .child(
                        div()
                            .id("shelf-copy-all")
                            .h(px(22.0 * k))
                            .px(px(8.0 * k))
                            .rounded_full()
                            .bg(rgba(if copied { (accent << 8) | 0x33 } else { p.chip_off_bg }))
                            .hover(|s| s.bg(rgba(p.hover)))
                            .cursor_pointer()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0 * k))
                            .text_size(px(10.5 * k))
                            .text_color(rgb(if copied { accent } else { p.text }))
                            .child(Self::icon("icons/copy.svg", 11.0 * k, if copied { accent } else { p.text }))
                            .child(if copied { self.tr("Copied") } else { self.tr("Copy all") })
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                                let hwnd_val = this.hwnd.map(|h| h.0 as isize);
                                let paths = copy_paths.clone();
                                let _ = std::thread::Builder::new().name("ri-shelf-copy".into()).spawn(move || {
                                    let hwnd = hwnd_val.map(|v| HWND(v as *mut _));
                                    win::shelf::copy_files_to_clipboard(hwnd, &paths);
                                });
                                this.shelf_copied_until = this.now() + 1.4;
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("shelf-drag-all")
                            .h(px(22.0 * k))
                            .px(px(8.0 * k))
                            .rounded_full()
                            .bg(rgba((accent << 8) | 0x2a))
                            .hover(move |s| s.bg(rgba((accent << 8) | 0x44)))
                            .cursor_pointer()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0 * k))
                            .text_size(px(10.5 * k))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(accent))
                            .child(Self::icon("icons/upload.svg", 11.0 * k, accent))
                            .child(self.tr("Drag all"))
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                                this.begin_shelf_press(drag_paths.clone(), true);
                                cx.stop_propagation();
                            })),
                    )
                    .child(
                        div()
                            .id("shelf-clear")
                            .h(px(22.0 * k))
                            .px(px(7.0 * k))
                            .rounded_full()
                            .hover(|s| s.bg(rgba(p.hover)))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .text_size(px(10.5 * k))
                            .text_color(rgb(p.dim))
                            .child(self.tr("Clear"))
                            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                                this.shelf_press = None;
                                this.tx.send(Event::ShelfClear);
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    ),
            );

        let tiles = items.iter().map(|it| {
            let id = it.id;
            let path = it.path.clone();
            let drag_path = path.clone();
            let open_path = path.clone();
            let sub = if it.is_dir {
                self.tr("Folder")
            } else {
                shelf::format_size(it.size)
            };
            let icon_el: AnyElement = if let Some(raw) = self.shelf_icons.get(&path) {
                if let Some((_, ri)) = self.imgs.get(&(Arc::as_ptr(raw) as usize)) {
                    img(ri.clone())
                        .size(px(22.0 * k))
                        .object_fit(ObjectFit::Contain)
                        .into_any_element()
                } else {
                    Self::icon(if it.is_dir { "icons/folder.svg" } else { "icons/file.svg" }, 16.0 * k, p.text).into_any_element()
                }
            } else {
                Self::icon(if it.is_dir { "icons/folder.svg" } else { "icons/file.svg" }, 16.0 * k, p.text).into_any_element()
            };
            div()
                .id(SharedString::from(format!("shelf-item-{id}")))
                .w(relative(0.49))
                .h(px(48.0 * k))
                .flex_none()
                .px(px(7.0 * k))
                .rounded(px(12.0 * k))
                .bg(rgba(p.card))
                .hover(|s| s.bg(rgba(p.hover)))
                .border_1()
                .border_color(rgba(p.sep))
                .cursor_pointer()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(7.0 * k))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                    this.begin_shelf_press(vec![drag_path.clone()], true);
                    cx.stop_propagation();
                }))
                .child(
                    div()
                        .size(px(30.0 * k))
                        .flex_none()
                        .rounded(px(8.0 * k))
                        .bg(rgba(p.chip_off_bg))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon_el),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(px(11.0 * k))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.text))
                                .truncate()
                                .child(it.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(9.5 * k))
                                .text_color(rgb(p.dim))
                                .truncate()
                                .child(sub),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(2.0 * k))
                        .child(
                            div()
                                .id(SharedString::from(format!("shelf-open-{id}")))
                                .size(px(16.0 * k))
                                .rounded(px(5.0 * k))
                                .hover(|s| s.bg(rgba(p.chip_off_bg)))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(Self::icon("icons/external-link.svg", 10.0 * k, p.dim))
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    cx.stop_propagation();
                                    win::shelf::open_file(&open_path);
                                }),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("shelf-rm-{id}")))
                                .size(px(16.0 * k))
                                .rounded(px(5.0 * k))
                                .hover(|s| s.bg(rgba(p.chip_off_bg)))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(Self::icon("icons/x.svg", 10.0 * k, p.dim))
                                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.tx.send(Event::ShelfRemove(id));
                                    cx.notify();
                                })),
                        ),
                )
        });

        let grid = div()
            .id("shelf-grid")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .track_scroll(&self.shelf_scroll)
            .flex()
            .flex_row()
            .flex_wrap()
            .content_start()
            .justify_between()
            .gap_y(px(6.0 * k))
            .children(tiles);

        let drop_more = div()
            .w_full()
            .flex_none()
            .h(px(22.0 * k))
            .rounded(px(8.0 * k))
            .border_1()
            .border_dashed()
            .border_color(rgba(border_col))
            .bg(rgba(if drag_over { (accent << 8) | 0x20 } else { 0x00000000 }))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(10.0 * k))
            .text_color(rgb(if drag_over { accent } else { p.dim }))
            .child(self.tr("Drop more files"));

        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .gap(px(6.0 * k))
            .child(header)
            .child(grid)
            .child(drop_more)
            .into_any_element()
    }

    /// Right click anywhere on the island: Settings, pin, mini mode, quit.
    fn context_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu_open {
            return;
        }
        self.menu_open = true;
        let pinned = self.island.pinned();
        let items = vec![
            (1, self.tr("Settings").to_string()),
            (2, if pinned { self.tr("Unpin: let it close") } else { self.tr("Pin: keep it open") }.to_string()),
            (4, if self.island.tucked() { self.tr("Show mini island") } else { self.tr("Hide mini island") }.to_string()),
            (0, String::new()),
            (3, self.tr("Exit").to_string()),
        ];
        let tx = self.ui_tx.clone();
        win::window::popup_menu(items, move |choice| {
            let _ = tx.send(Event::Menu(choice));
        });
        cx.notify();
    }

    fn timer_countdown(&self, now: f64, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let phase = self.timer.phase();
        let running = phase == TimerPhase::Running;
        let rem = self.timer.remaining(now);
        let prog = self.timer.progress(now);
        let status = match phase {
            TimerPhase::Idle => self.tr("Ready"),
            TimerPhase::Running => self.tr("Running"),
            TimerPhase::Paused => self.tr("Paused"),
            TimerPhase::Finished => self.tr("Time's up!"),
        };

        let main_row = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .font_family(self.mono_font.clone())
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(32.0 * k))
                            .text_color(rgb(if phase == TimerPhase::Finished {
                                self.accent()
                            } else {
                                p.text
                            }))
                            .child(island_core::timer::format_countdown(rem, running)),
                    )
                    .child(
                        div()
                            .text_size(px(11.0 * k))
                            .text_color(rgb(if phase == TimerPhase::Finished {
                                self.accent()
                            } else {
                                p.dim
                            }))
                            .child(status),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(7.0 * k))
                    .child(
                        div()
                            .id("timer-toggle")
                            .size(px(38.0 * k))
                            .rounded_xl()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .bg(if running {
                                rgba(p.card)
                            } else {
                                rgba((self.accent() << 8) | 0xff)
                            })
                            .child(Self::transport_glyph(
                                if running { 2 } else { 1 },
                                17.0 * k,
                                if running { p.text } else { self.badge_fg() },
                            ))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let now = this.now();
                                this.timer.toggle(now);
                                this.timer_done_until = 0.0;
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("timer-reset")
                            .size(px(34.0 * k))
                            .rounded_xl()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .bg(rgba(p.card))
                            .hover(move |s| s.bg(rgba(p.hover)))
                            .child(Self::icon(IconName::RotateCcw.path(), 15.0 * k, p.dim))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.timer.reset();
                                this.timer_done_until = 0.0;
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    ),
            );

        let bar = div()
            .h(px(4.5 * k))
            .w_full()
            .rounded_full()
            .bg(rgba(p.track))
            .overflow_hidden()
            .child(
                div()
                    .h_full()
                    .w(relative(prog))
                    .rounded_full()
                    .bg(rgb(self.accent())),
            );

        let mut chips = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(4.0 * k));
        if matches!(phase, TimerPhase::Idle | TimerPhase::Finished) {
            let mut presets = div().flex().flex_row().items_center().gap(px(4.0 * k));
            for secs in PRESETS_SECS {
                let on = self.timer.selected_secs() == secs;
                presets = presets.child(self.chip_c(
                    ("tp", secs as usize),
                    self.trf("{}m", &[Arg::Pos(&(secs / 60).to_string())]),
                    on,
                    cx,
                    move |t, _, cx| {
                        t.timer.set_preset(secs);
                        t.timer_done_until = 0.0;
                        cx.notify();
                    },
                ));
            }
            chips = chips.child(presets).child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(3.0 * k))
                    .child(self.chip_c("tm-sub", "−1m", false, cx, |t, _, cx| {
                        t.timer.adjust(t.now(), -60);
                        t.timer_done_until = 0.0;
                        cx.notify();
                    }))
                    .child(self.chip_c("tm-add", "+1m", false, cx, |t, _, cx| {
                        t.timer.adjust(t.now(), 60);
                        t.timer_done_until = 0.0;
                        cx.notify();
                    })),
            );
        } else {
            chips = chips
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0 * k))
                        .child(self.chip_c("tm-rsub", "−1m", false, cx, |t, _, cx| {
                            t.timer.adjust(t.now(), -60);
                            cx.notify();
                        }))
                        .child(self.chip_c("tm-radd1", "+1m", false, cx, |t, _, cx| {
                            t.timer.adjust(t.now(), 60);
                            cx.notify();
                        }))
                        .child(self.chip_c("tm-radd5", "+5m", false, cx, |t, _, cx| {
                            t.timer.adjust(t.now(), 300);
                            cx.notify();
                        })),
                )
                .child(
                    self.chip_c("tm-reset-chip", self.tr("Reset"), false, cx, |t, _, cx| {
                        t.timer.reset();
                        t.timer_done_until = 0.0;
                        cx.notify();
                    }),
                );
        }

        div()
            .flex_1()
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(8.0 * k))
            .child(main_row)
            .child(bar)
            .child(chips)
    }

    /// One focus session: pick a length, start, and work until the chime. No breaks or rounds.
    fn focus_view(&self, now: f64, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let phase = self.focus_timer.phase();
        let running = phase == TimerPhase::Running;
        let idle = matches!(phase, TimerPhase::Idle | TimerPhase::Finished);
        let status = match phase {
            TimerPhase::Idle => self.tr("Ready"),
            TimerPhase::Running => self.tr("Notification pop-ups held"),
            TimerPhase::Paused => self.tr("Paused"),
            TimerPhase::Finished => self.tr("Time's up!"),
        };
        let time_color = if phase == TimerPhase::Finished { p.done } else { p.text };

        let controls = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(7.0 * k))
            .child(
                div()
                    .id("focus-toggle")
                    .size(px(38.0 * k))
                    .rounded_xl()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .bg(if running { rgba(p.card) } else { rgba((self.accent() << 8) | 0xff) })
                    .child(Self::transport_glyph(if running { 2 } else { 1 }, 17.0 * k, if running { p.text } else { self.badge_fg() }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let now = this.now();
                        this.focus_timer.toggle(now);
                        this.timer_done_until = 0.0;
                        cx.stop_propagation();
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("focus-reset")
                    .size(px(34.0 * k))
                    .rounded_xl()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .bg(rgba(p.card))
                    .hover(move |s| s.bg(rgba(p.hover)))
                    .child(Self::icon(IconName::RotateCcw.path(), 15.0 * k, p.dim))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.focus_timer.reset();
                        this.timer_done_until = 0.0;
                        cx.stop_propagation();
                        cx.notify();
                    })),
            );

        let main_row = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .font_family(self.mono_font.clone())
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(32.0 * k))
                            .text_color(rgb(time_color))
                            .child(island_core::timer::format_countdown(self.focus_timer.remaining(now), running)),
                    )
                    .child(div().text_size(px(11.0 * k)).text_color(rgb(p.dim)).child(status)),
            )
            .child(controls);

        let bar = div()
            .h(px(4.5 * k))
            .w_full()
            .rounded_full()
            .bg(rgba(p.track))
            .overflow_hidden()
            .child(div().h_full().w(relative(self.focus_timer.progress(now))).rounded_full().bg(rgb(self.accent())));

        // Lengths are only offered between sessions; the empty row keeps the layout still while one runs.
        let mut chips = div().flex().flex_row().items_center().justify_between().gap(px(4.0 * k)).min_h(px(19.0 * k));
        if idle {
            let mut presets = div().flex().flex_row().items_center().gap(px(4.0 * k));
            for secs in FOCUS_PRESETS_SECS {
                let on = self.focus_timer.selected_secs() == secs;
                presets = presets.child(self.chip_c(("fp", secs as usize), self.trf("{}m", &[Arg::Pos(&(secs / 60).to_string())]), on, cx, move |t, _, cx| {
                    t.focus_timer.set_preset(secs);
                    t.timer_done_until = 0.0;
                    cx.notify();
                }));
            }
            chips = chips.child(presets).child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(3.0 * k))
                    .child(self.chip_c("fm-sub", "−5m", false, cx, |t, _, cx| {
                        t.focus_timer.step_focus(-300);
                        t.timer_done_until = 0.0;
                        cx.notify();
                    }))
                    .child(self.chip_c("fm-add", "+5m", false, cx, |t, _, cx| {
                        t.focus_timer.step_focus(300);
                        t.timer_done_until = 0.0;
                        cx.notify();
                    })),
            );
        }

        div().flex_1().flex().flex_col().justify_between().gap(px(8.0 * k)).child(main_row).child(bar).child(chips)
    }

    fn osd_content(&self, now: f64) -> AnyElement {
        match &self.osd_kind {
            Some(OsdKind::LockKey { key, on }) => {
                return self.lock_key_osd_content(*key, *on).into_any_element();
            }
            Some(OsdKind::Toggle { icon, label, state }) => {
                return self.toggle_osd_content(icon, label, *state).into_any_element();
            }
            _ => {}
        }
        let k = self.layout.scale;
        let p = self.pal;
        let val = self.osd_val.value(now).clamp(0.0, 1.0) as f32;
        let (icon_path, fill_col, label) = match self.osd_kind {
            Some(OsdKind::Brightness) => (
                IconName::Sun.path(),
                0xffc84a,
                format!("{}%", (val * 100.0).round() as i32),
            ),
            Some(OsdKind::Volume { muted: true }) => {
                (IconName::VolumeX.path(), p.dim, self.tr("Mute"))
            }
            _ => {
                let ic = if val <= 0.01 {
                    IconName::VolumeX.path()
                } else if val < 0.5 {
                    IconName::Volume1.path()
                } else {
                    IconName::Volume2.path()
                };
                (ic, p.text, format!("{}%", (val * 100.0).round() as i32))
            }
        };
        div()
            .size_full()
            .px(px(11.0 * k))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(9.0 * k))
            .child(Self::icon(icon_path, 14.5 * k, fill_col))
            .child(
                div()
                    .flex_1()
                    .h(px(5.0 * k))
                    .rounded_full()
                    .bg(rgba(p.track))
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(relative(val))
                            .rounded_full()
                            .bg(rgb(fill_col)),
                    ),
            )
            .child(
                div()
                    .w(px(36.0 * k))
                    .flex()
                    .justify_end()
                    .font_family(self.mono_font.clone())
                    .text_size(px(11.5 * k))
                    .text_color(rgb(p.text))
                    .child(label),
            )
            .into_any_element()
    }

    /// Generic toggle indicator pill (Audio/Mic/App mute, Deafen, Fn Lock).
    fn toggle_osd_content(&self, icon_path: &'static str, label: &str, state: ToggleState) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let (state_text, icon_col, state_col) = match state {
            ToggleState::On => (self.tr("On"), p.text, self.accent()),
            ToggleState::Off => (self.tr("Off"), p.dim, p.dim),
            ToggleState::Muted => (self.tr("Muted"), 0xef4444, 0xef4444),
            ToggleState::Unmuted => (self.tr("Unmuted"), p.text, self.accent()),
            ToggleState::Toggled => (self.tr("Toggled"), p.text, self.accent()),
        };
        div()
            .size_full()
            .px(px(11.0 * k))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(9.0 * k))
            .child(Self::icon(icon_path, 14.5 * k, icon_col))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(11.5 * k))
                    .text_color(rgb(p.text))
                    .child(label.to_string()),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.5 * k))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(state_col))
                    .child(state_text),
            )
    }

    /// A toggle (not a level), so no slider bar: just the key's icon, its name, and on/off (#34).
    fn lock_key_osd_content(&self, key: LockKeyKind, on: bool) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let (icon_path, name) = match key {
            LockKeyKind::Caps => (IconName::ArrowUpToLine.path(), self.tr("Caps Lock")),
            LockKeyKind::Num => (IconName::Hash.path(), self.tr("Num Lock")),
            LockKeyKind::Scroll => (IconName::LockKeyhole.path(), self.tr("Scroll Lock")),
        };
        div()
            .size_full()
            .px(px(11.0 * k))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(9.0 * k))
            .child(Self::icon(icon_path, 14.5 * k, if on { p.text } else { p.dim }))
            .child(div().flex_1().text_size(px(11.5 * k)).text_color(rgb(p.text)).child(name))
            .child(
                div()
                    .text_size(px(11.5 * k))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if on { self.accent() } else { p.dim }))
                    .child(if on { self.tr("On") } else { self.tr("Off") }),
            )
    }

    fn timer_done_content(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        div()
            .id("timer-done-mini")
            .size_full()
            .px(px(10.0 * k))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .cursor_pointer()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0 * k))
                    .child(Self::icon(IconName::Timer.path(), 13.5 * k, self.accent()))
                    .child(
                        div()
                            .text_size(px(11.5 * k))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text))
                            .child(if self.focus_done { self.tr("Focus done") } else { self.tr("Timer done") }),
                    ),
            )
            .child(
                div()
                    .text_size(px(10.5 * k))
                    .text_color(rgb(self.accent()))
                    .child(self.tr("Dismiss")),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                let view = if this.focus_done {
                    this.focus_timer.dismiss();
                    TimerView::Focus
                } else {
                    this.timer.dismiss();
                    TimerView::Timer
                };
                this.edit(window, cx, |s| s.timer_view = view);
                this.pending_default_tab = false;
                this.timer_done_until = 0.0;
                this.island.select_tab(Tab::Timer);
                this.island.click(this.now());
                this.was_open = true;
                cx.stop_propagation();
                cx.notify();
            }))
    }

    fn timer_mini_content(&self, timer: &Timer, now: f64) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let rem = timer.remaining(now);
        let prog = timer.progress(now);
        div()
            .size_full()
            .px(px(10.0 * k))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0 * k))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0 * k))
                    .child(Self::icon(IconName::Timer.path(), 13.0 * k, self.accent()))
                    .child(
                        div()
                            .font_family(self.mono_font.clone())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(12.0 * k))
                            .text_color(rgb(p.text))
                            .child(island_core::timer::format_countdown(rem, true)),
                    ),
            )
            .child(
                div()
                    .w(px(46.0 * k))
                    .h(px(3.5 * k))
                    .rounded_full()
                    .bg(rgba(p.track))
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(relative(prog))
                            .rounded_full()
                            .bg(rgb(self.accent())),
                    ),
            )
    }

    fn upcoming_mini_content(
        &self,
        ev: &calendar::UpcomingEvent,
        window: &mut Window,
        animate: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let k = self.layout.scale;
        let badge = if ev.in_progress {
            self.tr("now")
        } else if ev.minutes_until >= 60 {
            self.trf("in {}h", &[Arg::Pos(&(ev.minutes_until / 60).to_string())])
        } else {
            self.trf("in {}m", &[Arg::Pos(&ev.minutes_until.to_string())])
        };
        div()
            .size_full()
            .px(px(9.0 * k))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0 * k))
            .child(Self::icon(IconName::Calendar.path(), 12.5 * k, self.accent()))
            .child(self.scroll_text(
                "cal-mini-title".into(),
                ev.summary.clone().into(),
                11.5,
                false,
                self.pal.text,
                &self.active_font(),
                true,
                animate,
                true,
                window,
                cx,
            ))
            .child(
                div()
                    .flex_none()
                    .font_family(self.mono_font.clone())
                    .text_size(px(10.5 * k))
                    .text_color(rgb(self.accent()))
                    .child(badge),
            )
    }

    /// What the closed notch shows when idle: one widget fills it, several share it side by side (Date + Time + Battery, ...).
    fn idle_content(&self) -> Option<AnyElement> {
        let k = self.layout.scale;
        let modes = if self.settings.idle_widgets.is_empty() {
            vec![self.settings.idle_notch]
        } else {
            self.settings.idle_widgets.clone()
        };
        let mut items: Vec<AnyElement> = modes.into_iter().filter_map(|m| self.idle_one(m)).collect();
        match items.len() {
            0 => None,
            1 => items.pop(),
            _ => Some(
                div()
                    .size_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .px(px(4.0 * k))
                    .children(items.into_iter().map(|e| div().flex_1().min_w(px(0.0)).h_full().child(e)))
                    .into_any_element(),
            ),
        }
    }

    fn idle_one(&self, mode: IdleNotch) -> Option<AnyElement> {
        let k = self.layout.scale;
        let p = self.pal;
        match mode {
            IdleNotch::Empty => None,
            IdleNotch::Battery => {
                let b = self.sysinfo.battery;
                let (icon_path, color, label) = if !b.present {
                    (IconName::BatteryCharging.path(), p.dim, "AC".to_string())
                } else {
                    let pct = b.percent;
                    let low = pct.is_some_and(|v| v <= 20);
                    let ic = if b.charging {
                        IconName::BatteryCharging.path()
                    } else if low {
                        IconName::BatteryLow.path()
                    } else {
                        IconName::BatteryFull.path()
                    };
                    let col = if b.charging {
                        0x4ade80
                    } else if low {
                        0xf87171
                    } else {
                        p.text
                    };
                    let txt = pct.map(|v| format!("{v}%")).unwrap_or_else(|| {
                        if b.charging {
                            self.tr("Chg")
                        } else {
                            self.tr("Bat")
                        }
                    });
                    (ic, col, txt)
                };
                Some(
                    div()
                        .size_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(5.0 * k))
                        .child(Self::icon(icon_path, 13.5 * k, color))
                        .child(
                            div()
                                .font_family(self.mono_font.clone())
                                .text_size(px(11.5 * k))
                                .text_color(rgb(color))
                                .child(label),
                        )
                        .into_any_element(),
                )
            }
            IdleNotch::Time => Some(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_family(self.mono_font.clone())
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(12.5 * k))
                    .text_color(rgb(p.text))
                    .child(self.sysinfo.time_str.clone())
                    .into_any_element(),
            ),
            IdleNotch::Date => Some(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_family(self.active_font())
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(11.5 * k))
                    .text_color(rgb(p.text))
                    .child(self.sysinfo.date_str.clone())
                    .into_any_element(),
            ),
            IdleNotch::Info => {
                let m = self.sysinfo.metrics;
                let gpu_txt = m.gpu_pct.map(|v| format!("{v}%")).unwrap_or_else(|| "--".to_string());
                let down_col = if self.dark { 0x4ade80 } else { 0x16a34a };
                let up_col = if self.dark { 0x60a5fa } else { 0x2563eb };
                let stat = |tag: &'static str, val: String, tag_col: u32, val_w: f32| {
                    div()
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(2.5 * k))
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(9.0 * k))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(tag_col))
                                .child(tag),
                        )
                        .child(
                            div()
                                .flex_none()
                                .w(px(val_w * k))
                                .font_family(self.mono_font.clone())
                                .text_size(px(10.5 * k))
                                .text_color(rgb(p.text))
                                .whitespace_nowrap()
                                .child(val),
                        )
                };
                Some(
                    div()
                        .size_full()
                        .pl(px(14.0 * k))
                        .pr(px(6.0 * k))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0 * k))
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.0 * k))
                                .child(stat("CPU", format!("{}%", m.cpu_pct), p.dim, 26.0))
                                .child(stat("GPU", gpu_txt, p.dim, 26.0)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(3.0 * k))
                                .child(stat("↓", win::sysinfo::format_rate(m.net_down_bps), down_col, 27.0))
                                .child(stat("↑", win::sysinfo::format_rate(m.net_up_bps), up_col, 27.0)),
                        )
                        .into_any_element(),
                )
            }
        }
    }

    fn mini_visualizer(&self, now: f64, playing: bool, eq_col: u32, k: f32) -> AnyElement {
        let active = playing && !self.settings.reduce_motion;
        match self.settings.visualizer_style {
            VisualizerStyle::Off => div().into_any_element(),
            VisualizerStyle::Bars => {
                let freqs = [6.8_f64, 9.4, 7.6, 11.2];
                let phases = [0.0_f64, 1.4, 2.7, 0.9];
                let mut eq = div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(1.8 * k))
                    .pr(px(2.0 * k));
                for i in 0..4 {
                    let h = if active {
                        let s = (now * freqs[i] + phases[i]).sin() * 0.5 + 0.5;
                        (3.5 + s as f32 * 8.5) * k
                    } else if playing {
                        (5.0 + ((i % 2) as f32) * 3.5) * k
                    } else {
                        3.0 * k
                    };
                    eq = eq.child(div().w(px(2.2 * k)).h(px(h)).rounded_full().bg(rgb(eq_col)));
                }
                eq.into_any_element()
            }
            VisualizerStyle::Blocks => {
                // 4-column x 5-row segmented LED block equalizer
                let freqs = [6.2_f64, 8.9, 7.4, 10.6];
                let phases = [0.2_f64, 1.7, 3.1, 0.8];
                let mut row = div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_end()
                    .h(px(14.0 * k))
                    .gap(px(1.5 * k))
                    .pr(px(2.0 * k));
                for i in 0..4 {
                    let lit: usize = if active {
                        let s1 = (now * freqs[i] + phases[i]).sin();
                        let s2 = (now * (freqs[i] * 0.57) + phases[i] * 1.9).cos();
                        let v = ((s1 * 0.65 + s2 * 0.35) * 0.5 + 0.5).clamp(0.0, 1.0);
                        1 + (v * 4.49) as usize
                    } else if playing {
                        [4, 2, 3, 2][i]
                    } else {
                        1
                    };
                    let mut col = div().flex().flex_col().justify_end().gap(px(1.1 * k));
                    for _ in 0..lit.min(5) {
                        col = col.child(
                            div()
                                .w(px(2.6 * k))
                                .h(px(1.9 * k))
                                .rounded(px(0.55 * k))
                                .bg(rgb(eq_col)),
                        );
                    }
                    row = row.child(col);
                }
                row.into_any_element()
            }
            VisualizerStyle::Wave => {
                let t0 = if active { now as f32 } else { 0.0 };
                let amp_scale = if active { 1.0_f32 } else if playing { 0.55 } else { 0.0 };
                canvas(
                    |_, _, _| {},
                    move |b, _, window, _| {
                        let ox = f32::from(b.origin.x);
                        let oy = f32::from(b.origin.y);
                        let w = f32::from(b.size.width);
                        let h = f32::from(b.size.height);
                        let cy = oy + h * 0.5;
                        let n = 22usize;
                        let pts: Vec<(f32, f32)> = (0..=n)
                            .map(|i| {
                                let u = i as f32 / n as f32;
                                let env = (u * std::f32::consts::PI).sin();
                                let w1 = (u * std::f32::consts::TAU * 1.5 - t0 * 7.5).sin();
                                let w2 = (u * std::f32::consts::TAU * 2.5 + t0 * 4.8).cos() * 0.35;
                                let x = ox + 1.0 + u * (w - 2.0);
                                let y = cy - (w1 + w2) * env * (h * 0.34) * amp_scale;
                                (x, y)
                            })
                            .collect();
                        let hw = vec![(0.85 * k).max(0.7); pts.len()];
                        Self::paint_ribbon(window, &pts, &hw, rgb(eq_col));
                    },
                )
                .flex_none()
                .w(px(20.0 * k))
                .h(px(14.0 * k))
                .mr(px(2.0 * k))
                .into_any_element()
            }
            VisualizerStyle::Dots => {
                let t0 = if active { now } else { 0.0 };
                canvas(
                    |_, _, _| {},
                    move |b, _, window, _| {
                        let ox = f32::from(b.origin.x);
                        let oy = f32::from(b.origin.y);
                        let w = f32::from(b.size.width);
                        let h = f32::from(b.size.height);
                        let freqs = [6.6_f64, 9.2, 7.8, 10.8];
                        let phases = [0.0_f64, 1.3, 2.5, 0.7];
                        let r = (1.35 * k).max(1.0);
                        let step = w / 4.0;
                        for i in 0..4 {
                            let cx = ox + step * (i as f32 + 0.5);
                            let v = if active {
                                ((t0 * freqs[i] + phases[i]).sin() * 0.5 + 0.5) as f32
                            } else if playing {
                                [0.7, 0.4, 0.85, 0.5][i]
                            } else {
                                0.0
                            };
                            let peak_y = oy + h - r - 1.0 - v * (h - r * 2.0 - 2.0);
                            Self::paint_circle(window, cx, peak_y, r, rgb(eq_col));
                            if v > 0.18 {
                                let t1 = peak_y + r * 2.5;
                                if t1 + r <= oy + h {
                                    Self::paint_circle(window, cx, t1, r * 0.85, rgba((eq_col << 8) | 0x70));
                                }
                                let t2 = peak_y + r * 4.8;
                                if t2 + r <= oy + h {
                                    Self::paint_circle(window, cx, t2, r * 0.72, rgba((eq_col << 8) | 0x33));
                                }
                            }
                        }
                    },
                )
                .flex_none()
                .w(px(17.0 * k))
                .h(px(14.0 * k))
                .mr(px(2.0 * k))
                .into_any_element()
            }
            VisualizerStyle::Pulse => {
                let t0 = if active { now as f32 } else { 0.0 };
                canvas(
                    |_, _, _| {},
                    move |b, _, window, _| {
                        let cx = f32::from(b.origin.x) + f32::from(b.size.width) * 0.5;
                        let cy = f32::from(b.origin.y) + f32::from(b.size.height) * 0.5;
                        let max_r = f32::from(b.size.height).min(f32::from(b.size.width)) * 0.44;
                        let pulse = if active { (t0 * 5.2).sin() * 0.5 + 0.5 } else if playing { 0.5 } else { 0.0 };
                        let core_r = (1.9 + pulse * 0.9) * k;
                        Self::paint_circle(window, cx, cy, core_r, rgb(eq_col));
                        if playing {
                            for ring_i in 0..2 {
                                let phase = if active {
                                    (t0 * 1.15 + ring_i as f32 * 0.5).fract()
                                } else {
                                    0.45 + ring_i as f32 * 0.35
                                };
                                let rad = core_r + 1.0 * k + phase * (max_r - core_r).max(1.0);
                                let alpha = ((1.0 - phase).powf(1.2) * 210.0).round() as u32;
                                let segs = 24usize;
                                let pts: Vec<(f32, f32)> = (0..=segs)
                                    .map(|s| {
                                        let a = (s as f32 / segs as f32) * std::f32::consts::TAU;
                                        (cx + a.cos() * rad, cy + a.sin() * rad)
                                    })
                                    .collect();
                                let hw = vec![(0.65 * k).max(0.55); pts.len()];
                                Self::paint_ribbon(window, &pts, &hw, rgba((eq_col << 8) | alpha.min(255)));
                            }
                        }
                    },
                )
                .flex_none()
                .w(px(15.0 * k))
                .h(px(15.0 * k))
                .mr(px(2.0 * k))
                .into_any_element()
            }
        }
    }

    fn mini_content(
        &self,
        now: f64,
        window: &mut Window,
        animate: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let row = self.current_row();
        let title: SharedString = row
            .map(|r| {
                if r.title.is_empty() {
                    r.app.clone()
                } else {
                    r.title.clone()
                }
            })
            .unwrap_or_default()
            .into();
        let hold_mini_cover = self.change.is_some_and(|c| c.waiting_cover(now));
        let thumb = row.and_then(|r| {
            self.pic(&r.cover)
                .or_else(|| if hold_mini_cover { self.pic(&self.leaving_cover) } else { None })
                .or_else(|| self.pic(&r.icon))
        });
        let playing = row.is_some_and(|r| r.playing);
        let eq_col = if self.settings.rusty_theme {
            self.accent()
        } else {
            row.and_then(|r| r.accent).unwrap_or(p.dim)
        };
        let eq = self.mini_visualizer(now, playing, eq_col, k);

        div()
            .size_full()
            .px(px(6.0 * k))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(7.0 * k))
            .child(match thumb {
                Some(t) => div()
                    .size(px(19.0 * k))
                    .flex_none()
                    .child(
                        img(t)
                            .size_full()
                            .rounded(px(6.0 * k))
                            .object_fit(ObjectFit::Cover),
                    )
                    .into_any_element(),
                None => div()
                    .size(px(19.0 * k))
                    .flex_none()
                    .rounded(px(6.0 * k))
                    .bg(rgb(p.chip))
                    .into_any_element(),
            })
            .child(self.scroll_text(
                "mini-title".into(),
                title,
                11.5,
                false,
                p.text,
                &self.active_font(),
                true,
                animate,
                true,
                window,
                cx,
            ))
            .child(eq)
    }
}

impl Render for IslandView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div().size_full().relative();
        let now = self.now();
        let scale = self.scale;

        let p = self.open.value(now) as f32;
        let peek_v = self.peek.value(now) as f32;
        let mini_v = self.mini.value(now) as f32;
        let tuck_v = self.tuck.value(now).clamp(0.0, 1.0) as f32;
        let osd_v = self.osd_anim.value(now) as f32;
        let blur_v = self.blur_anim.value(now).clamp(0.0, 1.0) as f32;

        let seek_style = self.settings.progress_style;
        let music_open_playing = p > 0.5
            && self.island.tab() == Tab::Music
            && self.current_row().is_some_and(|r| r.playing);
        if p < 0.01 || self.island.tab() != Tab::Music {
            self.wash_img.borrow_mut().take();
            self.flip_img.borrow_mut().take();
        }
        let beat_on = music_open_playing && seek_style == ProgressStyle::Comet && !self.settings.reduce_motion;
        if beat_on {
            win::volume::keep_beat_alive();
        }
        let beat_dt = if self.last_beat_t > 0.0 { (now - self.last_beat_t).clamp(0.0, 0.1) as f32 } else { 0.016 };
        self.last_beat_t = now;
        let beat_peak = if beat_on { win::volume::audio_peak() } else { 0.0 };
        self.beat_pulse = self.beat.update(beat_peak, beat_dt);
        let seek_anim = !self.settings.reduce_motion
            && music_open_playing
            && matches!(
                seek_style,
                ProgressStyle::Wave | ProgressStyle::Pixels | ProgressStyle::Comet | ProgressStyle::Hearts
            );
        self.animating = seek_anim
            || self.beat_pulse > 0.005
            || !(self.open.done(now)
                && self.peek.done(now)
                && self.mini.done(now)
                && self.reveal.done(now)
                && self.tuck.done(now)
                && self.oh.done(now)
                && self.play_anim.done(now)
                && self.blur_anim.done(now)
                && self.change.is_none_or(|c| !c.animating(now))
                && self.osd_anim.done(now)
                && self.osd_val.done(now));
        if self.animating {
            window.request_animation_frame();
        }

        // Stay rendered until closing/retract animations finish so hiding retracts smoothly into the top edge.
        let shown_now = self.should_show(now, p, peek_v, mini_v, osd_v);
        if !shown_now {
            if let Some(h) = self.hwnd {
                if self.region[0] != -1 {
                    self.region = [-1, 0, 0, 0, 0, 0, 0];
                    let hwnd_val = h.0 as isize;
                    cx.spawn(async move |_, _| {
                        win::window::clear_region(HWND(hwnd_val as *mut _));
                    })
                    .detach();
                }
                // Nothing is drawn, so take the window out of the window list too (#35): screenshot tools list windows
                // and would otherwise offer the empty, oversized rectangle. The update loop shows it again before
                // anything is due on screen.
                if !win::window::is_concealed() {
                    win::window::wish_concealed(true);
                    let hwnd_val = h.0 as isize;
                    cx.spawn(async move |_, _| {
                        win::window::apply_concealed(HWND(hwnd_val as *mut _));
                    })
                    .detach();
                }
                if self.glass.is_on() {
                    self.glass.set_hidden(self.dark);
                }
            }
            return root;
        }

        let l = self.live_layout(now);
        let k = l.scale;
        let r = geometry::shape(&l, p, peek_v);
        let (top, bottom) = geometry::radii(&l, p, r);
        // The ears are drawn by us, outside the glass: over a translucent backdrop they get the same flat tint fill
        // instead of the glass's refraction, but the curve is part of the notch look on every backdrop.
        let ear = if r.h <= 8.0 {
            0.0
        } else {
            geometry::notch_ear(self.settings.style, k, r)
        };
        let rt = if top > 0.5 { (top * scale).round() as i32 } else { 0 };
        let rb = if bottom > 0.5 { (bottom * scale).round() as i32 } else { 0 };
        let ear_px = if ear > 0.5 && rt == 0 { (ear * scale).round() as i32 } else { 0 };

        if let Some(h) = self.hwnd {
            let max_w = ((l.window.w * scale).round() as i32).max(0);
            let max_h = ((l.window.h * scale).round() as i32).max(0);
            let x0 = ((r.x * scale).round() as i32).clamp(0, max_w);
            let y0 = ((r.y * scale).round() as i32).clamp(0, max_h);
            let x1 = ((r.right() * scale).round() as i32).clamp(x0, max_w);
            let y1 = ((r.bottom() * scale).round() as i32).clamp(y0, max_h);
            let key = [x0, y0, x1, y1, rt, rb, ear_px];
            if key != self.region {
                self.region = key;
                let hwnd_val = h.0 as isize;
                // Off the synchronous render pass: updates the shape a click can land outside of (#23), never
                // what is drawn, which DirectComposition's own alpha governs on its own with no clipping at all.
                cx.spawn(async move |_, _| {
                    win::window::set_shape(HWND(hwnd_val as *mut _), x0, y0, x1, y1, rt, rb, ear_px);
                })
                .detach();
            }
            if self.settings.backdrop != Backdrop::Solid && self.glass.is_on() {
                let (rect, radius) = self.inset_glass_shape(r, (top, bottom));
                let ear = self.glass_ear(r, top);
                self.glass.update(glass::options(self.dark, rect, radius, ear));
            }
        }

        let content_alpha = ((p - 0.45) / 0.45).clamp(0.0, 1.0);
        let blur_alpha = content_alpha * blur_v;
        let has_music_blur = p > 0.5
            && self.island.tab() == Tab::Music
            && !self.show_mic_page()
            && blur_v > 0.45
            && self.current_row().is_some_and(|r| r.blur.is_some());
        let base_bg = fill(
            self.settings.backdrop,
            self.dark,
            self.glass.running(),
            self.settings.rusty_theme,
            self.rusty_look.as_ref(),
        );
        let mut shape = div()
            .id("island")
            .absolute()
            .left(px(r.x))
            .top(px(r.y))
            .w(px(r.w))
            .h(px(r.h))
            .font_family(self.active_font())
            .rounded_tl(px(top))
            .rounded_tr(px(top))
            .rounded_bl(px(bottom))
            .rounded_br(px(bottom))
            .overflow_hidden()
            .text_size(px(12.5 * k))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| {
                let now = this.now();
                let covered = this.island.hidden_by_fullscreen() || this.island.hidden_by_maximized();
                if this.island.mode() == Mode::Open {
                    this.pending_default_tab = true;
                    this.was_open = false;
                    this.island.close();
                    this.mini_flash = now + 0.85;
                    this.mini.retarget(now, 1.0, Spring::OPEN);
                    cx.notify();
                    return;
                }
                let was_tucked = this.island.tucked();
                this.island.toggle_tucked();
                let to = if this.island.tucked() { 1.0 } else { 0.0 };
                this.tuck.retarget(
                    now,
                    to,
                    if to > 0.5 { Spring::CLOSE } else { Spring::OPEN },
                );
                if was_tucked && covered {
                    this.mini_flash = now + 0.85;
                    this.mini.retarget(now, 1.0, Spring::OPEN);
                    if let Some(h) = this.hwnd {
                        win::window::wish_concealed(false);
                        win::window::apply_concealed(h);
                        win::window::force_topmost(h);
                    }
                }
                cx.notify();
            }))
            .on_drag_move::<ExternalPaths>(cx.listener(|this, _, _, cx| {
                if win::shelf::is_dragging() {
                    return;
                }
                let now = this.now();
                this.drag_hover_until = now + 0.35;
                if this.island.tucked() {
                    this.island.set_tucked(false);
                    if this.tuck.target() != 0.0 {
                        this.tuck.retarget(now, 0.0, Spring::OPEN);
                    }
                }
                this.pending_default_tab = false;
                this.island.pointer(now, true);
                this.island.select_tab(Tab::Shelf);
                this.island.reveal_and_open();
                this.was_open = true;
                cx.notify();
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if win::shelf::is_dragging() {
                    return;
                }
                this.drag_hover_until = 0.0;
                this.add_shelf_paths(paths.paths().to_vec(), cx);
            }))
            .on_click(cx.listener(|this, _, window, cx| {
                if this.island.mode() == Mode::Peek {
                    if let Some(id) = this.feed.latest().map(|n| n.id) {
                        this.open_notif(id, window, cx);
                        return;
                    }
                }
                let now = this.now();
                if this.island.mode() == Mode::Closed && this.pending_default_tab {
                    this.pending_default_tab = false;
                    if let Some(def) = this.settings.default_tab() {
                        this.island.select_tab(def);
                    }
                }
                this.island.pointer(now, true);
                this.island.click(now);
                this.was_open = this.island.mode() == Mode::Open;
                cx.notify();
            }));

        if p > 0.5 {
            let body = self.body(now, has_music_blur, window, cx);
            shape = shape.child(
                div()
                    .size_full()
                    .opacity(content_alpha)
                    .px(px(14.0 * k))
                    .pt(px(8.0 * k))
                    .pb(px(12.0 * k))
                    .flex()
                    .flex_col()
                    .gap(px(6.0 * k))
                    .child(self.tab_bar(has_music_blur, cx))
                    // the body takes the overflow while the panel is still growing, so the tabs stay put
                    .child(div().flex_1().min_h(px(0.)).flex().flex_col().child(body)),
            );
        } else if peek_v > 0.5 {
            if let Some(n) = self.feed.latest() {
                let n = n.clone();
                let peek_alpha = ((peek_v - 0.45) / 0.45).clamp(0.0, 1.0);
                shape = shape.child(
                    div()
                        .size_full()
                        .opacity(peek_alpha)
                        .p(px(5.0 * k))
                        .child(self.notif_card(window, &n, true, cx)),
                );
            }
        } else if osd_v > 0.5 {
            let osd_alpha = ((osd_v - 0.45) / 0.45).clamp(0.0, 1.0);
            shape = shape.child(
                div()
                    .size_full()
                    .opacity(osd_alpha)
                    .child(self.osd_content(now)),
            );
        } else if tuck_v >= 0.5 {
        } else if mini_v > 0.5 && (!self.island.hidden() || self.island.hidden_soft()) {
            let rev_alpha = if self.island.hidden() {
                1.0
            } else {
                ((self.reveal.value(now) as f32 - 0.35) / 0.55).clamp(0.0, 1.0)
            };
            let mini_alpha = ((mini_v - 0.45) / 0.45).clamp(0.0, 1.0)
                * (1.0 - tuck_v * 2.0).clamp(0.0, 1.0)
                * rev_alpha;
            let content = if self.settings.idle_mode != IdleMode::Always && now < self.timer_done_until {
                self.timer_done_content(cx).into_any_element()
            } else if self.music_mini_active(now) {
                self.mini_content(now, window, true, cx).into_any_element()
            } else if let Some(t) = self.countdown().filter(|_| self.settings.idle_mode != IdleMode::Always) {
                self.timer_mini_content(t, now).into_any_element()
            } else if let Some(ev) = self.upcoming_event().filter(|_| self.settings.idle_mode != IdleMode::Always) {
                self.upcoming_mini_content(&ev, window, true, cx)
                    .into_any_element()
            } else if self.current_row().is_some() {
                self.mini_content(now, window, true, cx).into_any_element()
            } else {
                div().into_any_element()
            };
            shape = shape.child(div().size_full().opacity(mini_alpha).child(content));
        } else if !self.island.hidden() {
            let rev_alpha = ((self.reveal.value(now) as f32 - 0.35) / 0.55).clamp(0.0, 1.0);
            if let Some(idle) = self.idle_content() {
                shape = shape.child(
                    div()
                        .size_full()
                        .opacity((1.0 - p).clamp(0.0, 1.0) * (1.0 - tuck_v * 2.0).clamp(0.0, 1.0) * rev_alpha)
                        .child(idle),
                );
            }
        }

        // One background for the whole silhouette — body, ears and corner tabs alike — so the theme
        // tint and the music wash share the same anti-aliased outline with no Win32 region clipping (#23, #29).
        let ear_pad = if ear > 0.5 && rt == 0 { ear } else { 0.0 };
        let top_r = if rt == 0 { 0.0 } else { top };
        let wash = if p > 0.5 && self.island.tab() == Tab::Music && blur_alpha > 0.005 {
            self.music_wash(blur_alpha, r.w + ear_pad * 2.0, r.h, ear_pad, top_r, bottom, window)
        } else {
            None
        };
        let mut bg = div()
            .absolute()
            .left(px(r.x - ear_pad))
            .top(px(r.y))
            .w(px(r.w + ear_pad * 2.0))
            .h(px(r.h));
        if wash.is_none() || blur_alpha < 0.99 {
            bg = bg.child(Self::silhouette(base_bg, ear_pad, top_r, bottom));
        }
        if let Some(wash) = wash {
            bg = bg.child(wash);
        }
        root.child(bg).child(shape)
    }
}
