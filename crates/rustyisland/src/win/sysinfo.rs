//! System battery status, Windows locale 12h/24h time & date formatting, first day of week, timer chime,
//! and on-demand CPU / GPU / Network telemetry for the standalone `Info` idle widget.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use island_core::calendar::{CalDate, CalTime};
use island_core::clock::{self, ClockFormats, ClockTime, LocaleNames};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Globalization::{
    GetLocaleInfoEx, GetUserDefaultUILanguage, LOCALE_IFIRSTDAYOFWEEK, LOCALE_S1159, LOCALE_S2359,
    LOCALE_SABBREVDAYNAME1, LOCALE_SABBREVMONTHNAME1, LOCALE_SMONTHNAME1, LOCALE_SSHORTDATE,
    LOCALE_SSHORTTIME,
};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::GetSystemTimes;
use windows::Win32::UI::WindowsAndMessaging::MB_ICONASTERISK;
use windows::core::{PCWSTR, s, w};

use super::{Event, Tx};

static METRICS_ENABLED: AtomicBool = AtomicBool::new(false);

/// Enables or disables 1 Hz CPU / GPU / Network sampling (only active when the `Info` idle widget is selected).
pub fn set_metrics_enabled(on: bool) {
    METRICS_ENABLED.store(on, Ordering::Relaxed);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BatteryInfo {
    pub present: bool,
    pub percent: Option<u8>,
    pub charging: bool,
    pub on_ac: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystemMetrics {
    pub cpu_pct: u8,
    pub gpu_pct: Option<u8>,
    pub net_down_bps: u64,
    pub net_up_bps: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SysInfo {
    pub time_str: String,
    pub date_str: String,
    pub cal_date: CalDate,
    pub cal_time: CalTime,
    pub formats: ClockFormats,
    pub names: LocaleNames,
    /// `0 = Monday .. 6 = Sunday`.
    pub first_dow: u8,
    pub battery: BatteryInfo,
    pub metrics: SystemMetrics,
}

impl Default for SysInfo {
    fn default() -> Self {
        Self {
            time_str: String::new(),
            date_str: String::new(),
            cal_date: CalDate {
                year: 2026,
                month: 1,
                day: 1,
            },
            cal_time: CalTime::new(0, 0),
            formats: ClockFormats::default(),
            names: LocaleNames::default(),
            first_dow: 0,
            battery: BatteryInfo::default(),
            metrics: SystemMetrics::default(),
        }
    }
}

/// Compact network throughput string (max ~4 chars: `0K`, `840K`, `1.4M`, `125M`, `1.2G`).
pub fn format_rate(bps: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bps as f64;
    if b < 512.0 {
        "0K".to_string()
    } else if b < 999.5 * KB {
        format!("{}K", (b / KB).round().max(1.0) as u64)
    } else if b < 9.95 * MB {
        format!("{:.1}M", b / MB)
    } else if b < 999.5 * MB {
        format!("{}M", (b / MB).round() as u64)
    } else {
        format!("{:.1}G", b / GB)
    }
}

#[derive(Default)]
struct CpuSampler {
    prev: Option<(u64, u64, u64)>,
    last_pct: u8,
}

impl CpuSampler {
    fn filetime_u64(ft: FILETIME) -> u64 {
        ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
    }

    fn sample(&mut self) -> u8 {
        let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.is_err() {
            return self.last_pct;
        }
        let cur = (Self::filetime_u64(idle), Self::filetime_u64(kernel), Self::filetime_u64(user));
        if let Some(prev) = self.prev {
            let d_idle = cur.0.saturating_sub(prev.0);
            let d_kernel = cur.1.saturating_sub(prev.1);
            let d_user = cur.2.saturating_sub(prev.2);
            // Windows kernel time includes idle time.
            let total = d_kernel.saturating_add(d_user);
            if total > 0 {
                let busy = total.saturating_sub(d_idle);
                self.last_pct = ((busy as f64 / total as f64) * 100.0).round().clamp(0.0, 100.0) as u8;
            }
        }
        self.prev = Some(cur);
        self.last_pct
    }
}

const PDH_FMT_DOUBLE: u32 = 0x0000_0200;
const PDH_MORE_DATA: u32 = 0x8000_07D2;
const PDH_CSTATUS_VALID_DATA: u32 = 0x0000_0000;
const PDH_CSTATUS_NEW_DATA: u32 = 0x0000_0001;

#[repr(C)]
struct PdhFmtCounterValueItemW {
    sz_name: *const u16,
    c_status: u32,
    _pad: u32,
    double_value: f64,
}

type PdhOpenQueryWFn = unsafe extern "system" fn(*const u16, usize, *mut *mut c_void) -> u32;
type PdhAddEnglishCounterWFn = unsafe extern "system" fn(*mut c_void, *const u16, usize, *mut *mut c_void) -> u32;
type PdhCollectQueryDataFn = unsafe extern "system" fn(*mut c_void) -> u32;
type PdhGetFormattedCounterArrayWFn =
    unsafe extern "system" fn(*mut c_void, u32, *mut u32, *mut u32, *mut PdhFmtCounterValueItemW) -> u32;
type PdhCloseQueryFn = unsafe extern "system" fn(*mut c_void) -> u32;

struct PdhSampler {
    query: *mut c_void,
    gpu: Option<*mut c_void>,
    net_down: Option<*mut c_void>,
    net_up: Option<*mut c_void>,
    collect: PdhCollectQueryDataFn,
    get_array: PdhGetFormattedCounterArrayWFn,
    close: PdhCloseQueryFn,
    primed: bool,
}

impl Drop for PdhSampler {
    fn drop(&mut self) {
        if !self.query.is_null() {
            unsafe {
                let _ = (self.close)(self.query);
            }
            self.query = std::ptr::null_mut();
        }
    }
}

fn wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn utf16_ptr_to_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while len < 512 && unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(ptr, len) })
}

impl PdhSampler {
    fn open() -> Option<Self> {
        unsafe {
            let pdh = LoadLibraryW(w!("pdh.dll")).ok()?;
            let open: PdhOpenQueryWFn = std::mem::transmute(GetProcAddress(pdh, s!("PdhOpenQueryW"))?);
            let add: PdhAddEnglishCounterWFn = std::mem::transmute(GetProcAddress(pdh, s!("PdhAddEnglishCounterW"))?);
            let collect: PdhCollectQueryDataFn = std::mem::transmute(GetProcAddress(pdh, s!("PdhCollectQueryData"))?);
            let get_array: PdhGetFormattedCounterArrayWFn =
                std::mem::transmute(GetProcAddress(pdh, s!("PdhGetFormattedCounterArrayW"))?);
            let close: PdhCloseQueryFn = std::mem::transmute(GetProcAddress(pdh, s!("PdhCloseQuery"))?);

            let mut query: *mut c_void = std::ptr::null_mut();
            if open(std::ptr::null(), 0, &mut query) != 0 || query.is_null() {
                return None;
            }
            let add_one = |path: &str| -> Option<*mut c_void> {
                let wpath = wide_nul(path);
                let mut h: *mut c_void = std::ptr::null_mut();
                if add(query, wpath.as_ptr(), 0, &mut h) == 0 && !h.is_null() {
                    Some(h)
                } else {
                    None
                }
            };
            let gpu = add_one(r"\GPU Engine(*)\Utilization Percentage");
            let net_down = add_one(r"\Network Interface(*)\Bytes Received/sec");
            let net_up = add_one(r"\Network Interface(*)\Bytes Sent/sec");
            if gpu.is_none() && net_down.is_none() && net_up.is_none() {
                let _ = close(query);
                return None;
            }
            // Establish baseline sample immediately.
            let _ = collect(query);
            Some(Self {
                query,
                gpu,
                net_down,
                net_up,
                collect,
                get_array,
                close,
                primed: true,
            })
        }
    }

    fn read_array(&self, counter: *mut c_void) -> Vec<(String, f64)> {
        unsafe {
            let mut buf_size: u32 = 0;
            let mut count: u32 = 0;
            let st = (self.get_array)(counter, PDH_FMT_DOUBLE, &mut buf_size, &mut count, std::ptr::null_mut());
            if st != PDH_MORE_DATA || buf_size == 0 {
                return Vec::new();
            }
            // 8-byte aligned backing storage for PdhFmtCounterValueItemW.
            let mut storage = vec![0u64; (buf_size as usize).div_ceil(8)];
            let st = (self.get_array)(
                counter,
                PDH_FMT_DOUBLE,
                &mut buf_size,
                &mut count,
                storage.as_mut_ptr().cast::<PdhFmtCounterValueItemW>(),
            );
            if st != 0 || count == 0 {
                return Vec::new();
            }
            let items = std::slice::from_raw_parts(storage.as_ptr().cast::<PdhFmtCounterValueItemW>(), count as usize);
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                if (it.c_status == PDH_CSTATUS_VALID_DATA || it.c_status == PDH_CSTATUS_NEW_DATA)
                    && it.double_value.is_finite()
                    && it.double_value >= 0.0
                {
                    out.push((utf16_ptr_to_string(it.sz_name), it.double_value));
                }
            }
            out
        }
    }

    fn sample(&mut self) -> (Option<u8>, u64, u64) {
        if unsafe { (self.collect)(self.query) } != 0 {
            return (None, 0, 0);
        }
        if !self.primed {
            self.primed = true;
            return (None, 0, 0);
        }
        let gpu_pct = self.gpu.map(|c| {
            // Match Windows Task Manager: sum processes per unique hardware GPU engine, then take the busiest engine.
            let mut by_engine: HashMap<String, f64> = HashMap::new();
            for (name, val) in self.read_array(c) {
                let key = name
                    .find("luid_")
                    .map(|i| name[i..].to_string())
                    .unwrap_or(name);
                *by_engine.entry(key).or_insert(0.0) += val;
            }
            let peak = by_engine.values().copied().fold(0.0_f64, f64::max);
            peak.round().clamp(0.0, 100.0) as u8
        });
        let sum_net = |counter: Option<*mut c_void>| -> u64 {
            let Some(c) = counter else { return 0 };
            let total: f64 = self
                .read_array(c)
                .into_iter()
                .filter(|(name, _)| {
                    let lower = name.to_ascii_lowercase();
                    !lower.contains("loopback")
                        && !lower.contains("isatap")
                        && !lower.contains("teredo")
                        && !lower.contains("_total")
                })
                .map(|(_, v)| v)
                .sum();
            total.round().max(0.0) as u64
        };
        (gpu_pct, sum_net(self.net_down), sum_net(self.net_up))
    }
}

fn locale_string(kind: u32) -> Option<String> {
    let mut buf = [0u16; 80];
    let n = unsafe { GetLocaleInfoEx(PCWSTR::null(), kind, Some(&mut buf)) };
    if n <= 1 {
        return None;
    }
    let slice = &buf[..((n as usize).saturating_sub(1)).min(buf.len())];
    let end = slice.iter().position(|c| *c == 0).unwrap_or(slice.len());
    let s = String::from_utf16_lossy(&slice[..end]);
    (!s.is_empty()).then_some(s)
}

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|f| f.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The locale code of the Windows UI language ("fr", "zh-CN", ...; "en" when there is no translation for it).
pub fn system_locale_code() -> &'static str {
    // SAFETY: GetUserDefaultUILanguage has no parameters and cannot fail or invalidate memory.
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    island_core::i18n::code_for_langid(lang_id)
}

fn read_locale() -> (ClockFormats, LocaleNames, u8) {
    let df = ClockFormats::default();
    let formats = ClockFormats {
        time: locale_string(LOCALE_SSHORTTIME).unwrap_or(df.time),
        date: locale_string(LOCALE_SSHORTDATE).unwrap_or(df.date),
        am: locale_string(LOCALE_S1159).unwrap_or(df.am),
        pm: locale_string(LOCALE_S2359).unwrap_or(df.pm),
    };
    let dn = LocaleNames::default();
    let names = LocaleNames {
        days_short: std::array::from_fn(|i| {
            locale_string(LOCALE_SABBREVDAYNAME1 + i as u32)
                .map(|s| capital(&s))
                .unwrap_or_else(|| dn.days_short[i].clone())
        }),
        months_short: std::array::from_fn(|i| {
            locale_string(LOCALE_SABBREVMONTHNAME1 + i as u32)
                .map(|s| capital(&s))
                .unwrap_or_else(|| dn.months_short[i].clone())
        }),
        months_full: std::array::from_fn(|i| {
            locale_string(LOCALE_SMONTHNAME1 + i as u32)
                .map(|s| capital(&s))
                .unwrap_or_else(|| dn.months_full[i].clone())
        }),
    };
    // Windows LOCALE_IFIRSTDAYOFWEEK: 0 = Monday .. 6 = Sunday.
    let first_dow = locale_string(LOCALE_IFIRSTDAYOFWEEK)
        .and_then(|s| s.trim().parse::<u8>().ok())
        .map(|d| d % 7)
        .unwrap_or(0);
    (formats, names, first_dow)
}

fn read_battery() -> BatteryInfo {
    let mut s = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut s) }.is_err() {
        return BatteryInfo::default();
    }
    let present =
        (s.BatteryFlag & 128) == 0 && !(s.BatteryFlag == 255 && s.BatteryLifePercent == 255);
    BatteryInfo {
        present,
        percent: if present && s.BatteryLifePercent <= 100 {
            Some(s.BatteryLifePercent)
        } else {
            None
        },
        charging: present && (s.BatteryFlag & 8) != 0,
        on_ac: s.ACLineStatus == 1,
    }
}

pub fn read_now() -> SysInfo {
    let (formats, names, first_dow) = read_locale();
    build(&formats, &names, first_dow, SystemMetrics::default())
}

fn build(formats: &ClockFormats, names: &LocaleNames, first_dow: u8, metrics: SystemMetrics) -> SysInfo {
    let st = unsafe { GetLocalTime() };
    let t = ClockTime {
        year: st.wYear,
        month: st.wMonth as u8,
        day: st.wDay as u8,
        hour: st.wHour as u8,
        minute: st.wMinute as u8,
        second: st.wSecond as u8,
    };
    let time_str = clock::format_pattern(&formats.time, &t, &formats.am, &formats.pm, Some(names));
    let date_str = clock::format_short_date(&t, names);
    let cal_date = CalDate::from_ymd(i32::from(t.year), t.month, t.day).unwrap_or(CalDate {
        year: 2026,
        month: 1,
        day: 1,
    });
    let cal_time = CalTime::new(t.hour, t.minute);
    SysInfo {
        time_str,
        date_str,
        cal_date,
        cal_time,
        formats: formats.clone(),
        names: names.clone(),
        first_dow,
        battery: read_battery(),
        metrics,
    }
}

/// Plays the system notification chime when a countdown timer completes.
pub fn chime() {
    unsafe {
        let _ = MessageBeep(MB_ICONASTERISK);
    }
}

pub fn spawn(tx: Tx) {
    let _ = std::thread::Builder::new()
        .name("ri-sysinfo".into())
        .spawn(move || {
            let (mut formats, mut names, mut first_dow) = read_locale();
            let mut last_locale_read = Instant::now();
            let mut last: Option<SysInfo> = None;
            let mut cpu = CpuSampler::default();
            let mut pdh: Option<PdhSampler> = None;
            let mut last_metrics = SystemMetrics::default();
            let mut last_poll = Instant::now() - Duration::from_secs(10);

            loop {
                let want_metrics = METRICS_ENABLED.load(Ordering::Relaxed);
                let interval = if want_metrics {
                    Duration::from_secs(1)
                } else {
                    Duration::from_secs(3)
                };

                if want_metrics && pdh.is_none() {
                    cpu = CpuSampler::default();
                    let _ = cpu.sample();
                    pdh = PdhSampler::open();
                    std::thread::sleep(Duration::from_millis(250));
                    last_poll = Instant::now() - interval;
                } else if !want_metrics && pdh.is_some() {
                    pdh = None;
                    cpu = CpuSampler::default();
                    last_metrics = SystemMetrics::default();
                }

                if last_poll.elapsed() >= interval {
                    last_poll = Instant::now();
                    if last_locale_read.elapsed() >= Duration::from_secs(60) {
                        (formats, names, first_dow) = read_locale();
                        last_locale_read = Instant::now();
                    }
                    if want_metrics {
                        let cpu_pct = cpu.sample();
                        let (gpu_pct, net_down_bps, net_up_bps) = pdh
                            .as_mut()
                            .map(|p| p.sample())
                            .unwrap_or((None, 0, 0));
                        last_metrics = SystemMetrics {
                            cpu_pct,
                            gpu_pct,
                            net_down_bps,
                            net_up_bps,
                        };
                    }
                    let info = build(&formats, &names, first_dow, last_metrics);
                    if last.as_ref() != Some(&info) {
                        last = Some(info.clone());
                        if !tx.send(Event::SysInfo(info)) {
                            return;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_rate_stays_compact_across_units() {
        assert_eq!(format_rate(0), "0K");
        assert_eq!(format_rate(400), "0K");
        assert_eq!(format_rate(1024), "1K");
        assert_eq!(format_rate(840 * 1024), "840K");
        assert_eq!(format_rate(1_500_000), "1.4M");
        assert_eq!(format_rate(125 * 1024 * 1024), "125M");
        assert_eq!(format_rate(1_500_000_000), "1.4G");
    }
}
