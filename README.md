# rustyisland <img width="60" height="25" alt="Code_Generated_Image" src="https://github.com/user-attachments/assets/41988f07-8814-4fa4-a27a-343cc8f1ce37" />




A notch / pill / island for Windows, as a [rustyfiles](https://github.com/gelenmedya/rustyfiles) add-on.

It sits at the top of the screen and opens when you hover it. Five things, done well:

- **Music**: what is playing, with cover art (click it to open the player app), play/pause, previous, next, song-colored seek bar with hover time, volume slider with click-to-mute, and a cover-blur toggle (any app that shows up in Windows' media controls). A player filter in Settings whitelists or blacklists apps.
- **Calendar**: reads rustyfiles' cached calendar (`%APPDATA%\rustyfiles\calendar*.ics`) with a week strip and upcoming reminder display in the closed notch.
- **Timer**: countdown timer with presets, quick adjustments, completion chime, and a compact mini-notch countdown while running.
  - **Focus**: one countdown with no break rounds. Notification pop-ups are held while it runs; the notifications still arrive in their tab.
- **Notifications**: Windows toasts appear in the island with app icons, and peek even while hidden in full screen, maximized, or Always hide mode. Two switches hide Windows' own banners and mute its notification sounds.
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

rustyisland reads the toasts Windows receives. Windows also shows them itself, so you get each one twice unless you switch
Windows' pop-ups off. Two switches in Settings do it for you while rustyisland runs:

- **Hide Windows banners** turns "Show notification banners" off for every app (including apps that notify for the first
  time once Windows has their key). The values it changed come back when you switch it off or when rustyisland exits.
- **Mute Windows sounds** turns "Allow notifications to play sounds" off while rustyisland runs, and puts it back on exit.
  The island's own **Sound** switch, beside the idle choices, plays its built-in chime instead.

Neither turns the notifications themselves off: they still reach the Action Center and rustyisland. You can also set them
by hand under **Settings › System › Notifications**; a brand-new app's very first toast may still show its banner once
before the island can turn it off.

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
