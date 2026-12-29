#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod app;
#[cfg(any(windows, test))]
mod time_labels;
#[cfg(windows)]
mod glass;
#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() {
    app::run();
    // The OSD watchdog minimized the shell's volume/brightness host; hand it back on the way out.
    win::osd::shutdown();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("rustyisland runs on Windows 10 and 11 only");
}
