//! Notifications: Windows' toasts, read through the notification listener.
//!
//! Seeds existing Action Center notifications quietly on startup (with app icons, no peek banner),
//! then peeks for new arrivals. Falls back through WinRT `GetLogo`, `shell:AppsFolder`, and running exe icons.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Instant;

mod schedule;
use schedule::Schedule;

use island_core::notifications::Notif;
use island_core::web;
use windows::Foundation::{TypedEventHandler, Uri};
use windows::Storage::Streams::DataReader;
use windows::UI::Notifications::Management::{UserNotificationListener, UserNotificationListenerAccessStatus};
use windows::UI::Notifications::{KnownNotificationBindings, NotificationKinds, UserNotification};
use windows::Web::Http::HttpClient;
use windows::core::{HSTRING, h};

use super::image::{self, Raw};
use super::{Event, Tx, unix_now};

pub enum ToastCmd {
    Activate { id: u32, aumid: String, app: String },
    Dismiss(u32),
    Refresh,
}

fn resolve_logo(
    n: &UserNotification,
    aumid: &str,
    display: &str,
    cache: &mut HashMap<String, Option<Arc<Raw>>>,
) -> Option<Arc<Raw>> {
    let key = if !aumid.is_empty() { aumid } else { display };
    if let Some(hit) = cache.get(key) {
        return hit.clone();
    }
    // The toast's own logo, then the program's icon; Store apps the other way round (their logo is heavily padded).
    let direct = || {
        n.AppInfo()
            .ok()
            .and_then(|ai| ai.DisplayInfo().ok())
            .and_then(|di| di.GetLogo(windows::Foundation::Size { Width: 256.0, Height: 256.0 }).ok())
            .and_then(|r| image::read_stream(&r))
            .and_then(|bytes| image::decode(&bytes, 256))
            .filter(|raw| image::has_visible_pixels(raw))
            .map(|raw| image::trim_icon(raw, 96))
    };
    let program = || {
        (!aumid.is_empty())
            .then(|| super::appicon::for_app(aumid))
            .flatten()
            .or_else(|| (!display.is_empty() && display != aumid).then(|| super::appicon::for_app(display)).flatten())
    };
    let found = if aumid.contains('!') { program().or_else(direct) } else { direct().or_else(program) };
    if !key.is_empty() {
        cache.insert(key.to_string(), found.clone());
    }
    found
}

/// Icons of websites, by host, filled by the threads that fetch them.
type SiteIcons = Arc<Mutex<HashMap<String, Option<Arc<Raw>>>>>;

/// One small download, None for anything but a plain success of at most 2 MB.
fn download(client: &HttpClient, url: &str) -> Option<Vec<u8>> {
    let uri = Uri::CreateUri(&HSTRING::from(url)).ok()?;
    let buffer = client.GetBufferAsync(&uri).ok()?.join().ok()?;
    let len = buffer.Length().ok()?;
    if len == 0 || len > 2 * 1024 * 1024 {
        return None;
    }
    let mut bytes = vec![0u8; len as usize];
    DataReader::FromBuffer(&buffer).ok()?.ReadBytes(&mut bytes).ok()?;
    Some(bytes)
}

/// The site's own icon, asked from the site (no third-party icon service): its touch icon, then the icons its front
/// page names, then `favicon.ico`.
fn fetch_site_icon(host: &str) -> Option<Arc<Raw>> {
    let client = HttpClient::new().ok()?;
    // Without a User-Agent, which this client does not send by itself, many sites answer 403.
    let _ = client
        .DefaultRequestHeaders()
        .and_then(|h| h.TryAppendWithoutValidation(h!("User-Agent"), h!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) rustyisland")));
    let icon = |url: &str| {
        let raw = image::decode(&download(&client, url)?, 256)?;
        image::has_visible_pixels(&raw).then(|| image::trim_icon(raw, 96))
    };
    icon(&format!("https://{host}/apple-touch-icon.png"))
        .or_else(|| {
            let page = download(&client, &format!("https://{host}/"))?;
            web::icon_links(&String::from_utf8_lossy(&page), host).iter().find_map(|url| icon(url))
        })
        .or_else(|| icon(&format!("https://{host}/favicon.ico")))
}

/// The icon file a notification names, if it is still there and a picture.
fn saved_icon(path: &str) -> Option<Arc<Raw>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 2 * 1024 * 1024 {
        return None;
    }
    let raw = image::decode(&std::fs::read(path).ok()?, 256)?;
    image::has_visible_pixels(&raw).then(|| image::trim_icon(raw, 96))
}

/// Sends the toast on, with its website's icon when it has one: straight away if already known, else when it arrives.
fn deliver(tx: &Tx, sites: &SiteIcons, host: Option<String>, notif: Notif, icon: Option<Arc<Raw>>, peek: bool, silent: bool) -> bool {
    let id = notif.id;
    let known = host.as_ref().and_then(|h| sites.lock().ok()?.get(h).cloned());
    let icon = known.clone().flatten().or(icon);
    if !tx.send(Event::Toast { notif, icon, peek, silent }) {
        return false;
    }
    if let (Some(host), None) = (host, known) {
        let (tx, sites) = (tx.clone(), sites.clone());
        std::thread::spawn(move || {
            super::init_com();
            let found = fetch_site_icon(&host);
            super::log::log(&format!("site icon for {host}: {}", if found.is_some() { "found" } else { "not found" }));
            // only a success is kept: a site that could not be reached is asked again next time
            if let (Some(icon), Ok(mut all)) = (&found, sites.lock()) {
                all.insert(host, Some(icon.clone()));
            }
            if let Some(icon) = found {
                let _ = tx.send(Event::ToastIcon { id, icon });
            }
        });
    }
    true
}

/// A toast as the island shows it, with its app, and for a website's: the site, and the icon the browser saved.
fn convert(n: &UserNotification) -> Option<(Notif, String, String, Option<String>, Option<Arc<Raw>>, bool)> {
    let id = n.Id().ok()?;
    let (aumid, mut app) = match n.AppInfo() {
        Ok(info) => (
            info.AppUserModelId().map(|s| s.to_string()).unwrap_or_default(),
            info.DisplayInfo().and_then(|d| d.DisplayName()).map(|s| s.to_string()).unwrap_or_default(),
        ),
        Err(_) => (String::new(), String::new()),
    };
    if app.trim().is_empty() || app.starts_with("ms-resource:") {
        app = if !aumid.is_empty() { super::appicon::app_display_fallback(&aumid) } else { "App".to_string() };
    }
    // Some of Windows' own notifications use an older template, or none we can name: take whatever text there is,
    // and show the notification even without any.
    let visual = n.Notification().and_then(|n| n.Visual()).ok();
    let binding = visual.and_then(|v| {
        KnownNotificationBindings::ToastGeneric()
            .and_then(|name| v.GetBinding(&name))
            .ok()
            .or_else(|| v.Bindings().ok()?.into_iter().next())
    });
    let texts: Vec<String> = binding
        .and_then(|b| b.GetTextElements().ok())
        .map(|list| list.into_iter().filter_map(|t| t.Text().ok()).map(|s| s.to_string()).collect())
        .unwrap_or_default();
    if texts.is_empty() {
        super::log::log(&format!("notification without readable text from {app} ({aumid})"));
    }
    let mut lines = texts.into_iter();
    let title = lines.next().unwrap_or_else(|| app.clone());
    let body = lines.collect::<Vec<_>>().join("\n");
    // A website's notification: Windows' stored copy has its address and the browser's icon file, for any browser.
    // Without that, a browser on our list may still show the address as one of the lines.
    let stored = super::toastdb::find(id, &title, &body);
    let silent = stored.as_ref().is_some_and(|x| x.silent);
    let stored = stored.filter(|x| x.site.is_some());
    let browser = web::is_browser(&aumid, &app);
    let lines = body.lines().count();
    let (mut host, body) = if browser || stored.is_some() {
        web::take_origin(&body, web::is_gecko(&aumid, &app))
    } else {
        (None, body)
    };
    let logo = stored.as_ref().and_then(|x| x.icon_file.as_deref()).and_then(saved_icon);
    host = stored.as_ref().and_then(|x| x.site.clone()).or(host);
    if browser || stored.is_some() {
        // never the text: says where the site and the icon came from
        let site = host.as_deref().unwrap_or("none");
        let icon = if logo.is_some() { "saved by the browser" } else { "none saved" };
        super::log::log(&format!("web notification from {app}: {lines} lines after the title, site {site}, icon {icon}"));
    }
    // the saved icon is shown: nothing to download
    let host = if logo.is_some() { None } else { host };
    Some((Notif { id, aumid: aumid.clone(), app: app.clone(), title, body, at: unix_now() }, aumid, app, host, logo, silent))
}

pub fn spawn(tx: Tx) -> mpsc::Sender<ToastCmd> {
    let (cmd_tx, cmd_rx) = mpsc::channel::<ToastCmd>();
    let wake_tx = cmd_tx.clone();
    std::thread::spawn(move || {
        super::init_com();
        let Ok(listener) = UserNotificationListener::Current() else {
            let _ = tx.send(Event::ToastAccess(false));
            while let Ok(cmd) = cmd_rx.recv() {
                if let ToastCmd::Activate { aumid, app, .. } = cmd {
                    super::appicon::activate_notif_app(&aumid, &app);
                }
            }
            return;
        };
        let allowed = listener
            .RequestAccessAsync()
            .and_then(|o| o.join())
            .map(|s| s == UserNotificationListenerAccessStatus::Allowed)
            .unwrap_or(false);
        let _ = tx.send(Event::ToastAccess(allowed));
        if !allowed {
            while let Ok(cmd) = cmd_rx.recv() {
                if let ToastCmd::Activate { aumid, app, .. } = cmd {
                    super::appicon::activate_notif_app(&aumid, &app);
                }
            }
            return;
        }
        let token = listener
            .NotificationChanged(&TypedEventHandler::new(move |_, _| {
                let _ = wake_tx.send(ToastCmd::Refresh);
                Ok(())
            }))
            .inspect_err(|e| super::log::log(&format!("NotificationChanged unavailable ({e}), checking toast IDs")))
            .ok();
        let mut schedule = Schedule::new(token.is_some(), Instant::now());
        let mut known: HashSet<u32> = HashSet::new();
        let mut icon_cache: HashMap<String, Option<Arc<Raw>>> = HashMap::new();
        let sites = SiteIcons::default();
        let mut first = true;
        loop {
            let mut refresh = false;
            let mut handle = |cmd: ToastCmd| match cmd {
                ToastCmd::Activate { id, aumid, app } => {
                    super::appicon::activate_notif_app(&aumid, &app);
                    let _ = listener.RemoveNotification(id);
                    known.remove(&id);
                }
                ToastCmd::Dismiss(id) => {
                    let _ = listener.RemoveNotification(id);
                    known.remove(&id);
                }
                ToastCmd::Refresh => {
                    refresh = true;
                }
            };
            let received = match schedule.wait(Instant::now()) {
                Some(timeout) => cmd_rx.recv_timeout(timeout),
                None => cmd_rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
            };
            match received {
                Ok(cmd) => {
                    handle(cmd);
                    while let Ok(more) = cmd_rx.try_recv() {
                        handle(more);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    if let Some(t) = token {
                        let _ = listener.RemoveNotificationChanged(t);
                    }
                    return;
                }
            }
            if !schedule.due(Instant::now(), refresh, super::toastdb::toast_ids) {
                continue;
            }
            if let Ok(list) = listener.GetNotificationsAsync(NotificationKinds::Toast).and_then(|o| o.join()) {
                let mut now_ids = HashSet::new();
                let mut items: Vec<UserNotification> = Vec::new();
                for n in list {
                    if let Ok(id) = n.Id() {
                        now_ids.insert(id);
                        items.push(n);
                    }
                }
                if first {
                    // Seed up to the latest 10 existing notifications quietly without peeking.
                    let start = items.len().saturating_sub(10);
                    for n in &items[start..] {
                        if let Some((notif, aumid, display, host, logo, silent)) = convert(n) {
                            let icon = logo.or_else(|| resolve_logo(n, &aumid, &display, &mut icon_cache));
                            if !deliver(&tx, &sites, host, notif, icon, false, silent) {
                                if let Some(t) = token {
                                    let _ = listener.RemoveNotificationChanged(t);
                                }
                                return;
                            }
                        }
                    }
                } else {
                    for n in &items {
                        let Ok(id) = n.Id() else { continue };
                        if !known.contains(&id) {
                            if let Some((notif, aumid, display, host, logo, silent)) = convert(n) {
                                let icon = logo.or_else(|| resolve_logo(n, &aumid, &display, &mut icon_cache));
                                if !deliver(&tx, &sites, host, notif, icon, true, silent) {
                                    if let Some(t) = token {
                                        let _ = listener.RemoveNotificationChanged(t);
                                    }
                                    return;
                                }
                            }
                        }
                    }
                }
                known = now_ids;
                first = false;
                schedule.success(Instant::now());
            } else {
                schedule.failure(Instant::now());
            }
        }
    });
    cmd_tx
}
