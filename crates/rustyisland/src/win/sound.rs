//! The island's notification sound (#27), built into the program so no file has to be installed beside it.

use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
use windows::core::PCWSTR;

/// A WAV file: what `PlaySoundW` can play straight from memory.
static NOTIFICATION: &[u8] = include_bytes!("../../sounds/notification.wav");

/// Starts the sound and returns at once.
pub fn notification() {
    unsafe {
        // with SND_MEMORY the "name" is the file itself, which being static outlives the playback
        let _ = PlaySoundW(PCWSTR(NOTIFICATION.as_ptr().cast()), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
    }
}
