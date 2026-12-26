//! Caps Lock / Num Lock / Scroll Lock toggle-state watcher (#34).
//!
//! Polls the OS's own toggle bit (`GetKeyState`'s low-order bit for these three keys, maintained
//! system-wide regardless of which thread asks — the same technique PowerToys' own "Always on top"
//! and lock-key indicator utilities use), never a keystroke. That is what keeps this compatible with
//! a remap tool: PowerToys Keyboard Manager (and the like) works by swallowing the real key's event
//! and injecting a different one in its place, so remapping Caps Lock to Backspace means the OS's
//! own Caps Lock toggle state never actually flips — there is nothing for a toggle-state watcher to
//! see, by construction, whatever the key is remapped to. A keystroke-based hook would not have that
//! property: a low-level keyboard hook can end up ahead of a remapper's own hook in the chain (this
//! is a documented source of conflicts between remappers themselves) and see the raw, pre-remap key.
//!
//! Insert has no equivalent system-wide toggle (insert/overwrite is each app's own idea of a mode,
//! not something Windows tracks globally), so there is nothing reliable to poll for it; it is left
//! out rather than falling back to a keystroke hook just for that one key, which would reintroduce
//! the exact fragility this is written to avoid.

use std::time::Duration;

use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VIRTUAL_KEY, VK_CAPITAL, VK_NUMLOCK, VK_SCROLL};

use super::{Event, Tx};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LockKeys {
    pub caps: bool,
    pub num: bool,
    pub scroll: bool,
}

fn toggled(vk: VIRTUAL_KEY) -> bool {
    // SAFETY: GetKeyState takes a plain integer key code and cannot fail or invalidate memory.
    (unsafe { GetKeyState(i32::from(vk.0)) } & 1) != 0
}

fn read() -> LockKeys {
    LockKeys { caps: toggled(VK_CAPITAL), num: toggled(VK_NUMLOCK), scroll: toggled(VK_SCROLL) }
}

/// The lock keys' current state, for the view's own startup snapshot (mirrors `sysinfo::read_now`).
pub fn read_now() -> LockKeys {
    read()
}

pub fn spawn(tx: Tx) {
    let _ = std::thread::Builder::new().name("ri-lockkeys".into()).spawn(move || {
        let mut last = read();
        loop {
            let now = read();
            if now != last {
                last = now;
                if !tx.send(Event::LockKeys(now)) {
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(120));
        }
    });
}
