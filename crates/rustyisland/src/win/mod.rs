//! Everything that talks to Windows. Only built on Windows; the logic it feeds lives in `island-core`.

pub mod appicon;
pub mod brightness;
pub mod calendar;
pub mod clipboard;
pub mod devices;
pub mod cover;
pub mod image;
pub mod instance;
pub mod lockkeys;
pub mod log;
pub mod media;
pub mod mic;
pub mod osd;
pub mod owner;
pub mod players;
pub mod shelf;
pub mod sound;
pub mod startup;
pub mod sysinfo;
pub mod toastdb;
pub mod toasts;
pub mod update;
pub mod volume;
pub mod window;

use island_core::calendar::CalOccurrence;
use island_core::cover::Cover;
use island_core::notifications::Notif;
use island_core::settings::Settings;

/// What the background threads tell the view. The view drains them when polled.
#[derive(Clone)]
pub enum Event {
    Clip(String),
    ClipImage(clipboard::ClipImage),
    ClipFiles(clipboard::ClipFiles),
    /// A toast, its app icon, and whether it should trigger a peek banner (false for startup seed).
    Toast {
        notif: Notif,
        icon: Option<std::sync::Arc<image::Raw>>,
        peek: bool,
        /// The toast asked for no sound.
        silent: bool,
    },
    /// The speakers' volume (0 to 1), mute state, and whether an external change triggered it (for OSD).
    Volume {
        level: f32,
        muted: bool,
        external: bool,
    },
    /// Display brightness changed externally (0 to 1).
    Brightness(f32),
    /// System battery, locale 12h/24h time, date, and calendar names.
    SysInfo(sysinfo::SysInfo),
    /// Caps/Num/Scroll Lock toggled (#34).
    LockKeys(lockkeys::LockKeys),
    /// Best-effort HID Fn Lock toggle (`Some(on)` when hardware reports state, `None` on stateless toggle).
    FnLock(Option<bool>),
    /// Active microphone-using apps + Windows default mic mute state + optional OSD notice.
    Mic {
        state: mic::MicState,
        notice: Option<mic::MicNotice>,
    },
    /// Rusty calendar `.ics` feed snapshot.
    Calendar {
        has_feeds: bool,
        occurrences: Vec<CalOccurrence>,
    },
    /// Windows refused (or allowed) reading notifications.
    ToastAccess(bool),
    /// A website's own icon, fetched after its notification was already shown.
    ToastIcon { id: u32, icon: std::sync::Arc<image::Raw> },
    Media(Vec<media::Row>),
    Devices(Vec<island_core::devices::Device>),
    /// The right-click menu closed, with the chosen item if any.
    Menu(Option<u32>),
    /// Foreground window coverage changed on the island's monitor.
    Cover(Cover),
    /// A second start of the program: show the settings.
    OpenSettings,
    /// Settings changed on one island ("every monitor" included): the others apply them too.
    Settings(Settings),
    /// The clipboard history changed on one island (pin/remove): the others apply the same edit.
    HistoryPin { id: u64, pinned: bool },
    HistoryRemove { id: u64 },
    HistoryClearUnpinned,
    /// Shelf changed on one island: keep every monitor's shelf in sync (#44).
    ShelfAdd(Vec<std::path::PathBuf>),
    ShelfRemove(u64),
    ShelfClear,
    Quit,
}

use std::sync::atomic::AtomicBool;

/// Mirrors whether the Clipboard tab is enabled; disabling the tab stops clipboard capture completely.
pub static CLIPBOARD_ON: AtomicBool = AtomicBool::new(true);
pub static TOASTS_ON: AtomicBool = AtomicBool::new(true);
pub static MUSIC_ON: AtomicBool = AtomicBool::new(true);

/// Fans an event out to every island view (one per monitor in "every monitor" mode).
pub type Tx = island_core::bus::Bus<Event>;

/// The state a view opened later still needs; passing events (a toast, a copy, a menu) are not repeated.
pub fn kept(ev: &Event) -> Option<Event> {
    match ev {
        // without the flag that shows the volume overlay
        Event::Volume { level, muted, .. } => Some(Event::Volume { level: *level, muted: *muted, external: false }),
        Event::Mic { state, .. } => Some(Event::Mic { state: state.clone(), notice: None }),
        Event::SysInfo(_)
        | Event::LockKeys(_)
        | Event::Calendar { .. }
        | Event::ToastAccess(_)
        | Event::Devices(_)
        | Event::Media(_) => Some(ev.clone()),
        _ => None,
    }
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Every background thread talks to WinRT, which wants COM started on the thread first.
pub fn init_com() {
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}
