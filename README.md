# rustyisland <img width="60" height="25" alt="Code_Generated_Image" src="https://github.com/user-attachments/assets/41988f07-8814-4fa4-a27a-343cc8f1ce37" />




A notch / pill / island for Windows, as a [rustyfiles](https://github.com/gelenmedya/rustyfiles) add-on.

It sits at the top of the screen and opens when you hover it. Five things, done well:

- **Music**: what is playing, with cover art (click it to open the player app), play/pause, previous, next, song-colored seek bar with hover time, volume slider with click-to-mute, and a cover-blur toggle (any app that shows up in Windows' media controls). A player filter in Settings whitelists or blacklists apps.
- **Calendar**: reads rustyfiles' cached calendar (`%APPDATA%\rustyfiles\calendar*.ics`) with a week strip and upcoming reminder display in the closed notch.
- **Timer**: countdown timer with presets, quick adjustments, completion chime, and a compact mini-notch countdown while running.
  - **Focus**: one countdown with no break rounds. Notification pop-ups are held while it runs; the notifications still arrive in their tab.
- **Notifications**: Windows toasts appear in the island with app icons instead of as pop-ups, and peek even while hidden in full screen, maximized, or Always hide mode.
- **Clipboard**: a searchable history of copied text and images, with thumbnails and pins. Click an entry to copy it again.

## Screenshots

Closed, flush with the top edge:

<img width="435" height="59" alt="image" src="https://github.com/user-attachments/assets/ab251926-5905-476f-88ec-67935e9ded43" />

Open on hover:

<img width="680" height="281" alt="image" src="https://github.com/user-attachments/assets/50745671-f95f-43cf-b38c-b646fe2c8b56" />

## Look

| Setting | Options |
| --- | --- |
| Style | Notch (flush with the top edge) or Pill (floating, with a gap to the top edge) |
| Backdrop | HyperGlass, Acrylic, Mica, and Mica Alt run through rustyfiles' live `rf-glass` engine with distinct frost/tint looks; Solid is plain opaque dark or light |
| Size | 60 % to 160 % |
| Idle notch | Off, Battery (icon + %), Time (follows Windows 12h/24h format), or Date; upcoming calendar reminders appear automatically from their reminder lead time |
| Opening | on hover (with a delay you set) or on click |
| Always hide | keeps the closed island hidden until you hover the top strip (notifications, OSD, and new-song flashes still show) |
| Full screen | hides while a video or game is full screen; hovering the thin top strip reveals it smoothly, and notifications still peek |
| Maximized | optionally hides while a window is maximized (off by default); top-strip hover reveals it smoothly, and notifications still peek |

## Notifications: turn Windows' pop-ups off

rustyisland reads the toasts Windows receives. It cannot stop Windows from also showing them, so you get each one twice
unless you switch Windows' pop-ups off: **Settings › System › Notifications › Notification banners** (per app, or turn the
banners off for all). Notifications still reach the Action Center and rustyisland.

## Device batteries

The Devices tab shows the battery levels Windows knows about, mostly Bluetooth mice, keyboards, headsets and controllers. Devices on a maker's own USB dongle do not report to Windows.

## Privacy

- The clipboard history (text and images) lives in memory. It is written to disk (`clipboard.json` and `clips/`) only if you turn on **Keep clipboard history**.
- Copies that password managers mark as sensitive (Windows' "exclude from history" formats) are never recorded.
- Nothing you copy, play or receive is sent anywhere.
- For a website's notification, the island looks up the site and the icon your browser saved in Windows' own notification database on this PC (read-only). Only when there is no saved icon does it fetch one from that site, or from wherever its page keeps the icon (no third-party icon service).

## Settings

`%APPDATA%\rustyisland\settings.toml`, created on first run; every field is optional. You can also change settings from
the gear tab inside the island. Launching `rustyisland.exe` again opens Settings, and `rustyisland.exe --quit` exits it.

## Building

```
cargo test -p island-core              # the logic, runs anywhere
cargo build --release -p rustyisland   # Windows 10/11, needs the MSVC build tools
```

`crates/island-core` has the logic with no Windows or GPUI in it (settings, layout, springs, hover rules, clipboard
history, notification feed); `crates/rustyisland` is the Windows program.

MIT licensed.

## Status

0.4.2 is experimental: it builds in CI and its logic is unit-tested (114 tests), but it has not been tested on a live Windows desktop
in this release.

New in 0.4.2:
- **Clickable notifications**: clicking a notification card in the Notifications tab or while peeking focuses or activates the source app (packaged UWP/MSIX, Squirrel/Electron, or tray-minimized desktop apps), clears the toast from Windows Action Center, and closes the island. Dismiss (`×`) removes the toast from Action Center too.
- **Steady peek hover & event wakeup**: hovering a peeking notification holds it steady for 0.75 s before expanding so clicks land cleanly, and `UserNotificationListener::NotificationChanged` wakes the toast reader immediately.

New in 0.4.1:
- **Instant music animations**: clicking Play/Pause or Next/Previous now animates immediately on click (optimistic cover scale/brightness, play/pause icon, card flip, and title/artist fade-out) instead of waiting on a 1 s poll.
- **Event-driven media updates**: subscribed to Windows GSMTC push events (`PlaybackInfoChanged`, `MediaPropertiesChanged`, `TimelinePropertiesChanged`, `SessionsChanged`, `CurrentSessionChanged`), stopped blocking on transport async ops, and decoded album cover art in a single pass.

New in 0.4.0:
- Added **Calendar** (reads `%APPDATA%\rustyfiles\calendar*.ics` with week strip and upcoming reminder peek) and **Timer** (presets, adjustments, chime, mini-notch countdown) tabs; removed tab-disabling Settings toggles so all five tabs stay available.
- Added **Always hide** (hides at rest until hovering the top wake strip; launching again still opens Settings, and notifications/OSD/new-song flashes still show).
- Added **Idle notch** selector (`Off`, `Battery`, `Time` following Windows 12h/24h format, `Date`) with automatic upcoming calendar reminders.
- Added Music animations and typography polish (play/pause cover scale & brightness, horizontal cover flip and fade-up title/artist on track change, song-colored seekbar, filled transport glyphs, cover-blur toggle button, system-matched fonts).
- Added external **Volume / Mute** (Core Audio callback) and **Brightness** OSD mini-islands.
- Added concave top-left/top-right notch ears with album-edge color blending and a continuous 1 px border path (clamped cleanly during hide retraction).
- Added notification app icon fallback resolution, quiet Action Center startup seeding, and smooth notification peeks even when hidden in full screen, maximized, or Always hide mode.
- Fixed window viewport clipping at 120–130%+ scale by moving `SetWindowPos` into an async GPUI task so bounds updates replay cleanly without re-entrant borrow errors.

New in 0.3.x (0.3.5 brings back the music player filter as a dedicated Settings page — whitelist or blacklist apps — and tidies the Settings rows; 0.3.4 made long titles scroll like Spotify's — a hover starts one round trip that carries on without the pointer, rests at the end, comes back at the same speed, and holds still when the pointer returns — and cut the window to exactly the island's shape so no dark line shows under the rim; 0.3.3 fixed startup horizontal alignment, lower corner edge halo/gap, Show Desktop / 3-finger swipe down interference, and volume slider centering; 0.3.2 moved Notch/Pill buttons between Size and Quit and added "Mini player on new song"):
- Fixed the opaque white background across all themes by opening the overlay window directly without `gpui_component`'s `Root` wrapper.
- Subclassed the overlay window to be truly frameless (`WM_NCCALCSIZE`), removed DWM border/rounding/shadow artifacts, applied exact rounded region clipping with `client_origin_in_window` offset, and added explicit corner radii on all images/veils.
- Drove `HyperGlass`, `Acrylic`, `Mica`, and `Mica Alt` through `rf-glass` with distinct optical looks and light/dark theme support (`Solid` detaches glass).
- Compacted island height and cover art to match the reference layout.
- Fixed top-edge wake-strip hover in fullscreen and maximized modes so the notch reveals and hides smoothly.
- Fixed Pill mode top-edge hover flicker by bridging the top gap during hover hit-testing.
- Clicking the album cover art focuses or opens the music player app (with improved app icon lookup via `AppInfo`, `shell:AppsFolder`, and normalized exe names).
- Added clipboard image support (PNG, `CF_DIBV5`, `CF_DIB` capture, thumbnails, search by dimensions, delete button, optional disk persistence, and dual `PNG` + `CF_DIB` copy-back).
- Reduced frame drops while typing in other apps (async `SetWindowRgn` with `bRedraw = false`, empty `rf-glass` shape when hidden, smart z-order check, background cover-watch thread, diffed media/volume events, adaptive 8 ms / 32 ms polling).
- Added `Close with rustyfiles` (`--quit-with`) and brief mini bar flash on song change.
- Log file: `%APPDATA%\rustyisland\log.txt`.

0.3.4: long titles scroll like Spotify's (a hover starts one round trip that carries on without the pointer, rests at the end,
comes back at the same speed, and holds still when the pointer returns); the window is cut to exactly the island's shape, so
no dark line shows under the rim.

0.5.0:
- **Language** follows rustyfiles (`--lang`): English, French, Turkish and Simplified Chinese are built in. To add another, put an
  `i18n/<code>.toml` next to `rustyisland.exe` (`de.toml`, `ja.toml`, ...); the English text is the key (see `i18n/fr.toml` in the source).
- **Notch**: no outline along the top edge, and glass backdrops use a plain straight-sided notch (the curved ears are kept for Solid);
  the pale ring around the island (issue 13) is gone.
- **Notifications and Clipboard** fill the panel and scroll (wheel, with a thin scrollbar). Clipboard entries show as a list or as cards (Settings).
- **Timer tab** has Clock, Timer and Stopwatch (with laps); the view you leave it on is the one you get back.
- **Idle notch** can show several widgets at once (Date, Time, Battery).
- **Always show** keeps the closed island on screen over full-screen programs and maximized windows (it overrides Always hide).
- **Calendar** has a Month view. **Right click** anywhere on the island: Settings, Pin, Exit. The pin dot has a hint.
- **Portable rustyfiles**: the island keeps its settings, clipboard history and log in its own folder inside the portable copy.

0.5.1: the shell's own volume/brightness on-screen indicator is kept hidden while the island runs, so only the island's
mini OSD appears (the host window is restored when the island exits).
- **Start with Windows** is off until you turn it on in Settings. Once on, it is written again at every start, so it follows the new version folder after an update.
- **MusicBee** does not publish itself to Windows' media controls. Install the "Windows 10 media integration" / SMTC plugin for MusicBee (or any
  player that shows in the Windows volume flyout) and it appears in the island.
- Notification pictures are not available: Windows gives the island the text and the app's icon only.
