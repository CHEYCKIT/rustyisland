//! rustyisland's logic, kept free of Windows and GPUI so it is tested on any machine (CI runs it on Linux too).
//!
//! The app crate (`rustyisland`) only turns these into windows: it feeds events in (pointer, clipboard, media, toast,
//! full screen), asks `Island::target` what the shape should be, and draws it.

pub mod bus;
pub mod calendar;
pub mod clipboard;
pub mod clock;
pub mod color;
pub mod cover;
pub mod devices;
pub mod flip;
pub mod geometry;
pub mod icon;
pub mod i18n;
pub mod look;
pub mod marquee;
pub mod media;
pub mod motion;
pub mod notifications;
pub mod portable;
pub mod settings;
pub mod shape;
pub mod shelf;
pub mod state;
pub mod stopwatch;
pub mod timer;
pub mod toastxml;
pub mod track_change;
pub mod update;
pub mod wash;
pub mod waveform;
pub mod web;
