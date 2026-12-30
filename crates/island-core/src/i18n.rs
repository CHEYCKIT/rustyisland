//! Language catalog for rustyisland's user-facing text.
//!
//! The design uses **English source text as the key**: every UI string passes through [`Catalog::tr`],
//! and the English literal in the source is the lookup key. A catalog maps that key to a translated
//! string. If a key is missing (for example after a software update added a new string), the English
//! key is returned unchanged, so the UI never breaks and never panics.
//!
//! # Examples
//!
//! ```
//! use island_core::i18n::Catalog;
//!
//! let catalog = Catalog::from_toml("\"Quit\" = \"退出\"").unwrap();
//! assert_eq!(catalog.tr("Quit"), "退出");
//! assert_eq!(catalog.tr("not translated yet"), "not translated yet");
//! ```

use std::borrow::Cow;
use std::collections::BTreeMap;

use thiserror::Error;

/// The built-in Simplified Chinese baseline, compiled into the binary.
const BUILTIN_ZH_CN: &str = include_str!("../i18n/zh-CN.toml");
const BUILTIN_FR: &str = include_str!("../i18n/fr.toml");
const BUILTIN_TR: &str = include_str!("../i18n/tr.toml");
const BUILTIN_VI: &str = include_str!("../i18n/vi.toml");
const BUILTIN_KO: &str = include_str!("../i18n/ko.toml");

/// The language file a locale code (what rustyfiles passes as `--lang`: "fr-FR", "zh-CN", "tr", "de-DE", ...) is read from:
/// the part before the dash, lower case, with every Chinese locale on `zh-CN`. `"system"`/empty is not a locale (see `code_for_langid`).
pub fn file_stem(code: &str) -> String {
    let c = code.trim().to_ascii_lowercase();
    let primary = c.split(['-', '_']).next().unwrap_or("");
    if primary == "zh" {
        "zh-CN".to_string()
    } else {
        primary.to_string()
    }
}

/// The catalog shipped inside the program for a locale code, if there is one (English, the source text, has none).
pub fn builtin_for(code: &str) -> Option<Catalog> {
    let text = match file_stem(code).as_str() {
        "zh-CN" => BUILTIN_ZH_CN,
        "fr" => BUILTIN_FR,
        "tr" => BUILTIN_TR,
        "vi" => BUILTIN_VI,
        "ko" => BUILTIN_KO,
        _ => return None,
    };
    Some(Catalog::from_toml(text).unwrap_or_default())
}

/// A locale code for a Windows UI language id (`GetUserDefaultUILanguage`), used when rustyfiles says `system` or passes nothing.
pub fn code_for_langid(id: u16) -> &'static str {
    match id & 0x3ff {
        0x04 => "zh-CN",
        0x0c => "fr",
        0x1f => "tr",
        0x2a => "vi",
        0x07 => "de",
        0x0a => "es",
        0x10 => "it",
        0x16 => "pt",
        0x19 => "ru",
        0x11 => "ja",
        0x12 => "ko",
        _ => "en",
    }
}

/// Errors that can occur while loading a translation catalog.
#[derive(Debug, Error)]
pub enum I18nError {
    /// The translation file is not valid TOML.
    #[error("invalid translation TOML: {0}")]
    InvalidToml(#[from] toml::de::Error),
}

/// Interface language selection.
///
/// The Windows binary resolves the system UI language and passes the corresponding variant here;
/// this crate stays free of Windows APIs and remains testable on any platform.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    /// English source text is used as-is (the source-language fallback).
    #[default]
    English,
    /// Simplified Chinese, using the built-in baseline plus any user override.
    ChineseSimplified,
}

/// A placeholder value passed to [`Catalog::tr_args`].
///
/// `Pos` substitutes the next `{}` in order; `Named` substitutes `{name}` by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arg<'a> {
    /// A positional value for the next `{}`.
    Pos(&'a str),
    /// A named value for `{name}`.
    Named(&'a str, &'a str),
}

/// An ordered translation catalog keyed by English source text.
///
/// A `BTreeMap` keeps file output deterministic so the sync tool does not produce noisy diffs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Catalog {
    entries: BTreeMap<String, String>,
}

impl Catalog {
    /// Builds the built-in Simplified Chinese baseline.
    ///
    /// The baseline is a compile-time constant; a malformed baseline degrades to an empty catalog
    /// rather than panicking, so the UI falls back to English.
    ///
    /// # Examples
    ///
    /// ```
    /// use island_core::i18n::Catalog;
    ///
    /// assert!(!Catalog::builtin_zh_cn().is_empty());
    /// ```
    pub fn builtin_zh_cn() -> Self {
        Self::from_toml(BUILTIN_ZH_CN).unwrap_or_default()
    }

    /// Parses a catalog from TOML text where keys are English source strings.
    ///
    /// # Errors
    ///
    /// Returns [`I18nError::InvalidToml`] when the text is not a TOML table of string values.
    ///
    /// # Examples
    ///
    /// ```
    /// use island_core::i18n::Catalog;
    ///
    /// let catalog = Catalog::from_toml("\"Ready\" = \"就绪\"").unwrap();
    /// assert_eq!(catalog.tr("Ready"), "就绪");
    /// assert!(Catalog::from_toml("x = 1").is_err());
    /// ```
    pub fn from_toml(text: &str) -> Result<Self, I18nError> {
        let entries: BTreeMap<String, String> = toml::from_str(text)?;
        Ok(Self { entries })
    }

    /// Overlays `other` onto this catalog; matching keys take the value from `other`.
    ///
    /// This is how a user override file wins over the built-in baseline.
    ///
    /// # Examples
    ///
    /// ```
    /// use island_core::i18n::Catalog;
    ///
    /// let mut base = Catalog::from_toml("\"Ready\" = \"就绪\"").unwrap();
    /// let user = Catalog::from_toml("\"Ready\" = \"准备好\"").unwrap();
    /// base.merge(user);
    /// assert_eq!(base.tr("Ready"), "准备好");
    /// ```
    pub fn merge(&mut self, other: Self) {
        self.entries.extend(other.entries);
    }

    /// Looks up `key`, returning the translation or the English key itself.
    ///
    /// # Examples
    ///
    /// ```
    /// use island_core::i18n::Catalog;
    ///
    /// let catalog = Catalog::from_toml("\"Done\" = \"完成\"").unwrap();
    /// assert_eq!(catalog.tr("Done"), "完成");
    /// assert_eq!(catalog.tr("unknown"), "unknown");
    /// ```
    pub fn tr<'a>(&'a self, key: &'a str) -> &'a str {
        self.entries.get(key).map_or(key, String::as_str)
    }

    /// Looks up `key` and substitutes `{}` / `{name}` placeholders.
    ///
    /// Unknown placeholders are left verbatim, and a missing positional value leaves `{}` intact,
    /// so a partially translated string never panics or loses information.
    ///
    /// # Examples
    ///
    /// ```
    /// use island_core::i18n::{Arg, Catalog};
    ///
    /// let catalog = Catalog::from_toml("\"Players: only {}\" = \"播放器：仅 {} 个\"").unwrap();
    /// assert_eq!(catalog.tr_args("Players: only {}", &[Arg::Pos("3")]), "播放器：仅 3 个");
    /// ```
    pub fn tr_args<'a>(&'a self, key: &'a str, args: &[Arg<'_>]) -> Cow<'a, str> {
        let template = self.tr(key);
        if !template.contains('{') {
            return Cow::Borrowed(template);
        }
        Cow::Owned(interpolate(template, args))
    }

    /// Returns the translation for `key` if present.
    ///
    /// # Examples
    ///
    /// ```
    /// use island_core::i18n::Catalog;
    ///
    /// let catalog = Catalog::from_toml("\"Done\" = \"完成\"").unwrap();
    /// assert_eq!(catalog.get("Done"), Some("完成"));
    /// assert_eq!(catalog.get("missing"), None);
    /// ```
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(String::as_str)
    }

    /// Inserts `key` with `value` only when the key is absent.
    ///
    /// Used by the sync tool to add new TODO entries without overwriting existing translations.
    ///
    /// # Examples
    ///
    /// ```
    /// use island_core::i18n::Catalog;
    ///
    /// let mut catalog = Catalog::default();
    /// catalog.insert_if_absent("Ready", "TODO");
    /// catalog.insert_if_absent("Ready", "ignored");
    /// assert_eq!(catalog.tr("Ready"), "TODO");
    /// ```
    pub fn insert_if_absent(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let key = key.into();
        self.entries.entry(key).or_insert_with(|| value.into());
    }

    /// Removes every key for which `keep` returns `false`.
    ///
    /// Used by the sync tool to drop entries no longer present in the source.
    ///
    /// # Examples
    ///
    /// ```
    /// use island_core::i18n::Catalog;
    ///
    /// let mut catalog = Catalog::from_toml("\"a\" = \"甲\"\n\"b\" = \"乙\"").unwrap();
    /// catalog.retain(|key| key == "a");
    /// assert_eq!(catalog.len(), 1);
    /// assert_eq!(catalog.get("b"), None);
    /// ```
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.entries.retain(|key, _| keep(key));
    }

    /// Iterates over all keys in deterministic order.
    ///
    /// # Examples
    ///
    /// ```
    /// use island_core::i18n::Catalog;
    ///
    /// let catalog = Catalog::from_toml("\"b\" = \"乙\"\n\"a\" = \"甲\"").unwrap();
    /// assert_eq!(catalog.keys().collect::<Vec<_>>(), vec!["a", "b"]);
    /// ```
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    /// Returns the number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when the catalog has no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Serializes the catalog to sorted TOML text.
    ///
    /// # Examples
    ///
    /// ```
    /// use island_core::i18n::Catalog;
    ///
    /// let catalog = Catalog::from_toml("\"Done\" = \"完成\"").unwrap();
    /// assert!(catalog.to_toml().contains("完成"));
    /// ```
    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(&self.entries).unwrap_or_default()
    }
}

/// Substitutes placeholders in `template` with `args`.
///
/// Scans forward only, so the work is linear in the length of the template.
fn interpolate(template: &str, args: &[Arg<'_>]) -> String {
    let mut output = String::with_capacity(template.len());
    let mut positional = 0usize;
    let mut rest = template;

    while let Some(open) = rest.find('{') {
        output.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('}') else {
            output.push('{');
            rest = after_open;
            continue;
        };
        let name = &after_open[..close];
        if name.is_empty() {
            // Positional slots consume only `Arg::Pos` entries; named args must not shift the index,
            // otherwise `"{month_name} {}"` with [Named, Pos] leaves a literal `{}` for the year.
            match args
                .iter()
                .filter_map(|arg| match arg {
                    Arg::Pos(value) => Some(*value),
                    _ => None,
                })
                .nth(positional)
            {
                Some(value) => output.push_str(value),
                None => output.push_str("{}"),
            }
            positional += 1;
        } else if let Some(value) = args.iter().find_map(|arg| match arg {
            Arg::Named(arg_name, value) if *arg_name == name => Some(*value),
            _ => None,
        }) {
            output.push_str(value);
        } else {
            output.push('{');
            output.push_str(name);
            output.push('}');
        }
        rest = &after_open[close + 1..];
    }
    output.push_str(rest);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_codes_pick_their_files() {
        assert_eq!(file_stem("zh-TW"), "zh-CN");
        assert_eq!(file_stem("fr-FR"), "fr");
        assert_eq!(file_stem("tr"), "tr");
        assert_eq!(code_for_langid(0x040c), "fr");
        assert_eq!(code_for_langid(0x0804), "zh-CN");
        assert!(builtin_for("fr-FR").is_some_and(|c| c.tr("Today") == "Aujourd'hui"));
        assert!(builtin_for("tr").is_some_and(|c| c.tr("Today") == "Bugün"));
        assert_eq!(file_stem("vi-VN"), "vi");
        assert_eq!(code_for_langid(0x042a), "vi");
        assert!(builtin_for("vi-VN").is_some_and(|c| c.tr("Today") == "Hôm nay"));
        assert_eq!(file_stem("ko-KR"), "ko");
        assert_eq!(code_for_langid(0x0412), "ko");
        assert!(builtin_for("ko-KR").is_some_and(|c| c.tr("Today") == "오늘"));
        assert!(builtin_for("de-DE").is_none());
    }

    #[test]
    fn every_builtin_language_keeps_the_placeholders() {
        let en = Catalog::builtin_zh_cn();
        for code in ["fr", "tr", "vi"] {
            let c = builtin_for(code).unwrap();
            assert_eq!(c.len(), en.len(), "{code} misses keys");
            for k in en.keys() {
                let v = c.get(k).unwrap_or_else(|| panic!("{code}: {k}"));
                for ph in ["{}", "{name}", "{time_part}", "{month_name}"] {
                    assert_eq!(k.matches(ph).count(), v.matches(ph).count(), "{code}: {k}");
                }
            }
        }
    }

    #[test]
    fn korean_catalog_resolves_followup_keys_and_preserves_user_overrides() {
        let base = Catalog::builtin_zh_cn();
        let ko = builtin_for("ko-KR").unwrap();
        for k in base.keys() {
            assert!(ko.get(k).is_some(), "ko misses baseline key: {k}");
        }
        for k in ko.keys() {
            let v = ko.get(k).unwrap();
            assert_ne!(v, "TODO", "ko has untranslated TODO for: {k}");
            for ph in ["{}", "{n}", "{name}", "{time_part}", "{month_name}"] {
                assert_eq!(k.matches(ph).count(), v.matches(ph).count(), "ko: {k}");
            }
        }
        assert_eq!(ko.tr("Copied"), "복사됨");
        assert_eq!(ko.tr("Acrylic"), "아크릴");
        assert_eq!(ko.tr("now"), "지금");
        assert_eq!(ko.tr("yesterday"), "어제");
        assert_eq!(ko.tr_args("{}m", &[Arg::Pos("25")]), "25분");
        assert_eq!(ko.tr_args("in {}h", &[Arg::Pos("2")]), "2시간 후");
        assert_eq!(ko.tr_args("in {}m", &[Arg::Pos("15")]), "15분 후");
        assert_eq!(ko.tr_args("{} min", &[Arg::Pos("3")]), "3분 전");
        assert_eq!(ko.tr_args("{} h", &[Arg::Pos("2")]), "2시간 전");
        assert_eq!(ko.tr_args("{} d", &[Arg::Pos("5")]), "5일 전");

        let mut merged = ko.clone();
        merged.merge(Catalog::from_toml(r#""{}m" = "{}분 타이머"
"Acrylic" = "커스텀""#).unwrap());
        assert_eq!(merged.tr_args("{}m", &[Arg::Pos("5")]), "5분 타이머");
        assert_eq!(merged.tr("Acrylic"), "커스텀");
        assert_eq!(merged.tr("Copied"), "복사됨");
    }

    #[test]
    fn builtin_baseline_is_loaded() {
        let catalog = Catalog::builtin_zh_cn();
        assert!(!catalog.is_empty());
        assert_eq!(catalog.tr("Quit rustyisland"), "退出 rustyisland");
    }

    #[test]
    fn malformed_baseline_never_panics() {
        assert!(Catalog::from_toml("x = 1").is_err());
        assert!(matches!(
            Catalog::from_toml("x = 1"),
            Err(I18nError::InvalidToml(_))
        ));
    }

    #[test]
    fn missing_key_falls_back_to_english() {
        let catalog = Catalog::default();
        assert_eq!(catalog.tr("Not translated"), "Not translated");
        assert_eq!(catalog.tr_args("Not translated", &[]), "Not translated");
    }

    #[test]
    fn positional_placeholder_is_substituted() {
        let catalog = Catalog::from_toml("\"Image {}×{}\" = \"图片 {}×{}\"").unwrap();
        assert_eq!(
            catalog.tr_args("Image {}×{}", &[Arg::Pos("64"), Arg::Pos("48")]),
            "图片 64×48"
        );
    }

    #[test]
    fn named_and_positional_placeholders_coexist() {
        let catalog =
            Catalog::from_toml("\"Next: {}{time_part}\" = \"接下来：{}{time_part}\"").unwrap();
        assert_eq!(
            catalog.tr_args(
                "Next: {}{time_part}",
                &[Arg::Pos("14:30"), Arg::Named("time_part", "（今天）")]
            ),
            "接下来：14:30（今天）"
        );
    }

    #[test]
    fn positional_arg_is_found_even_after_named_args() {
        // Calendar title calls with [Named("month_name"), Pos(year)]; the positional slot must
        // still bind to the Pos arg, not be shifted by the leading Named arg.
        let catalog = Catalog::from_toml("\"{month_name} {}\" = \"{month_name} {}\"").unwrap();
        assert_eq!(
            catalog.tr_args(
                "{month_name} {}",
                &[Arg::Named("month_name", "December"), Arg::Pos("2026")]
            ),
            "December 2026"
        );
    }

    #[test]
    fn unknown_placeholder_is_preserved() {
        let catalog = Catalog::from_toml("\"Hi {who}\" = \"你好 {who}\"").unwrap();
        assert_eq!(catalog.tr_args("Hi {who}", &[]), "你好 {who}");
    }

    #[test]
    fn unclosed_brace_is_preserved() {
        assert_eq!(interpolate("abc {def", &[]), "abc {def");
    }

    #[test]
    fn missing_positional_value_keeps_placeholder() {
        assert_eq!(interpolate("a {} b", &[Arg::Named("x", "y")]), "a {} b");
    }

    #[test]
    fn merge_lets_user_override_win() {
        let mut catalog = Catalog::builtin_zh_cn();
        let user = Catalog::from_toml("\"Quit rustyisland\" = \"自定义退出\"").unwrap();
        catalog.merge(user);
        assert_eq!(catalog.tr("Quit rustyisland"), "自定义退出");
    }

    #[test]
    fn sync_helpers_add_and_drop_entries() {
        let mut catalog = Catalog::default();
        catalog.insert_if_absent("new", "TODO");
        catalog.insert_if_absent("new", "overwrite attempt");
        assert_eq!(catalog.get("new"), Some("TODO"));
        catalog.retain(|key| key == "other");
        assert!(catalog.is_empty());
    }

    #[test]
    fn toml_round_trips_with_sorted_keys() {
        let catalog = Catalog::from_toml("\"b\" = \"乙\"\n\"a\" = \"甲\"").unwrap();
        let text = catalog.to_toml();
        assert!(text.find("甲").unwrap_or_default() < text.find("乙").unwrap_or_default());
        assert_eq!(Catalog::from_toml(&text).unwrap(), catalog);
    }
}
