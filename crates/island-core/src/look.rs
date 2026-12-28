//! Live theme synchronization from RustyFiles' `%LOCALAPPDATA%\rustyfiles-addons\look.json`.

use serde_json::Value;

use crate::settings::Backdrop;

/// HyperGlass slider values from `look.json` (`0..=100`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlassSliders {
    pub frost: f32,
    pub tint: f32,
    pub refraction: f32,
    pub saturation: f32,
    pub surface: f32,
}

/// Parsed snapshot of RustyFiles' resolved look (`look.json`, version 1).
#[derive(Clone, Debug, PartialEq)]
pub struct RustyLook {
    pub dark: bool,
    pub black: bool,
    pub material: Option<Backdrop>,
    pub glass: Option<GlassSliders>,
    /// `0xRRGGBB` accent color.
    pub accent: u32,
    /// `0xRRGGBB` text color readable on `accent`.
    pub accent_text: u32,
    /// Interface font family configured in RustyFiles, if non-empty.
    pub font: Option<String>,
    /// `0xRRGGBB` primary text color blended over the base surface.
    pub text: u32,
    /// `0xRRGGBB` secondary text color blended over the base surface.
    pub text_secondary: u32,
    /// `0xRRGGBBAA` card fill.
    pub card: u32,
    /// `0xRRGGBBAA` hover fill.
    pub hover: u32,
    /// `0xRRGGBBAA` selection/control fill.
    pub selection: u32,
    /// `0xRRGGBBAA` border color.
    pub border: u32,
    /// `0xRRGGBBAA` divider color.
    pub divider: u32,
    /// `0xRRGGBBAA` window background color.
    pub window_bg: u32,
}

/// Parses `#RRGGBB` or `#RRGGBBAA` into `0xRRGGBBAA`.
pub fn parse_hex_rgba(s: &str) -> Option<u32> {
    let h = s.trim().strip_prefix('#')?;
    match h.len() {
        6 => u32::from_str_radix(h, 16).ok().map(|rgb| (rgb << 8) | 0xff),
        8 => u32::from_str_radix(h, 16).ok(),
        _ => None,
    }
}

/// Composites `fg` (`0xRRGGBBAA`) over opaque `bg` (`0xRRGGBB`) and returns opaque `0xRRGGBB`.
pub fn blend_over(fg: u32, bg: u32) -> u32 {
    let a = (fg & 0xff) as f32 / 255.0;
    let inv = 1.0 - a;
    let ch = |fg_shift: u32, bg_shift: u32| -> u32 {
        let f = ((fg >> fg_shift) & 0xff) as f32;
        let b = ((bg >> bg_shift) & 0xff) as f32;
        (f * a + b * inv).round().clamp(0.0, 255.0) as u32
    };
    (ch(24, 16) << 16) | (ch(16, 8) << 8) | ch(8, 0)
}

impl RustyLook {
    /// Parses a RustyFiles `look.json` payload. Returns `None` if it is invalid JSON or lacks an accent color.
    pub fn from_json(raw: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(raw).ok()?;
        let theme_str = v.get("theme").and_then(Value::as_str);
        let black = theme_str == Some("black");
        let dark = black || theme_str != Some("light");
        let material = match v.get("material").and_then(Value::as_str) {
            Some("solid") => Some(Backdrop::Solid),
            Some("mica") => Some(Backdrop::Mica),
            Some("mica_alt") => Some(Backdrop::MicaAlt),
            Some("acrylic") => Some(Backdrop::Acrylic),
            Some("glass") => Some(Backdrop::HyperGlass),
            _ => None,
        };
        let glass = v.get("glass").and_then(Value::as_object).map(|g| {
            let num = |k: &str, d: f32| {
                g.get(k)
                    .and_then(Value::as_f64)
                    .map(|x| x as f32)
                    .unwrap_or(d)
                    .clamp(0.0, 100.0)
            };
            GlassSliders {
                frost: num("frost", 50.0),
                tint: num("tint", 50.0),
                refraction: num("refraction", 50.0),
                saturation: num("saturation", 50.0),
                surface: num("surface", 50.0),
            }
        });
        let base = if dark { 0x18181cu32 } else { 0xf3f3f3u32 };
        let colors = v.get("colors");
        let col = |key: &str| -> Option<u32> {
            colors
                .and_then(|c| c.get(key))
                .and_then(Value::as_str)
                .and_then(parse_hex_rgba)
        };
        let accent_rgba = v
            .get("accent")
            .and_then(Value::as_str)
            .and_then(parse_hex_rgba)
            .or_else(|| col("accent"))?;
        let accent = accent_rgba >> 8;
        let accent_text_rgba = col("accent_text").unwrap_or(if dark { 0x050505ff } else { 0xffffffff });
        let accent_text = blend_over(accent_text_rgba, accent);
        let font = v
            .get("font")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let text_rgba = col("text").unwrap_or(if dark { 0xf2f0ecff } else { 0x141416ff });
        let text_sec_rgba = col("text_secondary").unwrap_or(if dark { 0xffffffb3 } else { 0x000000a6 });
        let card = col("card").unwrap_or(if dark { 0x2c2c2cff } else { 0xffffffff });
        let hover = col("hover").unwrap_or(if dark { 0xffffff0f } else { 0x0000000f });
        let selection = col("selection").unwrap_or(if dark { 0xffffff16 } else { 0x00000014 });
        let border = col("border").unwrap_or(if dark { 0xffffff14 } else { 0x0000001a });
        let divider = col("divider").unwrap_or(border);
        let window_bg = col("window").unwrap_or(if dark { 0x202020ff } else { 0xf3f3f3ff });
        Some(Self {
            dark,
            black,
            material,
            glass,
            accent,
            accent_text,
            font,
            text: blend_over(text_rgba, base),
            text_secondary: blend_over(text_sec_rgba, base),
            card,
            hover,
            selection,
            border,
            divider,
            window_bg,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rustyfiles_look_json() {
        let sample = r##"{
          "version": 1,
          "theme": "dark",
          "material": "mica_alt",
          "glass": null,
          "accent": "#F38064",
          "font": "Cal Sans Flex Text UI",
          "colors": {
            "window": "#20202066",
            "card": "#2C2C2C",
            "text": "#FFFFFFF0",
            "text_secondary": "#FFFFFFB3",
            "border": "#FFFFFF14",
            "divider": "#FFFFFF12",
            "accent": "#F38064",
            "accent_text": "#000000E6",
            "hover": "#FFFFFF0F",
            "selection": "#FFFFFF16"
          }
        }"##;
        let look = RustyLook::from_json(sample).expect("valid look.json");
        assert!(look.dark);
        assert!(!look.black);
        assert_eq!(look.material, Some(Backdrop::MicaAlt));
        assert_eq!(look.glass, None);
        assert_eq!(look.accent, 0xF38064);
        assert_eq!(look.font.as_deref(), Some("Cal Sans Flex Text UI"));
        assert_eq!(look.card, 0x2C2C2CFF);
        assert_eq!(look.hover, 0xFFFFFF0F);
        assert_eq!(look.selection, 0xFFFFFF16);
        assert_eq!(look.border, 0xFFFFFF14);
        assert_eq!(look.divider, 0xFFFFFF12);
        assert_eq!(look.window_bg, 0x20202066);
        assert_eq!(look.text, blend_over(0xFFFFFFF0, 0x18181C));
        assert_eq!(look.text_secondary, blend_over(0xFFFFFFB3, 0x18181C));
        assert_eq!(look.accent_text, blend_over(0x000000E6, 0xF38064));
    }

    #[test]
    fn parses_black_and_hyperglass_sliders() {
        let black = RustyLook::from_json(r##"{"theme":"black","material":"solid","accent":"#F38064"}"##)
            .expect("black look");
        assert!(black.dark && black.black);
        assert_eq!(black.material, Some(Backdrop::Solid));

        let glass = RustyLook::from_json(
            r##"{"theme":"dark","material":"glass","accent":"#F38064","glass":{"frost":52,"tint":40,"refraction":70,"saturation":60,"surface":35}}"##,
        )
        .expect("glass look");
        assert_eq!(glass.material, Some(Backdrop::HyperGlass));
        assert_eq!(
            glass.glass,
            Some(GlassSliders { frost: 52.0, tint: 40.0, refraction: 70.0, saturation: 60.0, surface: 35.0 })
        );
    }

    #[test]
    fn parse_hex_and_missing_accent() {
        assert_eq!(parse_hex_rgba("#F38064"), Some(0xF38064FF));
        assert_eq!(parse_hex_rgba("#FFFFFFB3"), Some(0xFFFFFFB3));
        assert_eq!(parse_hex_rgba("bad"), None);
        assert_eq!(RustyLook::from_json("{}"), None);
    }
}
