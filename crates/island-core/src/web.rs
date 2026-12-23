//! Website notifications arrive under the browser's name, with the site's address as one of the text lines.

const BROWSERS: [&str; 8] = ["chrome", "msedge", "firefox", "brave", "opera", "vivaldi", "arc", "zen"];

pub fn is_browser(app_id: &str, display: &str) -> bool {
    let words = format!("{app_id} {display}").to_ascii_lowercase();
    words.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| BROWSERS.contains(&w) || w == "edge")
}

/// The host, when a line is nothing but a web address ("web.whatsapp.com", "https://github.com/").
pub fn host_of(line: &str) -> Option<String> {
    let t = line.trim();
    let t = t.strip_prefix("https://").unwrap_or(t);
    let t = t.trim_end_matches('/').to_ascii_lowercase();
    let labels: Vec<&str> = t.split('.').collect();
    let ok_label = |l: &&str| !l.is_empty() && !l.starts_with('-') && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    let tld = labels.last()?;
    (t.len() <= 80 && labels.len() >= 2 && labels.iter().all(ok_label) && tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()))
        .then_some(t)
}

/// Splits the site's line out of a notification's body: `(host, body without that line)`.
pub fn take_origin(body: &str) -> (Option<String>, String) {
    let mut host = None;
    let rest: Vec<&str> = body
        .lines()
        .filter(|l| match (host.is_none(), origin_line(l)) {
            (true, Some(h)) => {
                host = Some(h);
                false
            }
            _ => true,
        })
        .collect();
    (host, rest.join("\n"))
}

/// The site of an origin line: a bare address, or one that the browser introduces ("via web.whatsapp.com").
fn origin_line(line: &str) -> Option<String> {
    let t = line.trim();
    let t = ["via ", "from "].iter().find_map(|p| t.strip_prefix(p)).unwrap_or(t);
    host_of(t)
}

/// The icons a site's front page names (`<link rel="...icon..." href="...">`), as https addresses, the touch icons
/// (large) first. SVG icons are left out: Windows cannot decode them.
pub fn icon_links(html: &str, host: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut found: Vec<(bool, String)> = Vec::new();
    let mut from = 0;
    while let Some(i) = lower[from..].find("<link") {
        let start = from + i;
        let Some(len) = lower[start..].find('>') else { break };
        from = start + len;
        let tag = &html[start..from];
        let Some(rel) = attribute(tag, "rel").map(|r| r.to_ascii_lowercase()) else { continue };
        if !rel.contains("icon") || rel.contains("mask-icon") {
            continue;
        }
        let Some(href) = attribute(tag, "href") else { continue };
        let href = href.trim().replace("&amp;", "&");
        if href.split(['?', '#']).next().is_some_and(|p| p.to_ascii_lowercase().ends_with(".svg")) {
            continue;
        }
        let url = if href.starts_with("https://") {
            href
        } else if let Some(rest) = href.strip_prefix("//") {
            format!("https://{rest}")
        } else if href.is_empty() || href.split(['/', '?']).next().is_some_and(|first| first.contains(':')) {
            continue; // data:, http:, ...
        } else {
            format!("https://{host}/{}", href.trim_start_matches("./").trim_start_matches('/'))
        };
        found.push((rel.contains("apple-touch"), url));
    }
    found.sort_by_key(|(touch, _)| !touch);
    found.into_iter().map(|(_, url)| url).take(4).collect()
}

/// The value of one attribute of a tag, quoted or not.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name) {
        let start = from + i;
        from = start + name.len();
        if !lower[..start].ends_with(|c: char| c.is_ascii_whitespace() || c == '"' || c == '\'') {
            continue;
        }
        let Some(value) = tag[from..].trim_start().strip_prefix('=').map(str::trim_start) else { continue };
        return match value.chars().next()? {
            q @ ('"' | '\'') => value[1..].split(q).next(),
            _ => value.split(|c: char| c.is_ascii_whitespace()).next(),
        };
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browsers_are_recognised_by_whole_words() {
        assert!(is_browser("Chrome", "Google Chrome"));
        assert!(is_browser("MSEdge", "Microsoft Edge"));
        assert!(!is_browser("Spotify.exe", "Spotify"));
        assert!(!is_browser("SearchApp", "Search"));
    }

    #[test]
    fn an_introduced_address_is_the_origin_too_but_a_sentence_is_not() {
        assert_eq!(take_origin("via web.whatsapp.com\nHi"), (Some("web.whatsapp.com".into()), "Hi".into()));
        assert_eq!(take_origin("Visit github.com").0, None);
    }

    #[test]
    fn icon_links_of_a_page() {
        let html = r#"<head>
            <link rel="stylesheet" href="/a.css">
            <link rel="shortcut icon" href="img/fav.png?v=2&amp;x=1">
            <LINK REL=icon HREF=//static.example.net/i.ico>
            <link rel="icon" type="image/svg+xml" href="/i.svg">
            <link rel="mask-icon" href="/mask.png">
            <link data-href="/no.png" rel="apple-touch-icon" href='https://example.com/touch.png'>
            <link rel="icon" href="data:image/png;base64,AAAA">
        </head>"#;
        assert_eq!(
            icon_links(html, "example.com"),
            [
                "https://example.com/touch.png",
                "https://example.com/img/fav.png?v=2&x=1",
                "https://static.example.net/i.ico",
            ]
        );
        assert!(icon_links("<link rel=icon", "example.com").is_empty());
    }

    #[test]
    fn a_line_that_is_only_an_address_is_the_origin() {
        assert_eq!(take_origin("web.whatsapp.com\nHello"), (Some("web.whatsapp.com".into()), "Hello".into()));
        assert_eq!(take_origin("See you at 3.30").0, None);
        assert_eq!(take_origin("e.g. this").0, None);
        assert_eq!(host_of("192.168.0.1"), None);
    }
}
