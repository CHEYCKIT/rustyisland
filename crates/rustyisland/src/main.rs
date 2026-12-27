#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod glass;
#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() {
    app::run();
    // Put back Windows' own notification banners and sounds, and the shell's volume/brightness hosts, on the way out.
    win::quiet::shutdown();
    win::osd::shutdown();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("rustyisland runs on Windows 10 and 11 only");
}
