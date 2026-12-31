//! Portable mode: when rustyfiles runs as a portable copy (or with its own `RUSTYFILES_CONFIG_DIR`), its add-ons live in
//! `<data>\addons\<name>\<version>\<name>.exe`, and the island keeps its persistent data in `<data>\rustyisland` so the
//! whole portable folder moves as one while staying outside the store-managed add-on directory.

use std::path::{Path, PathBuf};

/// Where the island keeps its files, and where rustyfiles keeps its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Portable {
    /// The island's folder: `<data>\rustyisland` (outside `<data>\addons\rustyisland`, so store updates cannot wipe it).
    pub own: PathBuf,
    /// Legacy v1.0.4-and-earlier portable folder (`<data>\addons\rustyisland\data`), migrated on first launch if present.
    pub legacy_own: PathBuf,
    /// rustyfiles' data folder (its settings, its cached calendar feeds).
    pub rustyfiles: PathBuf,
}

/// `exe` is the island's program. `config_dir` is `RUSTYFILES_CONFIG_DIR` when it is set; `is_file` says whether a path is a file.
/// `None` for an ordinary install: the add-ons are then in `%LOCALAPPDATA%\rustyfiles-addons`, not in a folder called `addons`
/// that belongs to a data folder.
pub fn detect(exe: &Path, config_dir: Option<&Path>, is_file: &dyn Fn(&Path) -> bool) -> Option<Portable> {
    let version_dir = exe.parent()?;
    let addon_dir = version_dir.parent()?;
    let addons = addon_dir.parent()?;
    if !addons.file_name()?.to_string_lossy().eq_ignore_ascii_case("addons") {
        return None;
    }
    let data = addons.parent()?;
    let configured = config_dir.is_some_and(|c| same(c, data));
    let portable = data.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("data"))
        && data.parent().is_some_and(|root| is_file(&root.join(".portable")));
    (configured || portable).then(|| Portable {
        own: data.join("rustyisland"),
        legacy_own: addon_dir.join("data"),
        rustyfiles: data.to_path_buf(),
    })
}

/// Moves any persistent files left in `legacy_own` (`<data>\addons\rustyisland\data`) into `own` (`<data>\rustyisland`)
/// without overwriting files that already exist in `own`.
pub fn migrate_legacy(p: &Portable) {
    migrate_dir(&p.legacy_own, &p.own);
}

fn migrate_dir(src: &Path, dst: &Path) {
    if same(src, dst) || !src.is_dir() {
        return;
    }
    if !dst.exists() && std::fs::rename(src, dst).is_ok() {
        return;
    }
    if std::fs::create_dir_all(dst).is_err() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(src) else { return };
    for entry in entries.flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            migrate_dir(&from, &to);
        } else if !to.exists() {
            if std::fs::rename(&from, &to).is_err() && std::fs::copy(&from, &to).is_ok() {
                let _ = std::fs::remove_file(&from);
            }
        }
    }
    let _ = std::fs::remove_dir(src);
}

fn same(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().trim_end_matches(['\\', '/']).eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches(['\\', '/']))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_portable_copy_keeps_the_island_outside_the_addon_folder() {
        let exe = Path::new("D:/rf/data/addons/rustyisland/1.0.5/rustyisland.exe");
        let p = detect(exe, None, &|f| f == Path::new("D:/rf/.portable")).unwrap();
        assert_eq!(p.own, Path::new("D:/rf/data/rustyisland"));
        assert_eq!(p.legacy_own, Path::new("D:/rf/data/addons/rustyisland/data"));
        assert_eq!(p.rustyfiles, Path::new("D:/rf/data"));
    }

    #[test]
    fn a_copy_with_its_own_config_dir_does_too() {
        let exe = Path::new("E:/cfg/addons/rustyisland/1.0.5/rustyisland.exe");
        let p = detect(exe, Some(Path::new("E:/cfg")), &|_| false).unwrap();
        assert_eq!(p.own, Path::new("E:/cfg/rustyisland"));
        assert_eq!(p.legacy_own, Path::new("E:/cfg/addons/rustyisland/data"));
        assert!(detect(exe, Some(Path::new("E:/other")), &|_| false).is_none());
    }

    #[test]
    fn an_ordinary_install_is_not_portable() {
        let exe = Path::new("C:/Users/x/AppData/Local/rustyfiles-addons/rustyisland/1.0.5/rustyisland.exe");
        assert!(detect(exe, None, &|_| true).is_none());
        let old = Path::new("C:/Users/x/AppData/Local/rustyfiles/addons/rustyisland/0.2.0/rustyisland.exe");
        assert!(detect(old, None, &|_| false).is_none());
    }

    #[test]
    fn migrate_legacy_moves_files_and_preserves_existing_target_files() {
        let base = std::env::temp_dir().join(format!("ri-portable-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let legacy = base.join("data/addons/rustyisland/data");
        let own = base.join("data/rustyisland");
        std::fs::create_dir_all(legacy.join("clips")).unwrap();
        std::fs::write(legacy.join("settings.toml"), "size_percent = 120\n").unwrap();
        std::fs::write(legacy.join("clips/abc.png"), b"png").unwrap();

        let p = Portable { own: own.clone(), legacy_own: legacy.clone(), rustyfiles: base.join("data") };
        migrate_legacy(&p);
        assert_eq!(std::fs::read_to_string(own.join("settings.toml")).unwrap(), "size_percent = 120\n");
        assert_eq!(std::fs::read(own.join("clips/abc.png")).unwrap(), b"png");
        assert!(!legacy.exists());

        // Existing target files are never overwritten if legacy reappears partially.
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("settings.toml"), "size_percent = 80\n").unwrap();
        std::fs::write(legacy.join("clipboard.json"), "[]").unwrap();
        migrate_legacy(&p);
        assert_eq!(std::fs::read_to_string(own.join("settings.toml")).unwrap(), "size_percent = 120\n");
        assert_eq!(std::fs::read_to_string(own.join("clipboard.json")).unwrap(), "[]");

        let _ = std::fs::remove_dir_all(&base);
    }
}
