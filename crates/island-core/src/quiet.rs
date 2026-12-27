//! Windows' own notification banners and sounds, turned off while the island shows the notifications instead: the
//! bookkeeping only, no Windows API, so the rules are tested anywhere.
//!
//! Two `Settings` switches use it: `hide_windows_banners` writes `ShowBanner = 0` for every app under
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings` (the DWORD behind "Show notification
//! banners"), and `mute_windows_sounds` writes `NOC_GLOBAL_SETTING_ALLOW_NOTIFICATION_SOUND = 0` at the root of that key
//! ("Allow notifications to play sounds"). Neither turns the notification itself off: it still reaches the Action
//! Center, which is where the island reads it from.
//!
//! Before the island writes a 0 it remembers what was there in a [`Backup`]. The app crate keeps it in
//! `windows-quiet.json` beside the settings, so the values can be put back when a switch is turned off, when the island
//! exits, or at the next start after a crash (or a new version taking over).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// What Windows' notification settings held before the island turned them off.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Backup {
    /// `ShowBanner` of every app whose banners the island hid, by AppUserModelId: `None` if the value was absent (Windows
    /// reads that as on), `Some(v)` for another DWORD.
    pub banners: BTreeMap<String, Option<u32>>,
    /// `NOC_GLOBAL_SETTING_ALLOW_NOTIFICATION_SOUND` before the island muted Windows, or `None` if it has not.
    pub sound: Option<SoundBackup>,
}

/// The original value of Windows' global notification sound setting. (A plain `Option<Option<u32>>` would lose the
/// difference between "not recorded" and "was absent" in JSON, where both are `null`.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoundBackup {
    /// The DWORD the value held, or `None` if the value was absent (Windows' default: on).
    pub original: Option<u32>,
}

/// What to do with a value the island wrote 0 over when it is time to put it back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restore {
    /// Write this DWORD (1 or more: on).
    Set(u32),
    /// Someone else changed the value since: leave it as it is.
    Leave,
}

/// The value Windows reads as "on": absent is on as well, and 1 is the same as absent. Restoring to 1 instead of deleting
/// makes Windows' notification service notice the change at once, the same way it noticed the 0 (a deleted value has
/// been seen to stay unnoticed until the service restarts).
pub const ON: u32 = 1;

impl Backup {
    pub fn is_empty(&self) -> bool {
        self.banners.is_empty() && self.sound.is_none()
    }

    /// Records an app's original `ShowBanner` before the island writes 0. Returns true only the first time the app is
    /// seen: a later pass never overwrites the first original. `current` is `None` when the value is absent.
    pub fn remember_banner(&mut self, app_id: &str, current: Option<u32>) -> bool {
        if self.banners.contains_key(app_id) {
            return false;
        }
        self.banners.insert(app_id.to_string(), current);
        true
    }

    /// Like [`Backup::remember_banner`] for Windows' global notification sound value.
    pub fn remember_sound(&mut self, current: Option<u32>) -> bool {
        if self.sound.is_some() {
            return false;
        }
        self.sound = Some(SoundBackup { original: current });
        true
    }

    pub fn from_json(text: &str) -> Option<Backup> {
        serde_json::from_str(text).ok()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

/// How to put back a value the island turned off (`ShowBanner` or the global sound value): only when it still holds the
/// 0 the island wrote. `original`: what `remember_*` recorded (`None`: the value was absent); `current`: the DWORD there
/// now, or `None` when it is absent.
pub fn restore(original: Option<u32>, current: Option<u32>) -> Restore {
    if current != Some(0) {
        return Restore::Leave;
    }
    Restore::Set(original.filter(|v| *v != 0).unwrap_or(ON))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_original_wins() {
        let mut b = Backup::default();
        assert!(b.remember_banner("Brave", None));
        assert!(!b.remember_banner("Brave", Some(1)), "a second pass keeps the first value");
        assert_eq!(b.banners.get("Brave"), Some(&None));
        assert!(b.remember_sound(Some(1)));
        assert!(!b.remember_sound(None));
        assert_eq!(b.sound, Some(SoundBackup { original: Some(1) }));
    }

    #[test]
    fn restoring_only_touches_a_zero_the_island_wrote() {
        assert_eq!(restore(None, Some(0)), Restore::Set(1));
        assert_eq!(restore(Some(1), Some(0)), Restore::Set(1));
        assert_eq!(restore(Some(7), Some(0)), Restore::Set(7));
        assert_eq!(restore(None, None), Restore::Leave);
        assert_eq!(restore(Some(1), Some(1)), Restore::Leave);
        assert_eq!(restore(None, Some(2)), Restore::Leave);
    }

    #[test]
    fn the_backup_survives_json_with_any_app_id() {
        let mut b = Backup::default();
        b.remember_banner(r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe", None);
        b.remember_banner("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App", Some(1));
        b.remember_banner("{F38BF404-1D43-42F2-9305-67DE0B28FC23}/Installer/Razer/Installer2/App/RazerInstaller.exe", Some(2));
        b.remember_banner("Brave", None);
        b.remember_sound(None);
        let text = b.to_json();
        assert_eq!(Backup::from_json(&text), Some(b));
        assert!(Backup::from_json("not json").is_none());
    }

    #[test]
    fn an_empty_backup_round_trips_and_an_absent_sound_differs_from_no_record() {
        assert!(Backup::default().is_empty());
        assert_eq!(Backup::from_json(&Backup::default().to_json()), Some(Backup::default()));
        let absent = Backup { sound: Some(SoundBackup { original: None }), ..Backup::default() };
        assert!(!absent.is_empty());
        let back = Backup::from_json(&absent.to_json()).unwrap();
        assert_eq!(back.sound, Some(SoundBackup { original: None }));
        let not_recorded = Backup::from_json(r#"{"banners":{},"sound":null}"#).unwrap();
        assert_eq!(not_recorded.sound, None);
    }
}
