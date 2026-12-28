//! Master volume and mute of the default speakers, with instant Core Audio callback notifications
//! (adapted from rustyfiles' `rf-win/src/sysstatus/audio.rs`).
//! Our own writes carry `OWN_CONTEXT` so dragging the in-island slider never triggers an external OSD flash.

#![allow(non_snake_case)]

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
    IAudioMeterInformation,
};
use windows::Win32::Media::Audio::{
    AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE, EDataFlow, ERole, IMMDeviceEnumerator, IMMNotificationClient,
    IMMNotificationClient_Impl, MMDeviceEnumerator, eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::core::{GUID, PCWSTR, implement};

use super::{Event, Tx};

/// Marks writes originating from our own in-island controls so `OnNotify` ignores their echo.
const OWN_CONTEXT: GUID = GUID::from_u128(0x6d2f_8c41_3a19_4e7b_9b52_1c40_e8a3_71d2);
const BURST: Duration = Duration::from_millis(150);

static AUDIO_PEAK_BITS: AtomicU32 = AtomicU32::new(0);
static BEAT_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static WAKE_TX: OnceLock<Mutex<Option<Sender<Msg>>>> = OnceLock::new();

fn beat_clock_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn beat_active() -> bool {
    beat_clock_ms() < BEAT_UNTIL_MS.load(Ordering::Relaxed)
}

/// Extends Core Audio peak metering for 300 ms while the Comet seekbar is visible and playing.
/// Automatically goes idle (0 % CPU) as soon as callers stop renewing the lease.
pub fn keep_beat_alive() {
    let now = beat_clock_ms();
    let was_active = now < BEAT_UNTIL_MS.swap(now + 300, Ordering::Relaxed);
    if !was_active {
        if let Some(m) = WAKE_TX.get() {
            if let Ok(guard) = m.lock() {
                if let Some(tx) = guard.as_ref() {
                    let _ = tx.send(Msg::Wake);
                }
            }
        }
    }
}

/// Latest default render endpoint peak level (`0.0..=1.0`), or `0.0` while metering is idle.
pub fn audio_peak() -> f32 {
    if !beat_active() {
        return 0.0;
    }
    f32::from_bits(AUDIO_PEAK_BITS.load(Ordering::Relaxed))
}

fn endpoint() -> Option<IAudioEndpointVolume> {
    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia).ok()?;
        device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()
    }
}

pub fn set(v: f32) {
    unsafe {
        match endpoint() {
            Some(e) => {
                if let Err(err) = e.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), &OWN_CONTEXT) {
                    super::log::log(&format!("volume not set: {err}"));
                }
            }
            None => super::log::log("volume not set: no default audio output"),
        }
    }
}

pub fn set_mute(muted: bool) {
    unsafe {
        if let Some(e) = endpoint() {
            // Zero GUID so OnNotify fires and shows the Mute / Unmute indicator.
            let zero = GUID::zeroed();
            let _ = e.SetMute(muted, &zero);
        }
    }
}

enum Msg {
    Devices,
    Level { volume: f32, muted: bool },
    StepUp,
    StepDown,
    ToggleMute,
    Wake,
}

fn send_msg(m: Msg) {
    if let Some(lock) = WAKE_TX.get() {
        if let Ok(guard) = lock.try_lock() {
            if let Some(tx) = guard.as_ref() {
                let _ = tx.send(m);
            }
        }
    }
}

/// Steps the default speakers' volume up (unmuting first, matching Windows' volume keys).
/// Passes a zero context GUID so `OnNotify` fires and shows the island's own mini volume OSD.
pub fn step_up() {
    send_msg(Msg::StepUp);
}

/// Steps the default speakers' volume down (unmuting first, matching Windows' volume keys).
/// Passes a zero context GUID so `OnNotify` fires and shows the island's own mini volume OSD.
pub fn step_down() {
    send_msg(Msg::StepDown);
}

/// Toggles mute on the default speakers, firing the island's own mini volume OSD.
pub fn toggle_mute() {
    send_msg(Msg::ToggleMute);
}

#[implement(IMMNotificationClient)]
struct DeviceEvents {
    tx: Sender<Msg>,
}

impl IMMNotificationClient_Impl for DeviceEvents_Impl {
    fn OnDeviceStateChanged(&self, _id: &PCWSTR, _state: DEVICE_STATE) -> windows::core::Result<()> {
        let _ = self.tx.send(Msg::Devices);
        Ok(())
    }
    fn OnDeviceAdded(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        let _ = self.tx.send(Msg::Devices);
        Ok(())
    }
    fn OnDeviceRemoved(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        let _ = self.tx.send(Msg::Devices);
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _id: &PCWSTR) -> windows::core::Result<()> {
        if flow == eRender && role == eConsole {
            let _ = self.tx.send(Msg::Devices);
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _id: &PCWSTR, _key: &PROPERTYKEY) -> windows::core::Result<()> {
        Ok(())
    }
}

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeEvents {
    tx: Sender<Msg>,
}

impl IAudioEndpointVolumeCallback_Impl for VolumeEvents_Impl {
    fn OnNotify(&self, notify: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        if notify.is_null() {
            return Ok(());
        }
        let d = unsafe { &*notify };
        if d.guidEventContext != OWN_CONTEXT {
            let _ = self.tx.send(Msg::Level {
                volume: d.fMasterVolume.clamp(0.0, 1.0),
                muted: d.bMuted.as_bool(),
            });
        }
        Ok(())
    }
}

struct Attached {
    ep: IAudioEndpointVolume,
    meter: Option<IAudioMeterInformation>,
    cb: IAudioEndpointVolumeCallback,
}

impl Attached {
    fn open(en: &IMMDeviceEnumerator, tx: &Sender<Msg>) -> Option<Self> {
        unsafe {
            let device = en.GetDefaultAudioEndpoint(eRender, eMultimedia).ok()?;
            let ep = device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()?;
            let meter = device.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None).ok();
            let cb: IAudioEndpointVolumeCallback = VolumeEvents { tx: tx.clone() }.into();
            let _ = ep.RegisterControlChangeNotify(&cb);
            Some(Self { ep, meter, cb })
        }
    }

    fn level(&self) -> (f32, bool) {
        unsafe {
            let v = self.ep.GetMasterVolumeLevelScalar().unwrap_or(0.5).clamp(0.0, 1.0);
            let m = self.ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
            (v, m)
        }
    }

    fn peak(&self) -> f32 {
        self.meter
            .as_ref()
            .and_then(|m| unsafe { m.GetPeakValue().ok() })
            .unwrap_or(0.0)
            .clamp(0.0, 1.0)
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
        unsafe {
            let _ = self.ep.UnregisterControlChangeNotify(&self.cb);
        }
    }
}

pub fn spawn(tx: EventTx) {
    let _ = std::thread::Builder::new().name("ri-volume".into()).spawn(move || run(tx));
}

type EventTx = Tx;

fn run(out: EventTx) {
    super::init_com();
    let Ok(en) = (unsafe { CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) }) else {
        super::log::log("volume: no device enumerator, watcher off");
        return;
    };
    let (tx, rx): (Sender<Msg>, Receiver<Msg>) = mpsc::channel();
    *WAKE_TX
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(tx.clone());
    let events: IMMNotificationClient = DeviceEvents { tx: tx.clone() }.into();
    let _ = unsafe { en.RegisterEndpointNotificationCallback(&events) };

    let mut attached = Attached::open(&en, &tx);
    if attached.is_none() {
        super::log::log("volume: no default audio endpoint yet, retrying");
    }
    let mut last_level = attached.as_ref().map(|a| a.level());
    if let Some((level, muted)) = last_level {
        if !out.send(Event::Volume { level, muted, external: false }) {
            unsafe { let _ = en.UnregisterEndpointNotificationCallback(&events); }
            return;
        }
    }

    loop {
        // The audio service is not always up when the island starts at sign-in; an unattached
        // watcher would never see a volume change again, so keep retrying until it sticks.
        let msg = if let Some(a) = attached.as_ref() {
            if beat_active() {
                AUDIO_PEAK_BITS.store(a.peak().to_bits(), Ordering::Relaxed);
                match rx.recv_timeout(Duration::from_millis(16)) {
                    Ok(m) => m,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if !beat_active() {
                            AUDIO_PEAK_BITS.store(0, Ordering::Relaxed);
                        }
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            } else {
                AUDIO_PEAK_BITS.store(0, Ordering::Relaxed);
                match rx.recv() {
                    Ok(m) => m,
                    Err(_) => break,
                }
            }
        } else {
            AUDIO_PEAK_BITS.store(0, Ordering::Relaxed);
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(m) => m,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    attached = Attached::open(&en, &tx);
                    if let Some((level, muted)) = attached.as_ref().map(|a| a.level()) {
                        super::log::log("volume: endpoint attached");
                        last_level = Some((level, muted));
                        if !out.send(Event::Volume { level, muted, external: false }) {
                            break;
                        }
                    }
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        };
        match msg {
            Msg::Devices => {
                while rx.recv_timeout(BURST).is_ok() {}
                drop(attached.take());
                attached = Attached::open(&en, &tx);
                if let Some((level, muted)) = attached.as_ref().map(|a| a.level()) {
                    super::log::log("volume: endpoint re-attached");
                    last_level = Some((level, muted));
                    if !out.send(Event::Volume { level, muted, external: false }) {
                        break;
                    }
                }
            }
            Msg::Level { volume, muted } => {
                let changed = last_level.is_none_or(|(pv, pm)| (volume - pv).abs() > 0.002 || muted != pm);
                if changed {
                    last_level = Some((volume, muted));
                    super::osd::hide_now();
                    if !out.send(Event::Volume { level: volume, muted, external: true }) {
                        break;
                    }
                }
            }
            Msg::StepUp => {
                if let Some(a) = attached.as_ref() {
                    let zero = GUID::zeroed();
                    unsafe {
                        if a.ep.GetMute().is_ok_and(|b| b.as_bool()) {
                            let _ = a.ep.SetMute(false, &zero);
                        }
                        let _ = a.ep.VolumeStepUp(&zero);
                    }
                }
            }
            Msg::StepDown => {
                if let Some(a) = attached.as_ref() {
                    let zero = GUID::zeroed();
                    unsafe {
                        if a.ep.GetMute().is_ok_and(|b| b.as_bool()) {
                            let _ = a.ep.SetMute(false, &zero);
                        }
                        let _ = a.ep.VolumeStepDown(&zero);
                    }
                }
            }
            Msg::ToggleMute => {
                if let Some(a) = attached.as_ref() {
                    let zero = GUID::zeroed();
                    unsafe {
                        let muted = a.ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                        let _ = a.ep.SetMute(!muted, &zero);
                    }
                }
            }
            Msg::Wake => {}
        }
    }
    if let Some(m) = WAKE_TX.get() {
        *m.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    AUDIO_PEAK_BITS.store(0, Ordering::Relaxed);
    drop(attached.take());
    unsafe {
        let _ = en.UnregisterEndpointNotificationCallback(&events);
    }
}
