//! The island's window and view: turns `island-core`'s decisions into pixels.
//!
//! Frames: while anything moves, `render` asks for the next frame itself (`request_animation_frame`), so the motion is
//! paced by the display (60, 120, 144 Hz) and not by a timer. A 8 ms poll only reads the pointer and the other inputs and
//! asks for a frame when something changed.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use gpui_kit::*;
use gpui::prelude::FluentBuilder;
use island_core::clipboard::{History, preview};
use island_core::cover::{Cover, Rect};
use island_core::geometry::{self, Layout, RectF};
use island_core::media::{self, AppFilter, AutoPause};
use island_core::motion::{Anim, Spring};
use island_core::notifications::{Feed, ago};
use island_core::settings::{Backdrop, Monitor, Settings, Style};
use island_core::state::{Island, Mode, Tab, Timing};
use windows::Win32::Foundation::HWND;

use crate::win::{self, Event, media::{Cmd, Row}, unix_now};

const ACCENT: u32 = 0xffa31a;
const BADGE_FG: u32 = 0x1a1204;

/// The island's colors for one appearance. Dark is the hardware-notch look; light keeps the same shapes and accents on a
/// pale fill, for a light Windows theme or rustyfiles' light theme.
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
}

fn palette(dark: bool) -> Pal {
    if dark {
        Pal {
            text: 0xf2f2f5, dim: 0x9a9aa6, chip: 0x23232b,
            card: 0xffffff12, hover: 0xffffff14, ctl: 0xffffff22,
            track: 0xffffff26, prog: 0xffffffd8, search: 0xffffff1a, sep: 0xffffff30,
            chip_on_bg: 0xffffffe6, chip_on_text: 0x111114, chip_off_bg: 0xffffff14,
            toggle_border: 0xffffff60,
        }
    } else {
        Pal {
            text: 0x1c1c22, dim: 0x62626e, chip: 0xe4e4ea,
            card: 0x0000000d, hover: 0x00000012, ctl: 0x0000001f,
            track: 0x00000026, prog: 0x000000cc, search: 0x00000010, sep: 0x00000026,
            chip_on_bg: 0x1c1c22e0, chip_on_text: 0xf2f2f5, chip_off_bg: 0x0000000d,
            toggle_border: 0x00000050,
        }
    }
}

pub fn settings_path() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var_os("APPDATA")?).join("rustyisland").join("settings.toml"))
}

fn history_path() -> Option<std::path::PathBuf> {
    Some(settings_path()?.with_file_name("clipboard.json"))
}

fn load_settings() -> Settings {
    let Some(path) = settings_path() else { return Settings::default() };
    match std::fs::read_to_string(&path) {
        Ok(text) => match Settings::parse(&text) {
            Ok(s) => s,
            Err(e) => {
                win::log::log(&format!("settings.toml not read ({e}); using the defaults"));
                Settings::default()
            }
        },
        Err(_) => {
            // first run: an always-on overlay is expected to be there after a restart, so it starts with Windows (switchable in
            // its settings); and the file is written so that there is something to edit
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let s = Settings { start_with_windows: true, ..Settings::default() };
            let _ = std::fs::write(&path, s.to_toml());
            win::startup::set(true);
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
        hide_on_fullscreen: s.hide_on_fullscreen,
        hide_on_maximized: s.hide_on_maximized,
    }
}

/// The window itself is always see-through: the island's shape is the only thing drawn in it, and the backdrop is
/// rf-glass' own layer behind it (or the fill alone for Solid), never a DWM material that would fill the whole window.
fn appearance(_b: Backdrop) -> WindowBackgroundAppearance {
    WindowBackgroundAppearance::Transparent
}

/// The island's fill. Glass backdrops need it see-through — the rf-glass layer behind does the frosting, so the fill is
/// only a light tint for text contrast; anything more just paints over the glass.
fn fill(b: Backdrop, dark: bool) -> Rgba {
    match (b, dark) {
        (Backdrop::Solid, true) => rgba(0x0b0b0eff),
        (Backdrop::Solid, false) => rgba(0xf5f5f8ff),
        (Backdrop::HyperGlass, true) => rgba(0x0b0b0e66),
        (Backdrop::HyperGlass, false) => rgba(0xffffff80),
        (Backdrop::Acrylic, true) => rgba(0x0b0b0e80),
        (Backdrop::Acrylic, false) => rgba(0xffffff99),
        (Backdrop::Mica, true) => rgba(0x16161b99),
        (Backdrop::Mica, false) => rgba(0xf2f2f6a6),
        (Backdrop::MicaAlt, true) => rgba(0x10101599),
        (Backdrop::MicaAlt, false) => rgba(0xebebf0a6),
    }
}

/// What each glass backdrop asks rf-glass for: the look (frost, tint, refraction, saturation) and, for Acrylic, the engine's
/// own frosted blur. The rim band is off on every edge: the island's outline is the shape's, not a bright frame.
fn glass_look(b: Backdrop, hwnd: isize) {
    use rf_glass::{GlassEffects, LookParams};
    let look = match b {
        Backdrop::Mica => LookParams { frost: 20.0, tint: 85.0, refraction: 30.0, saturation: 55.0 },
        Backdrop::MicaAlt => LookParams { frost: 30.0, tint: 65.0, refraction: 45.0, saturation: 58.0 },
        Backdrop::Acrylic => LookParams { frost: 70.0, tint: 55.0, refraction: 55.0, saturation: 45.0 },
        _ => LookParams::DEFAULT,
    };
    rf_glass::set_look(look);
    rf_glass::set_effects(hwnd, GlassEffects { acrylic: if b == Backdrop::Acrylic { 1.0 } else { 0.0 }, rim_edges: [0.0; 4], ..Default::default() });
}

/// rustyfiles passes `--theme light|dark|black|system` (and `--lang`) when it opens the island; without them the island
/// follows Windows' own light/dark setting.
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

/// rustyfiles can pass `--quit-with <pid>`: the island leaves when that process does.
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
    override_dark.unwrap_or_else(|| matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark))
}

pub fn run() {
    win::log::install_panic_hook();
    let quit = std::env::args().any(|a| a == "--quit");
    let Some(_guard) = win::instance::acquire(quit) else { return };
    win::log::log("start");
    let theme = theme_arg();
    let owner_pid = owner_arg();
    gpui_kit::application().with_assets(gpui_kit::assets::AllAssets).run(move |cx| {
        gpui_kit::init(cx);
        let settings = load_settings();
        let Some(display) = cx.primary_display() else {
            win::log::log("no display");
            return;
        };
        let b = display.bounds();
        let m = RectF::new(f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height));
        let layout = geometry::layout(settings.style, settings.size_percent, settings.pill_gap, m);
        let w = layout.window;
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds { origin: point(px(w.x), px(w.y)), size: size(px(w.w), px(w.h)) })),
            titlebar: None,
            focus: false,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: appearance(settings.backdrop),
            ..Default::default()
        };
        match gpui_kit::open_window(options, cx, move |window, cx| cx.new(|cx| IslandView::new(settings, layout, m, theme, owner_pid, window, cx))) {
            Ok(_) => win::log::log("window open"),
            Err(e) => win::log::log(&format!("window failed: {e}")),
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipView {
    All,
    Snippets,
}

struct IslandView {
    settings: Settings,
    island: Island,
    layout: Layout,
    monitor: RectF,
    /// The island's monitor in physical px.
    mon_phys: Rect,
    scale: f32,
    hwnd: Option<HWND>,
    /// `--theme`'s answer: Some(dark) pins it, None follows Windows.
    theme: Option<bool>,
    /// `--quit-with`'s pid: watched instead of the settings' process name.
    owner_pid: Option<u32>,
    owner: Option<win::owner::OwnerWatch>,
    last_owner_check: f64,
    dark: bool,
    pal: Pal,
    start: Instant,
    open: Anim,
    peek: Anim,
    mini: Anim,
    oh: Anim,
    animating: bool,
    last_cover_check: f64,
    last_top_check: f64,
    click_through: bool,
    /// The rf-glass engine holds this window's glass (a glass backdrop is on).
    glass: bool,
    /// The options last sent to the engine; sent again only when they change.
    glass_last: Option<rf_glass::GlassOptions>,
    last_glass_log: f64,
    /// The player filter's editor is unfolded under its one button.
    filter_editing: bool,
    /// The mini player is shown until this time (seconds) after a song change, even while paused.
    mini_flash: f64,
    /// The (app, title, artist) of the player last seen, to notice a song change.
    last_sig: Option<(String, String, String)>,
    feed: Feed,
    history: History,
    clip_view: ClipView,
    search: String,
    searching: bool,
    focus: FocusHandle,
    rx: Receiver<Event>,
    media_cmd: Sender<Cmd>,
    rows: Vec<Row>,
    autopause: AutoPause,
    filter: AppFilter,
    toast_access: Option<bool>,
    imgs: HashMap<usize, (Arc<win::image::Raw>, Arc<RenderImage>)>,
    /// Small copies of the same pictures for washing the island's background: a 256 px cover stretched over the whole
    /// island still shows its pixels, a ~96 px one does not.
    bgs: HashMap<usize, Arc<RenderImage>>,
    toast_icons: HashMap<u32, Arc<win::image::Raw>>,
    volume: f32,
    drag_vol: Option<f32>,
    row_at: Instant,
    seek_b: Rc<Cell<Bounds<Pixels>>>,
    vol_b: Rc<Cell<Bounds<Pixels>>>,
    /// Measured boxes of the scrolling texts, by their id (filled during layout, read next frame).
    mq_boxes: std::cell::RefCell<HashMap<String, Rc<Cell<Bounds<Pixels>>>>>,
}

impl IslandView {
    fn new(settings: Settings, layout: Layout, monitor: RectF, theme: Option<bool>, owner_pid: Option<u32>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hwnd = win::window::hwnd(window);
        let dark = dark_now(window, theme);
        win::log::log(&format!("hwnd {:?}, scale {}, theme {}", hwnd.map(|h| h.0 as usize), window.scale_factor(), if theme.is_some() { "arg" } else { "system" }));
        if let Some(h) = hwnd {
            win::window::make_overlay(h);
            win::window::dwm_frame(h);
            win::window::set_click_through(h, true);
        }
        // every glass backdrop is rf-glass' live glass, each with its own look; Solid is the plain fill alone
        let glass = settings.backdrop != Backdrop::Solid;
        if let (true, Some(h)) = (glass, hwnd) {
            let ok = rf_glass::attach_with(h.0 as isize, rf_glass::GlassOptions::window(dark));
            win::log::log(&format!("glass attach: {ok}"));
            glass_look(settings.backdrop, h.0 as isize);
        }
        let mut island = Island::new(timing(&settings));
        let mut tabs = settings.tabs();
        tabs.push(Tab::Settings);
        island.set_available(&tabs);

        let (tx, rx) = channel();
        win::instance::listen(tx.clone());
        win::clipboard::spawn(tx.clone());
        win::toasts::spawn(tx.clone());
        let media_cmd = win::media::spawn(tx);
        win::CLIPBOARD_ON.store(settings.clipboard, Ordering::Relaxed);
        win::TOASTS_ON.store(settings.notifications, Ordering::Relaxed);
        win::MUSIC_ON.store(settings.music, Ordering::Relaxed);

        // kept on disk only when the user turned that on: copied text can be a password
        let history = if settings.clipboard_persist {
            history_path()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .map(|t| History::from_json(&t, settings.clipboard_max as usize))
                .unwrap_or_default()
        } else {
            History::new()
        };

        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(8)).await;
                if this.update_in(cx, |this, window, cx| this.poll(window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        let k = layout.scale as f64;
        IslandView {
            island,
            layout,
            monitor,
            mon_phys: Rect::new((monitor.x * window.scale_factor()).round() as i32, (monitor.y * window.scale_factor()).round() as i32, (monitor.right() * window.scale_factor()).round() as i32, (monitor.bottom() * window.scale_factor()).round() as i32),
            scale: window.scale_factor(),
            hwnd,
            theme,
            owner_pid,
            owner: Self::owner_for(owner_pid, &settings),
            last_owner_check: 0.0,
            dark,
            pal: palette(dark),
            start: Instant::now(),
            open: Anim::new(0.0, Spring::CLOSE),
            peek: Anim::new(0.0, Spring::SNAP),
            mini: Anim::new(0.0, Spring::SNAP),
            oh: Anim::new(geometry::open_height(Tab::Music, 1) as f64 * k, Spring::OPEN),
            animating: false,
            last_cover_check: -1.0,
            last_top_check: 0.0,
            click_through: true,
            glass,
            glass_last: None,
            last_glass_log: 0.0,
            filter_editing: false,
            mini_flash: 0.0,
            last_sig: None,
            feed: Feed::new(50),
            history,
            clip_view: ClipView::All,
            search: String::new(),
            searching: false,
            focus: cx.focus_handle(),
            rx,
            media_cmd,
            rows: Vec::new(),
            autopause: AutoPause::new(),
            filter: settings.music_app_filter(),
            toast_access: None,
            imgs: HashMap::new(),
            bgs: HashMap::new(),
            toast_icons: HashMap::new(),
            volume: 0.5,
            drag_vol: None,
            row_at: Instant::now(),
            seek_b: Rc::new(Cell::new(Bounds::default())),
            vol_b: Rc::new(Cell::new(Bounds::default())),
            mq_boxes: std::cell::RefCell::new(HashMap::new()),
            settings,
        }
    }

    /// What to watch for "close with the launcher": the `--quit-with` pid wins, else every rustyfiles.exe while the switch is on.
    fn owner_for(owner_pid: Option<u32>, s: &Settings) -> Option<win::owner::OwnerWatch> {
        owner_pid.map(win::owner::OwnerWatch::pid).or_else(|| s.close_with_rustyfiles.then(|| win::owner::OwnerWatch::exe("rustyfiles.exe")))
    }

    fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    // ------------------------------------------------------------------ inputs

    fn poll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.now();
        // the window's own scale, once Windows has moved it to a monitor with another one
        let ws = window.scale_factor();
        if (ws - self.scale).abs() > 0.001 {
            let (m, _) = (self.mon_phys, ());
            self.set_monitor(m, ws);
        }
        let scale = self.scale;
        let mut changed = self.drain(now, window, cx);

        // Windows' light/dark flip (or a --theme arg): the palette follows
        let dark = dark_now(window, self.theme);
        if dark != self.dark {
            self.dark = dark;
            self.pal = palette(dark);
            if self.glass && let Some(h) = self.hwnd {
                rf_glass::set_dark(h.0 as isize, dark);
            }
            changed = true;
        }

        // full screen / maximized: asked a few times a second, not every frame
        if now - self.last_cover_check > 0.4 {
            self.last_cover_check = now;
            let mon = self.mon_phys;
            let cover = win::cover::current(Some(mon));
            let before = self.island.visible();
            self.island.fullscreen(cover == Cover::FullScreen);
            self.island.maximized(cover == Cover::Maximized);
            changed |= before != self.island.visible();
        }
        // the launcher is gone and the island was asked to go with it
        if now - self.last_owner_check > 1.0 {
            self.last_owner_check = now;
            if self.owner.as_mut().is_some_and(|o| o.gone()) {
                cx.quit();
                return;
            }
        }
        // the glass engine's health, logged now and then (a failed glass leaves no other trace)
        if self.glass && now - self.last_glass_log > 2.0 {
            self.last_glass_log = now;
            if let Some(h) = self.hwnd {
                win::log::log(&format!("glass: {:?} capture {:?}", rf_glass::state(h.0 as isize), rf_glass::capture_mode()));
            }
        }
        // another program's window can take the top of the stack: say it again now and then
        if now - self.last_top_check > 1.0 {
            self.last_top_check = now;
            if let Some(h) = self.hwnd {
                win::window::keep_on_top(h);
            }
        }

        // where the pointer is, in logical screen px
        let cursor = win::window::cursor();
        let (px_, py_) = cursor.map(|(x, y)| (x as f32 / scale, y as f32 / scale)).unwrap_or((-1.0, -1.0));
        if self.settings.monitor == Monitor::FollowPointer && self.island.mode() == Mode::Closed && cursor.is_some_and(|c| c.1 <= self.mon_phys.top + 1) {
            changed |= self.follow_pointer(cursor.unwrap_or((0, 0)));
        }
        let scale = self.scale;
        let (px_, py_) = cursor.map(|(x, y)| (x as f32 / scale, y as f32 / scale)).unwrap_or((px_, py_));
        // the hit shape keeps the real closed rect: while hidden only the thin wake strip reveals, once revealed the
        // whole (growing) shape keeps it — the strip is what is SEEN, not an invisible tall zone
        let l = self.hit_layout(now);
        let shape = Self::on_screen(&l, geometry::shape(&l, self.open.value(now) as f32, self.peek.value(now) as f32));
        let wake = geometry::wake_zone(&l);
        let hidden = self.island.hidden();
        let revealed = self.island.revealed();
        let inside = match self.island.mode() {
            Mode::Open => shape.contains(px_, py_) || (hidden && wake.contains(px_, py_)),
            _ if hidden && !revealed => wake.contains(px_, py_),
            _ => wake.contains(px_, py_) || shape.contains(px_, py_),
        };
        let mode_before = self.island.mode();
        let visible_before = self.island.visible();
        self.island.pointer(now, inside);
        self.island.tick(now);
        changed |= mode_before != self.island.mode() || visible_before != self.island.visible();
        if self.searching && self.island.mode() != Mode::Open {
            self.end_search();
        }

        // targets of the springs
        let t = self.island.target();
        let (open_to, peek_to) = (if t.open { 1.0 } else { 0.0 }, if t.peek { 1.0 } else { 0.0 });
        if self.open.target() != open_to {
            self.open.retarget(now, open_to, if t.open { Spring::OPEN } else { Spring::CLOSE });
            changed = true;
        }
        if self.peek.target() != peek_to {
            self.peek.retarget(now, peek_to, Spring::SNAP);
            changed = true;
        }
        let mini_to = if self.mini_active() { 1.0 } else { 0.0 };
        if self.mini.target() != mini_to {
            self.mini.retarget(now, mini_to, Spring::SNAP);
            changed = true;
        }
        let oh_to = (geometry::open_height(self.island.tab(), self.rows_in_tab()) * self.layout.scale) as f64;
        if (self.oh.target() - oh_to).abs() > 0.5 {
            self.oh.retarget(now, oh_to, Spring::OPEN);
            changed = true;
        }

        // clicks reach the island only while the pointer is on its shape
        let want_through = !t.visible || !shape.contains(px_, py_);
        if want_through != self.click_through {
            self.click_through = want_through;
            if let Some(h) = self.hwnd {
                win::window::set_click_through(h, want_through);
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn drain(&mut self, now: f64, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        while let Ok(ev) = self.rx.try_recv() {
            changed = true;
            match ev {
                Event::Clip(text) => {
                    if self.history.push(&text, unix_now(), self.settings.clipboard_max as usize) {
                        self.save_history();
                    }
                }
                Event::Toast(n, icon) => {
                    let id = n.id;
                    if self.settings.notifications && self.feed.push(n) {
                        if let Some(i) = icon {
                            self.keep_img(&i);
                            self.toast_icons.insert(id, i);
                        }
                        self.island.notification(now);
                    }
                }
                Event::Volume(v) => {
                    if self.drag_vol.is_none() {
                        self.volume = v;
                    }
                }
                Event::ToastAccess(ok) => self.toast_access = Some(ok),
                Event::Media(rows) => {
                    for r in &rows {
                        for raw in [&r.cover, &r.blur, &r.icon].into_iter().flatten() {
                            self.keep_img(raw);
                        }
                    }
                    let live: Vec<usize> = rows
                        .iter()
                        .flat_map(|r| [&r.cover, &r.blur, &r.icon])
                        .flatten()
                        .map(|a| Arc::as_ptr(a) as usize)
                        .chain(self.toast_icons.values().map(|a| Arc::as_ptr(a) as usize))
                        .collect();
                    self.imgs.retain(|k, _| live.contains(k));
                    self.bgs.retain(|k, _| live.contains(k));
                    self.rows = rows;
                    self.row_at = Instant::now();
                    // a different song on the shown player: flash the mini player for a few seconds, even while paused
                    let sig = self.current_row().map(|r| (r.app.clone(), r.title.clone(), r.artist.clone()));
                    if sig != self.last_sig {
                        if self.last_sig.is_some() && self.settings.mini_on_change {
                            self.mini_flash = now + 6.0;
                        }
                        self.last_sig = sig;
                    }
                    let sessions = self.sessions();
                    let stop = self.autopause.update(&sessions, self.settings.music_pause_others);
                    if !stop.is_empty() {
                        let _ = self.media_cmd.send(Cmd::Pause(stop));
                    }
                }
                Event::OpenSettings => {
                    self.island.select_tab(Tab::Settings);
                    self.island.click(now);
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

    fn keep_img(&mut self, raw: &Arc<win::image::Raw>) {
        let key = Arc::as_ptr(raw) as usize;
        if self.imgs.contains_key(&key) {
            return;
        }
        if let Some(buf) = image::RgbaImage::from_raw(raw.w, raw.h, raw.bgra.clone()) {
            self.imgs.insert(key, (raw.clone(), Arc::new(RenderImage::new(vec![image::Frame::new(buf.clone())]))));
            let small = image::imageops::thumbnail(&buf, 96, 96);
            self.bgs.insert(key, Arc::new(RenderImage::new(vec![image::Frame::new(small)])));
        }
    }

    fn pic(&self, raw: &Option<Arc<win::image::Raw>>) -> Option<Arc<RenderImage>> {
        raw.as_ref().and_then(|r| self.imgs.get(&(Arc::as_ptr(r) as usize))).map(|(_, i)| i.clone())
    }

    /// The small copy of a picture, for the island's background wash.
    fn pic_bg(&self, raw: &Option<Arc<win::image::Raw>>) -> Option<Arc<RenderImage>> {
        raw.as_ref().and_then(|r| self.bgs.get(&(Arc::as_ptr(r) as usize)).cloned())
    }

    fn sessions(&self) -> Vec<media::Session> {
        self.rows
            .iter()
            .map(|r| media::Session { app: r.app.clone(), title: r.title.clone(), artist: r.artist.clone(), playing: r.playing, since: r.since })
            .collect()
    }

    /// The player the music tab shows, if the music feature is on and the filter lets one through.
    fn current_row(&self) -> Option<&Row> {
        if !self.settings.music {
            return None;
        }
        let sessions = self.sessions();
        let app = media::pick(&sessions, &self.filter)?.app.clone();
        self.rows.iter().find(|r| r.app == app)
    }

    /// The closed island turns into a small player while a song plays — or for a few seconds after the song changes.
    fn mini_active(&self) -> bool {
        let Some(r) = self.current_row() else { return false };
        r.playing || (self.settings.mini_on_change && self.now() < self.mini_flash)
    }

    fn rows_in_tab(&self) -> usize {
        match self.island.tab() {
            Tab::Notifications => self.feed.len(),
            Tab::Clipboard => self.clip_entries().len(),
            _ => 1,
        }
    }

    fn clip_entries(&self) -> Vec<island_core::clipboard::Entry> {
        self.history
            .view(&self.search)
            .into_iter()
            .filter(|e| self.clip_view == ClipView::All || e.pinned)
            .cloned()
            .collect()
    }

    fn save_history(&self) {
        if self.settings.clipboard_persist {
            if let Some(p) = history_path() {
                let _ = std::fs::write(p, self.history.to_json());
            }
        }
    }

    // ------------------------------------------------------------------ geometry

    /// The layout as it is this frame: the closed shape is the mini player while a song plays, the open one as tall as its tab.
    /// `strip`: while the island is hidden but revealed, the closed shape is the thin wake strip it grows out of.
    fn live(&self, now: f64, strip: bool) -> Layout {
        let mut l = self.layout;
        if strip && self.island.hidden() && self.island.revealed() {
            // the island answers the pointer as the wake strip; the open/peek animation grows it from there, so the
            // hidden -> shown transition is one continuous motion instead of a pop
            let w = geometry::wake_zone(&l);
            l.closed = RectF::new(l.closed.x, w.y - l.window.y, l.closed.w, w.h);
            l.mini = l.closed;
        }
        l.closed = RectF::lerp(l.closed, l.mini, self.mini.value(now) as f32);
        let h = (self.oh.value(now) as f32).clamp(40.0, l.open.h);
        l.open = RectF::new(l.open.x, l.open.y, l.open.w, h);
        l
    }

    fn live_layout(&self, now: f64) -> Layout {
        self.live(now, true)
    }

    /// The layout for hit-testing: never the strip, so the reveal zone stays the thin top strip while hidden.
    fn hit_layout(&self, now: f64) -> Layout {
        self.live(now, false)
    }

    /// Attaches or detaches the rf-glass engine as the backdrop changes, and re-tints it on a theme flip.
    fn set_glass(&mut self, h: HWND, on: bool, dark: bool) {
        let hwnd = h.0 as isize;
        if on {
            if !self.glass {
                rf_glass::attach_with(hwnd, rf_glass::GlassOptions::window(dark));
                self.glass = true;
                self.glass_last = None;
            }
            rf_glass::set_dark(hwnd, dark);
            glass_look(self.settings.backdrop, hwnd);
        } else if self.glass {
            rf_glass::detach(hwnd);
            self.glass = false;
            self.glass_last = None;
        }
    }

    /// The engine's options for this frame: the island's shape in device px. The notch's top corners are square, so its
    /// glass shape is lifted one radius above the island — the rounding lands off screen and the top stays flush. An
    /// invisible island gets an empty shape: the engine keeps running but draws nothing.
    fn glass_options(&self, now: f64) -> rf_glass::GlassOptions {
        let base = rf_glass::GlassOptions { dark: self.dark, radius_px: None, cut_corners: true, shape: None, shadow: None };
        if !self.island.visible() {
            return rf_glass::GlassOptions { shape: Some([0.0; 4]), ..base };
        }
        let l = self.live_layout(now);
        let p = self.open.value(now) as f32;
        let r = geometry::shape(&l, p, self.peek.value(now) as f32);
        let (_, bottom) = geometry::radii(&l, p, r);
        let rad = bottom * self.scale;
        let (y, h) = if self.settings.style == Style::Notch { (r.y * self.scale - rad, r.h * self.scale + rad) } else { (r.y * self.scale, r.h * self.scale) };
        rf_glass::GlassOptions { radius_px: Some(rad.max(0.0)), shape: Some([r.x * self.scale, y, r.w * self.scale, h]), ..base }
    }

    /// Sends the engine the frame's shape when it changed (the open animation moves it every frame; the engine's shape
    /// path is built for exactly that and costs no new capture).
    fn sync_glass(&mut self) {
        let Some(h) = self.hwnd else { return };
        if !self.glass {
            return;
        }
        let opts = self.glass_options(self.now());
        if self.glass_last != Some(opts) {
            self.glass_last = Some(opts);
            rf_glass::set_options(h.0 as isize, opts);
        }
    }

    fn on_screen(l: &Layout, r: RectF) -> RectF {
        RectF::new(l.window.x + r.x, l.window.y + r.y, r.w, r.h)
    }

    /// The island goes to the monitor the pointer reached the top edge on (physical px in, `mon_phys` and the layout out).
    fn follow_pointer(&mut self, cursor: (i32, i32)) -> bool {
        let Some((rect, scale)) = win::window::monitor_at(cursor.0, cursor.1) else { return false };
        let rect = Rect::new(rect.0, rect.1, rect.2, rect.3);
        if rect == self.mon_phys {
            return false;
        }
        self.set_monitor(rect, scale);
        true
    }

    fn set_monitor(&mut self, rect: Rect, scale: f32) {
        self.mon_phys = rect;
        self.scale = scale;
        self.monitor = RectF::new(rect.left as f32 / scale, rect.top as f32 / scale, (rect.right - rect.left) as f32 / scale, (rect.bottom - rect.top) as f32 / scale);
        self.layout = geometry::layout(self.settings.style, self.settings.size_percent, self.settings.pill_gap, self.monitor);
        self.place_window();
    }

    /// The window sits at the top centre of the island's monitor (physical px; the window itself is sized by the layout).
    fn place_window(&self) {
        let Some(h) = self.hwnd else { return };
        let (w, scale) = (self.layout.window, self.scale);
        let (pw, ph) = ((w.w * scale).round() as i32, (w.h * scale).round() as i32);
        let m = self.mon_phys;
        let x = m.left + ((m.right - m.left) - pw) / 2;
        match win::window::placement(h) {
            Some(cur) if cur == (x, m.top, pw, ph) => {}
            _ => win::window::place(h, x, m.top, pw, ph),
        }
    }

    /// New settings in effect: written to disk, and the window follows.
    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>, f: impl FnOnce(&mut Settings)) {
        let before = self.settings.clone();
        f(&mut self.settings);
        self.settings = self.settings.clone().sanitized();
        save_settings(&self.settings);
        let s = self.settings.clone();
        self.island.timing = timing(&s);
        let mut tabs = s.tabs();
        tabs.push(Tab::Settings);
        self.island.set_available(&tabs);
        self.filter = s.music_app_filter();
        win::CLIPBOARD_ON.store(s.clipboard, Ordering::Relaxed);
        win::TOASTS_ON.store(s.notifications, Ordering::Relaxed);
        win::MUSIC_ON.store(s.music, Ordering::Relaxed);
        if !s.music {
            self.filter_editing = false;
        }
        if s.backdrop != before.backdrop {
            window.set_background_appearance(appearance(s.backdrop));
            if let Some(h) = self.hwnd {
                win::window::dwm_frame(h);
                self.set_glass(h, s.backdrop != Backdrop::Solid, self.dark);
            }
        }
        if s.close_with_rustyfiles != before.close_with_rustyfiles {
            self.owner = Self::owner_for(self.owner_pid, &s);
        }
        if s.start_with_windows != before.start_with_windows {
            win::startup::set(s.start_with_windows);
        }
        if (s.style, s.size_percent, s.pill_gap) != (before.style, before.size_percent, before.pill_gap) {
            self.layout = geometry::layout(s.style, s.size_percent, s.pill_gap, self.monitor);
            self.place_window();
        }
        cx.notify();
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

    fn icon(path: &'static str, size: f32, color: u32) -> Svg {
        svg().path(path).size(px(size)).flex_none().text_color(rgb(color))
    }

    fn tab_icon(&self, tab: Tab, path: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let on = self.island.tab() == tab;
        div()
            .id(path)
            .w(px(28.0 * k))
            .h(px(26.0 * k))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(2.0 * k))
            .cursor_pointer()
            .child(Self::icon(path, 15.0 * k, if on { p.text } else { p.dim }))
            .child(div().size(px(3.0 * k)).rounded_full().bg(rgb(if on { p.text } else { 0x00000000 })).opacity(if on { 1.0 } else { 0.0 }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.island.select_tab(tab);
                cx.notify();
            }))
    }

    fn tab_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let pinned = self.island.pinned();
        let mut icons = div().flex().flex_row().items_center().gap(px(4.0 * k));
        for tab in self.settings.tabs() {
            let path = match tab {
                Tab::Music => "icons/music.svg",
                Tab::Notifications => "icons/bell.svg",
                Tab::Clipboard => "icons/clipboard.svg",
                Tab::Settings => "icons/settings.svg",
            };
            icons = icons.child(self.tab_icon(tab, path, cx));
        }
        icons = icons.child(div().w(px(1.0)).h(px(12.0 * k)).mx(px(4.0 * k)).bg(rgba(self.pal.sep))).child(self.tab_icon(Tab::Settings, "icons/settings.svg", cx));
        div()
            .w_full()
            .h(px(30.0 * k))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .relative()
            .child(
                // the dot at the left pins the island open
                div()
                    .id("pin")
                    .absolute()
                    .left(px(0.0))
                    .top(px(9.0 * k))
                    .size(px(8.0 * k))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(rgba(if pinned { 0xffa31aff } else { self.pal.sep }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let now = this.now();
                        this.island.toggle_pin(now);
                        cx.notify();
                    })),
            )
            .child(icons)
    }

    fn body(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match self.island.tab() {
            Tab::Music => self.music_body(window, cx).into_any_element(),
            Tab::Notifications => self.notifications_body(window, cx).into_any_element(),
            Tab::Clipboard => self.clipboard_body(window, cx).into_any_element(),
            Tab::Settings => self.settings_body(cx).into_any_element(),
        }
    }

    fn music_body(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let Some(row) = self.current_row().cloned() else {
            return div().flex_1().flex().items_center().justify_center().text_color(rgb(p.dim)).child("Nothing is playing");
        };
        let pos = if row.playing {
            (row.position + self.row_at.elapsed().as_secs_f64()).min(if row.duration > 0.0 { row.duration } else { f64::MAX })
        } else {
            row.position
        };
        let frac = media::progress(pos, row.duration);
        let app = row.app.clone();
        let cover = self.pic(&row.cover);
        let icon = self.pic(&row.icon);
        let ctl = |id: &'static str, icon: &'static str, size: f32, cmd: fn(String) -> Cmd, app: String, cx: &mut Context<Self>| {
            div()
                .id(id)
                .size(px(size * 1.7 * k))
                .rounded_lg()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(rgba(p.ctl)))
                .child(Self::icon(icon, size * k, p.text))
                .on_click(cx.listener(move |this, _, _, _| {
                    let _ = this.media_cmd.send(cmd(app.clone()));
                }))
        };
        let seek_b = self.seek_b.clone();
        let seek_b2 = self.seek_b.clone();
        let vol_b = self.vol_b.clone();
        let vol_b2 = self.vol_b.clone();
        let vol = self.drag_vol.unwrap_or(self.volume);
        let seek_app = app.clone();
        let dur = row.duration;
        let vol_icon = if vol <= 0.01 { "icons/volume-x.svg" } else if vol < 0.5 { "icons/volume-1.svg" } else { "icons/volume-2.svg" };
        // NOTE: overflow_hidden clips to a plain rectangle in GPUI — rounding lives on the image itself
        // (img takes corner radii), never on a wrapper around it.
        let cover_el = div()
            .size(px(60.0 * k))
            .flex_none()
            .relative()
            // the icon hangs off the cover's corner, so it sits outside the cover's own rounded frame
            .child(match cover {
                Some(c) => img(c).size_full().object_fit(ObjectFit::Cover).rounded(px(18.0 * k)).into_any_element(),
                None => div().size_full().rounded(px(18.0 * k)).bg(rgb(p.chip)).flex().items_center().justify_center().child(Self::icon("icons/music.svg", 24.0 * k, p.dim)).into_any_element(),
            })
            .when_some(icon, |d, i| {
                d.child(div().absolute().right(px(-4.0 * k)).bottom(px(-4.0 * k)).size(px(20.0 * k)).child(img(i).size_full().object_fit(ObjectFit::Cover).rounded(px(10.0 * k))))
            });
        div()
            .flex_1()
            .relative()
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
                            .flex()
                            .flex_col()
                            .child(self.scroll_text(format!("mt-{app}"), if row.title.is_empty() { row.app.clone().into() } else { row.title.clone().into() }, 15.0, true, p.text, false, window))
                            .child(self.scroll_text(format!("ma-{app}"), row.artist.clone().into(), 13.0, false, p.dim, false, window)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .child(ctl("prev", "icons/rewind.svg", 14.0, Cmd::Previous, app.clone(), cx))
                            .child(ctl("toggle", if row.playing { "icons/pause.svg" } else { "icons/play.svg" }, 18.0, Cmd::Toggle, app.clone(), cx))
                            .child(ctl("next", "icons/fast-forward.svg", 14.0, Cmd::Next, app.clone(), cx)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0 * k))
                    .child(
                        div()
                            .id("seek")
                            .h(px(12.0 * k))
                            .w_full()
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .relative()
                            .child(canvas(move |b, _, _| seek_b.set(b), |_, _, _, _| {}).absolute().size_full())
                            .child(
                                div()
                                    .h(px(4.0 * k))
                                    .w_full()
                                    .rounded_full()
                                    .bg(rgba(p.track))
                                    .child(div().h_full().w(relative(frac)).rounded_full().bg(rgb(p.prog))),
                            )
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                let b = seek_b2.get();
                                let w = f32::from(b.size.width).max(1.0);
                                let f = ((f32::from(ev.position.x) - f32::from(b.origin.x)) / w).clamp(0.0, 1.0) as f64;
                                if dur > 0.0 {
                                    let _ = this.media_cmd.send(Cmd::Seek(seek_app.clone(), f * dur));
                                    this.row_at = Instant::now();
                                    if let Some(r) = this.rows.iter_mut().find(|r| r.app == seek_app) {
                                        r.position = f * dur;
                                    }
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
                            .text_size(px(11.0 * k))
                            .text_color(rgb(p.dim))
                            .child(div().w(px(44.0 * k)).child(media::clock(pos)))
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(6.0 * k))
                                    .child(Self::icon(vol_icon, 13.0 * k, p.dim))
                                    .child(
                                        div()
                                            .id("vol")
                                            .h(px(12.0 * k))
                                            .w(px(90.0 * k))
                                            .flex()
                                            .items_center()
                                            .cursor_pointer()
                                            .relative()
                                            .child(canvas(move |b, _, _| vol_b.set(b), |_, _, _, _| {}).absolute().size_full())
                                            .child(
                                                div()
                                                    .h(px(4.0 * k))
                                                    .w_full()
                                                    .rounded_full()
                                                    .bg(rgba(p.track))
                                                    .child(div().h_full().w(relative(vol)).rounded_full().bg(rgb(p.prog))),
                                            )
                                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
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
                                            })),
                                    )
                                    .when(self.drag_vol.is_some(), |d| d.child(div().w(px(30.0 * k)).child(format!("{}%", (vol * 100.0).round() as i32)))),
                            )
                            .child(div().w(px(50.0 * k)).flex().justify_end().child(format!("-{}", media::clock((row.duration - pos).max(0.0))))),
                    ),
            )
    }

    fn set_vol(&mut self, b: &Bounds<Pixels>, x: Pixels) {
        let w = f32::from(b.size.width).max(1.0);
        let v = ((f32::from(x) - f32::from(b.origin.x)) / w).clamp(0.0, 1.0);
        self.drag_vol = Some(v);
        self.volume = v;
        let _ = self.media_cmd.send(Cmd::Volume(v));
    }

    fn notif_card(&self, window: &mut Window, n: &island_core::notifications::Notif, compact: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let id = n.id;
        let initial = n.app.chars().next().unwrap_or('!').to_uppercase().to_string();
        let now = unix_now();
        div()
            .id(("notif", id as usize))
            .w_full()
            .flex()
            .flex_row()
            .gap(px(10.0 * k))
            .p(px(8.0 * k))
            .rounded_xl()
            .bg(rgba(p.card))
            .child(match self.toast_icons.get(&id).and_then(|r| self.pic(&Some(r.clone()))) {
                Some(i) => div().size(px(34.0 * k)).flex_none().child(img(i).size_full().object_fit(ObjectFit::Cover).rounded(px(12.0 * k))).into_any_element(),
                None => div()
                    .size(px(34.0 * k))
                    .flex_none()
                    .rounded(px(12.0 * k))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(0xf2a20c))
                    .text_color(rgb(BADGE_FG))
                    .text_size(px(16.0 * k))
                    .child(initial)
                    .into_any_element(),
            })
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .child(self.scroll_text(format!("nt-{id}"), n.title.clone().into(), 13.0, false, p.text, false, window))
                    .child(div().text_color(rgb(p.dim)).text_size(px(12.0 * k)).line_clamp(if compact { 1 } else { 2 }).child(n.body.clone())),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_end()
                    .justify_between()
                    .child(div().text_size(px(11.0 * k)).text_color(rgb(p.dim)).child(ago(now, n.at)))
                    .child(
                        div()
                            .id(("dismiss", id as usize))
                            .cursor_pointer()
                            .child(Self::icon("icons/x.svg", 11.0 * k, p.dim))
                            // takes it off the island's list (Windows keeps its own copy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.feed.remove(id);
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    ),
            )
    }

    fn notifications_body(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let mut col = div().flex_1().flex().flex_col().gap(px(8.0 * k)).overflow_hidden();
        for n in self.feed.items().take(3) {
            col = col.child(self.notif_card(window, n, false, cx));
        }
        if self.feed.is_empty() {
            let msg = if self.toast_access == Some(false) {
                "Windows has not allowed notification access. Settings > Privacy & security > Notifications"
            } else {
                "No notifications"
            };
            col = col.child(div().p(px(10.0 * k)).text_color(rgb(self.pal.dim)).child(msg));
        }
        col
    }

    fn chip(&self, id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool, cx: &mut Context<Self>, f: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        div()
            .id(id.into())
            .flex_none()
            .px(px(10.0 * k))
            .py(px(4.0 * k))
            .rounded_lg()
            .cursor_pointer()
            .bg(rgba(if on { p.chip_on_bg } else { p.chip_off_bg }))
            .text_color(rgb(if on { p.chip_on_text } else { p.text }))
            .text_size(px(12.0 * k))
            .child(label.into())
            .on_click(cx.listener(move |this, _, window, cx| f(this, window, cx)))
    }

    fn clipboard_body(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let entries = self.clip_entries();
        let _ = window;
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.0 * k))
                    .child(self.chip("all", "All", self.clip_view == ClipView::All, cx, |t, _, cx| {
                        t.clip_view = ClipView::All;
                        cx.notify();
                    }))
                    .child(self.chip("snippets", "Pinned", self.clip_view == ClipView::Snippets, cx, |t, _, cx| {
                        t.clip_view = ClipView::Snippets;
                        cx.notify();
                    })),
            )
            .child(if self.searching {
                div()
                    .id("search-field")
                    .track_focus(&self.focus)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0 * k))
                    .px(px(8.0 * k))
                    .py(px(3.0 * k))
                    .rounded_lg()
                    .bg(rgba(p.search))
                    .text_size(px(12.0 * k))
                    .text_color(rgb(p.text))
                    .child(Self::icon("icons/search.svg", 12.0 * k, p.dim))
                    .child(if self.search.is_empty() { "Type to search".to_string() } else { format!("{}|", self.search) })
                    .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                        match ev.keystroke.key.as_str() {
                            "escape" => this.end_search(),
                            "backspace" => {
                                this.search.pop();
                            }
                            _ => {
                                if let Some(c) = &ev.keystroke.key_char {
                                    if !ev.keystroke.modifiers.control && !ev.keystroke.modifiers.alt {
                                        this.search.push_str(c);
                                    }
                                }
                            }
                        }
                        cx.notify();
                    }))
            } else {
                div()
                    .id("search")
                    .cursor_pointer()
                    .p(px(4.0 * k))
                    .child(Self::icon("icons/search.svg", 14.0 * k, p.dim))
                    .on_click(cx.listener(|this, _, window, cx| this.begin_search(window, cx)))
            });
        let mut list = div().flex_1().flex().flex_col().gap(px(2.0 * k)).overflow_hidden();
        for e in entries.iter().take(5) {
            let (id, text, pinned) = (e.id, e.text.clone(), e.pinned);
            list = list.child(
                div()
                    .id(("clip", id as usize))
                    .w_full()
                    .h(px(34.0 * k))
                    .px(px(8.0 * k))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .rounded_lg()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(p.hover)))
                    .text_color(rgb(p.text))
                    .child(self.scroll_text(format!("clip-{id}"), preview(&e.text, 80).into(), 13.0, false, p.text, true, window))
                    .child(
                        div()
                            .id(("pin", id as usize))
                            .p(px(4.0 * k))
                            .child(Self::icon(if pinned { "icons/pin.svg" } else { "icons/pin-off.svg" }, 13.0 * k, if pinned { ACCENT } else { p.dim }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.history.toggle_pin(id);
                                this.save_history();
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    )
                    .on_click(cx.listener(move |_, _, _, _| {
                        win::clipboard::set_text(&text);
                    })),
            );
        }
        if entries.is_empty() {
            let (title, hint) = match (self.clip_view, self.search.is_empty()) {
                (_, false) => ("Nothing found", "No copied text matches your search."),
                (ClipView::Snippets, _) => ("No pinned entries yet", "Pin the ones you keep with the pin on the right of an entry."),
                _ => ("Copy anything", "Ctrl+C, and it lands here. Pin the ones you keep."),
            };
            list = list.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(14.0 * k))
                    .child(
                        div()
                            .w(px(92.0 * k))
                            .h(px(60.0 * k))
                            .flex_none()
                            .rounded_lg()
                            .border_1()
                            .border_dashed()
                            .border_color(rgba(p.sep))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Self::icon("icons/copy.svg", 20.0 * k, p.dim)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .child(div().text_color(rgb(p.text)).text_size(px(14.0 * k)).child(title))
                            .child(div().text_color(rgb(p.dim)).text_size(px(12.0 * k)).child(hint)),
                    ),
            );
        }
        div().flex_1().flex().flex_col().gap(px(8.0 * k)).child(header).child(list)
    }

    fn toggle(&self, id: &'static str, label: &'static str, on: bool, cx: &mut Context<Self>, f: fn(&mut Settings)) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        div()
            .id(id)
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0 * k))
            .px(px(8.0 * k))
            .py(px(4.0 * k))
            .rounded_lg()
            .cursor_pointer()
            .hover(|s| s.bg(rgba(p.card)))
            .child(
                div()
                    .size(px(10.0 * k))
                    .flex_none()
                    .rounded_full()
                    .border_1()
                    .border_color(rgba(p.toggle_border))
                    .bg(rgba(if on { 0xffa31aff } else { 0x00000000 })),
            )
            .child(div().truncate().text_size(px(12.0 * k)).text_color(rgb(p.text)).child(label))
            .on_click(cx.listener(move |this, _, window, cx| this.edit(window, cx, f)))
    }

    /// Long text that scrolls sideways when it is wider than its box instead of being cut off (song titles, clipboard
    /// lines). `id` must be unique: it keys the measured box and the animation. `grow` fills the row it sits in; without
    /// it the text takes the whole width of the column it sits in.
    fn scroll_text(&self, id: String, text: SharedString, size: f32, bold: bool, color: u32, grow: bool, window: &mut Window) -> AnyElement {
        let k = self.layout.scale;
        let font_size = px(size * k);
        let mut font = Font::default();
        if bold {
            font = font.bold();
        }
        let run = TextRun { len: text.len(), font, color: hsla(0.0, 0.0, 0.0, 1.0), background_color: None, underline: None, strikethrough: None };
        let text_w = f32::from(window.text_system().layout_line(&text, font_size, std::slice::from_ref(&run), None).width);
        let cell = self.mq_boxes.borrow_mut().entry(id.clone()).or_default().clone();
        let overflow = text_w - f32::from(cell.get().size.width);
        let label = |t: SharedString| {
            div()
                .text_size(font_size)
                .text_color(rgb(color))
                .when(bold, |d| d.font_weight(FontWeight::BOLD))
                .child(t)
        };
        let strip = if overflow > 2.0 {
            // the text, a gap, the text again: sliding left by exactly one period lands the second copy where the
            // first was, so the loop is seamless — a slow constant drift like a music app's, not a ping-pong
            let gap = px(48.0 * k);
            let period = text_w + f32::from(gap);
            let secs = (period / 26.0).clamp(4.0, 30.0);
            div()
                .flex_none()
                .flex()
                .items_center()
                .child(label(text.clone()))
                .child(div().w(gap).flex_none())
                .child(label(text))
                .with_animation(
                    id,
                    Animation::new(Duration::from_secs_f32(secs)).repeat(),
                    move |el, d| el.left(px(-period * d)),
                )
                .into_any_element()
        } else {
            div().flex_none().flex().items_center().child(label(text)).into_any_element()
        };
        let mut outer = div()
            .min_w(px(0.0))
            .h(font_size * 1.4)
            .flex()
            .items_center()
            .overflow_hidden()
            .relative()
            .child(canvas(move |b, _, _| cell.set(b), |_, _, _, _| {}).absolute().size_full())
            .child(strip);
        outer = if grow { outer.flex_1() } else { outer.w_full() };
        outer.into_any_element()
    }

    /// The player filter behind ONE button: a single chip saying the mode (and how many players are listed); clicking it
    /// opens the filter's own page inside Settings.
    fn music_filter_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let n = self.settings.music_apps.len();
        let label: SharedString = match self.settings.music_filter {
            media::FilterMode::Off => "Players: all".into(),
            media::FilterMode::Allow => format!("Players: only {n}").into(),
            media::FilterMode::Block => format!("Players: except {n}").into(),
        };
        div()
            .w_full()
            .h(px(26.0 * k))
            .flex()
            .items_center()
            .child(self.chip("fedit", label, true, cx, |t, _, cx| {
                t.filter_editing = true;
                cx.notify();
            }))
    }

    /// The player filter as its own page inside Settings: enough room for the mode, the listed players and the add button.
    fn filter_page(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let mode = match self.settings.music_filter {
            media::FilterMode::Off => "Show every player",
            media::FilterMode::Allow => "Show only the listed players",
            media::FilterMode::Block => "Hide the listed players",
        };
        let mut list = div().flex_1().flex().flex_col().gap(px(2.0 * k)).overflow_hidden();
        if self.settings.music_apps.is_empty() {
            list = list.child(div().p(px(8.0 * k)).text_color(rgb(p.dim)).text_size(px(12.0 * k)).child("No players listed — the filter does nothing yet."));
        }
        for (i, app) in self.settings.music_apps.iter().enumerate() {
            let app = app.clone();
            list = list.child(
                div()
                    .id(("flist", i))
                    .w_full()
                    .h(px(30.0 * k))
                    .px(px(8.0 * k))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .rounded_lg()
                    .hover(|s| s.bg(rgba(p.hover)))
                    .child(div().text_color(rgb(p.text)).text_size(px(13.0 * k)).child(app.clone()))
                    .child(
                        div()
                            .id(("fremove", i))
                            .p(px(4.0 * k))
                            .cursor_pointer()
                            .child(Self::icon("icons/x.svg", 12.0 * k, p.dim))
                            .on_click(cx.listener(move |t, _, w, cx| {
                                t.edit(w, cx, |s| {
                                    let mut f = s.music_app_filter();
                                    f.remove(&app);
                                    s.music_apps = f.apps;
                                });
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    ),
            );
        }
        let add = self.rows.iter().find(|r| r.playing).or_else(|| self.rows.first()).map(|r| r.app.clone());
        let add_label = add.as_ref().map(|a| format!("+ {a}")).unwrap_or_else(|| "+ player".to_string());
        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(10.0 * k))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(div().text_color(rgb(p.text)).text_size(px(15.0 * k)).child("Players"))
                    .child(self.chip("fdone", "Done", true, cx, |t, _, cx| {
                        t.filter_editing = false;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.0 * k))
                    .child(self.chip("fmode", mode, true, cx, |t, w, cx| {
                        t.edit(w, cx, |s| {
                            s.music_filter = match s.music_filter {
                                media::FilterMode::Off => media::FilterMode::Allow,
                                media::FilterMode::Allow => media::FilterMode::Block,
                                media::FilterMode::Block => media::FilterMode::Off,
                            };
                        });
                    }))
                    .child(self.chip("fadd", add_label, false, cx, move |t, w, cx| {
                        if let Some(app) = add.clone() {
                            t.edit(w, cx, |s| {
                                let mut f = s.music_app_filter();
                                if f.add(&app) {
                                    s.music_apps = f.apps;
                                }
                            });
                        }
                    })),
            )
            .child(list)
    }

    fn settings_body(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.filter_editing && self.settings.music {
            return self.filter_page(cx).into_any_element();
        }
        let k = self.layout.scale;
        let s = &self.settings;
        let left = div()
            .flex_1()
            .flex()
            .flex_col()
            .child(self.toggle("t-hover", "Open on hover", s.open_on_hover, cx, |s| s.open_on_hover = !s.open_on_hover))
            .child(self.toggle("t-full", "Hide in full screen", s.hide_on_fullscreen, cx, |s| s.hide_on_fullscreen = !s.hide_on_fullscreen))
            .child(self.toggle("t-max", "Hide when maximized", s.hide_on_maximized, cx, |s| s.hide_on_maximized = !s.hide_on_maximized))
            .child(self.toggle("t-music", "Music", s.music, cx, |s| s.music = !s.music))
            .child(self.toggle("t-pause", "Pause other players", s.music_pause_others, cx, |s| s.music_pause_others = !s.music_pause_others))
            .child(self.toggle("t-minichange", "Mini player on song change", s.mini_on_change, cx, |s| s.mini_on_change = !s.mini_on_change))
            .child(self.toggle("t-notif", "Notifications", s.notifications, cx, |s| s.notifications = !s.notifications));
        let mut right = div()
            .flex_1()
            .flex()
            .flex_col()
            .child(self.toggle("t-clip", "Clipboard", s.clipboard, cx, |s| s.clipboard = !s.clipboard))
            .child(self.toggle("t-keep", "Keep clipboard history", s.clipboard_persist, cx, |s| s.clipboard_persist = !s.clipboard_persist))
            .child(self.toggle("t-start", "Start with Windows", s.start_with_windows, cx, |s| s.start_with_windows = !s.start_with_windows))
            .child(self.toggle("t-owner", "Close with rustyfiles", s.close_with_rustyfiles, cx, |s| s.close_with_rustyfiles = !s.close_with_rustyfiles));
        if s.music {
            right = right.child(div().h(px(28.0 * k)).flex().items_center().child(self.music_filter_row(cx)));
        }
        let right = right
            .child(self.toggle("t-style", if s.style == Style::Notch { "Style: Notch" } else { "Style: Pill" }, true, cx, |s| {
                s.style = if s.style == Style::Notch { Style::Pill } else { Style::Notch }
            }))
            .child(self.toggle("t-monitor", if s.monitor == Monitor::Primary { "Monitor: main" } else { "Monitor: follows pointer" }, true, cx, |s| {
                s.monitor = if s.monitor == Monitor::Primary { Monitor::FollowPointer } else { Monitor::Primary }
            }));
        let backdrop = match s.backdrop {
            Backdrop::HyperGlass => "HyperGlass",
            Backdrop::Mica => "Mica",
            Backdrop::MicaAlt => "Mica Alt",
            Backdrop::Acrylic => "Acrylic",
            Backdrop::Solid => "Solid",
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(6.0 * k))
            .child(div().flex().flex_row().gap(px(8.0 * k)).child(left).child(right))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(6.0 * k))
                            .child(self.chip("bd", backdrop, true, cx, |t, w, cx| {
                                t.edit(w, cx, |s| {
                                    let all = Backdrop::ALL;
                                    let i = all.iter().position(|b| *b == s.backdrop).unwrap_or(0);
                                    s.backdrop = all[(i + 1) % all.len()];
                                })
                            }))
                            .child(self.chip("smaller", "−", false, cx, |t, w, cx| t.edit(w, cx, |s| s.size_percent = s.size_percent.saturating_sub(10))))
                            .child(div().text_size(px(12.0 * k)).text_color(rgb(self.pal.dim)).child(format!("{} %", s.size_percent)))
                            .child(self.chip("bigger", "+", false, cx, |t, w, cx| t.edit(w, cx, |s| s.size_percent += 10))),
                    )
                    .child(self.chip("quit", "Quit rustyisland", false, cx, |_, _, cx| cx.quit())),
            )
            .into_any_element()
    }

    fn mini_content(&self, window: &mut Window) -> impl IntoElement {
        let k = self.layout.scale;
        let p = self.pal;
        let row = self.current_row();
        let title = row.map(|r| if r.title.is_empty() { r.app.clone() } else { r.title.clone() }).unwrap_or_default();
        let thumb = row.and_then(|r| self.pic(&r.cover).or_else(|| self.pic(&r.icon)));
        div()
            .size_full()
            .px(px(7.0 * k))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0 * k))
            .child(match thumb {
                Some(t) => div().size(px(20.0 * k)).flex_none().child(img(t).size_full().object_fit(ObjectFit::Cover).rounded(px(9.0 * k))).into_any_element(),
                None => div().size(px(20.0 * k)).flex_none().rounded(px(9.0 * k)).bg(rgb(p.chip)).into_any_element(),
            })
            .child(self.scroll_text("mini-title".to_string(), title.into(), 12.0, false, p.text, true, window))
            .child(Self::icon("icons/ellipsis.svg", 14.0 * k, p.dim))
    }
}

impl Render for IslandView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div().size_full().relative();
        let now = self.now();

        // is anything still moving? then the next frame is asked for now, so the motion follows the display's refresh rate
        self.animating = !(self.open.done(now) && self.peek.done(now) && self.mini.done(now) && self.oh.done(now));
        if self.animating {
            window.request_animation_frame();
        }

        // the glass follows the same shape the scene draws (an empty one while the island is hidden)
        self.sync_glass();
        if !self.island.visible() {
            return root;
        }
        let l = self.live_layout(now);
        let k = l.scale;
        let p = self.open.value(now) as f32;
        let r = geometry::shape(&l, p, self.peek.value(now) as f32);
        let (top, bottom) = geometry::radii(&l, p, r);

        let content_alpha = ((p - 0.5) / 0.4).clamp(0.0, 1.0);
        let mut shape = div()
            .id("island")
            .absolute()
            .left(px(r.x))
            .top(px(r.y))
            .w(px(r.w))
            .h(px(r.h))
            .bg(fill(self.settings.backdrop, self.dark))
            .rounded_tl(px(top))
            .rounded_tr(px(top))
            .rounded_bl(px(bottom))
            .rounded_br(px(bottom))
            .overflow_hidden()
            .text_size(px(13.0 * k))
            .on_click(cx.listener(|this, _, _, cx| {
                let now = this.now();
                this.island.click(now);
                cx.notify();
            }));
        // the playing song's pictures wash the whole island, not just the music tab's body
        let song_bg = (self.island.tab() == Tab::Music || self.mini.value(now) > 0.5)
            .then(|| self.current_row().and_then(|r| self.pic_bg(&r.cover)))
            .flatten();
        if let Some(cover) = song_bg {
            // the wash is a child of the shape, and children are not clipped to its rounded corners (overflow_hidden is
            // a plain rect here), so the picture carries the island's own corner radii itself
            shape = shape.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .child(img(cover).size_full().object_fit(ObjectFit::Cover).opacity(0.5).rounded_tl(px(top)).rounded_tr(px(top)).rounded_bl(px(bottom)).rounded_br(px(bottom))),
            );
        }
        if p > 0.5 {
            let body = self.body(window, cx);
            shape = shape.child(
                div()
                    .size_full()
                    .opacity(content_alpha)
                    .px(px(16.0 * k))
                    .pt(px(8.0 * k))
                    .pb(px(14.0 * k))
                    .flex()
                    .flex_col()
                    .gap(px(8.0 * k))
                    .child(self.tab_bar(cx))
                    .child(body),
            );
        } else if self.island.mode() == Mode::Peek {
            if let Some(n) = self.feed.latest() {
                let n = n.clone();
                shape = shape.child(div().size_full().p(px(6.0 * k)).child(self.notif_card(window, &n, true, cx)));
            }
        } else if self.mini.value(now) > 0.5 && !self.island.hidden() {
            // while hidden the island is only the wake strip it grows out of: no song text on it
            shape = shape.child(self.mini_content(window));
        }
        root.child(shape)
    }
}
