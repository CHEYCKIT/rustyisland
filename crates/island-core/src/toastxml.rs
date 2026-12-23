//! A notification's XML as Windows stores it. The notification listener hands over only the two or three lines of
//! text; the site a web notification came from and the icon the browser saved for it are in the XML alone.

use crate::web;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ToastXml {
    /// The text lines, the attribution left out.
    pub texts: Vec<String>,
    /// The website, from the attribution line ("web.whatsapp.com", "via www.bennish.net").
    pub site: Option<String>,
    /// The notification's own picture, when it is a file on this PC.
    pub icon_file: Option<String>,
    /// The app asked for no sound, usually because it plays one of its own.
    pub silent: bool,
}

impl ToastXml {
    /// Whether this is the notification the listener described: the same title and the same remaining text.
    /// Spacing is not compared.
    pub fn is(&self, title: &str, body: &str) -> bool {
        let squeeze = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut texts = self.texts.iter();
        let Some(first) = texts.next() else { return false };
        let rest = texts.map(String::as_str).collect::<Vec<_>>().join(" ");
        // the listener may or may not repeat the attribution as a last line
        squeeze(first) == squeeze(title) && squeeze(body).starts_with(&squeeze(&rest))
    }
}

/// Whether only the title is the same: tells a lookup that missed on the text from one that missed altogether.
impl ToastXml {
    pub fn has_title(&self, title: &str) -> bool {
        self.texts.first().is_some_and(|t| t.split_whitespace().eq(title.split_whitespace()))
    }
}

pub fn parse(xml: &str) -> ToastXml {
    let mut toast = ToastXml::default();
    let mut images: Vec<(bool, String)> = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find('<') {
        rest = &rest[start..];
        let Some(end) = tag_end(rest) else { break };
        let tag = &rest[..end];
        rest = &rest[end + 1..];
        let name = tag[1..].split(|c: char| c.is_ascii_whitespace() || c == '/').next().unwrap_or("");
        if name == "text" && !tag.ends_with('/') {
            let text = unescape(rest.split("</text>").next().unwrap_or(""));
            if web::attribute(tag, "placement") == Some("attribution") {
                toast.site = web::site_of_attribution(&text);
            } else {
                toast.texts.push(text);
            }
        } else if name == "audio" {
            toast.silent = matches!(web::attribute(tag, "silent"), Some("true" | "1"));
        } else if name == "image" {
            // the app's logo slot; Gecko browsers' older template has no placement, and the hero and inline
            // pictures are not icons
            let placement = web::attribute(tag, "placement");
            if let (None | Some("appLogoOverride"), Some(src)) = (placement, web::attribute(tag, "src"))
                && let Some(path) = local_file(&unescape(src))
            {
                images.push((placement.is_some(), path));
            }
        }
    }
    images.sort_by_key(|(logo, _)| !logo);
    toast.icon_file = images.into_iter().next().map(|(_, path)| path);
    toast
}

/// The index of the `>` that closes the tag starting at 0; one inside a quoted value does not count.
fn tag_end(s: &str) -> Option<usize> {
    let mut quote = None;
    for (i, c) in s.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '>' => return Some(i),
            None => {}
        }
    }
    None
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let known = rest.find(';').filter(|&end| end <= 10).and_then(|end| {
            let c = match &rest[1..end] {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                n => {
                    let n = n.strip_prefix('#')?;
                    let code = match n.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16),
                        None => n.parse(),
                    };
                    char::from_u32(code.ok()?)?
                }
            };
            Some((c, end))
        });
        let (c, end) = known.unwrap_or(('&', 0));
        out.push(c);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

/// `C:\...` or `file:///C:/...` as a Windows path. Anything else (the web, a network share) is left alone: showing
/// a notification must not open a connection of its own.
fn local_file(src: &str) -> Option<String> {
    let path = match src.strip_prefix("file:///") {
        Some(rest) => percent_decode(rest).replace('/', "\\"),
        None => src.to_string(),
    };
    let b = path.as_bytes();
    (b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\').then_some(path)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_notification_says_so() {
        assert!(parse(r#"<toast><audio silent="true"/></toast>"#).silent);
        assert!(!parse(r#"<toast><audio src="ms-winsoundevent:Notification.Default"/></toast>"#).silent);
        assert!(!parse("<toast/>").silent);
    }

    // both as found in a real notification database, the user's folder renamed
    const ZEN: &str = r#"<toast launch="program&#xA;zen&#xA;{&quot;origin&quot;:&quot;https://www.bennish.net&quot;}"><visual><binding template="ToastImageAndText04"><image id="1" src="file:///C:/Users/me/AppData/Local/Temp/notificationimages/5647.png"/><text id="1">Notification #3</text><text id="2">This is the text body of the notification.   Pretty cool, huh?</text><text id="3" placement="attribution">via www.bennish.net</text></binding></visual></toast>"#;
    const QUETTA: &str = r#"<toast launch="0|1|https://www.bennish.net/|n#1" displayTimestamp="2026-12-23T08:41:11Z">   <visual>    <binding template="ToastGeneric">     <text>Notification #1</text>     <text>Pretty cool &amp; new</text>     <text placement="attribution">www.bennish.net</text>     <image placement="appLogoOverride" src="C:\Users\me\AppData\Local\Quetta\User Data\Notification Resources\7de1.tmp" hint-crop="none"/>    </binding>   </visual>  </toast>"#;

    #[test]
    fn a_gecko_notification() {
        let t = parse(ZEN);
        assert_eq!(t.site.as_deref(), Some("www.bennish.net"));
        assert_eq!(t.icon_file.as_deref(), Some(r"C:\Users\me\AppData\Local\Temp\notificationimages\5647.png"));
        assert!(t.is("Notification #3", "This is the text body of the notification. Pretty cool, huh?"));
        assert!(!t.is("Notification #2", "This is the text body of the notification. Pretty cool, huh?"));
    }

    #[test]
    fn a_chromium_notification() {
        let t = parse(QUETTA);
        assert_eq!(t.site.as_deref(), Some("www.bennish.net"));
        assert_eq!(t.icon_file.as_deref(), Some(r"C:\Users\me\AppData\Local\Quetta\User Data\Notification Resources\7de1.tmp"));
        assert_eq!(t.texts, ["Notification #1", "Pretty cool & new"]);
        assert!(t.is("Notification #1", "Pretty cool & new\nwww.bennish.net"));
    }

    #[test]
    fn a_program_has_no_site_and_a_web_picture_is_left_alone() {
        let t = parse(r#"<toast><visual><binding template="ToastGeneric"><text>Hi</text><text placement="attribution">via SMS</text><image placement="appLogoOverride" src="https://example.com/a.png"/><image placement="hero" src="C:\a\b.png"/></binding></visual></toast>"#);
        assert_eq!((t.site, t.icon_file), (None, None));
        assert_eq!(parse("<toast><text").texts, Vec::<String>::new());
    }
}
