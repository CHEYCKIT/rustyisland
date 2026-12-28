//! System battery status, Windows locale 12h/24h time & date formatting, first day of week, and timer chime.

use std::time::{Duration, Instant};

use island_core::calendar::{CalDate, CalTime};
use island_core::clock::{self, ClockFormats, ClockTime, LocaleNames};
use windows::Win32::Globalization::{
    GetLocaleInfoEx, GetUserDefaultUILanguage, LOCALE_IFIRSTDAYOFWEEK, LOCALE_S1159, LOCALE_S2359,
    LOCALE_SABBREVDAYNAME1, LOCALE_SABBREVMONTHNAME1, LOCALE_SMONTHNAME1, LOCALE_SSHORTDATE,
    LOCALE_SSHORTTIME,
};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::WindowsAndMessaging::MB_ICONASTERISK;
use windows::core::PCWSTR;

use super::{Event, Tx};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BatteryInfo {
    pub present: bool,
    pub percent: Option<u8>,
    pub charging: bool,
    pub on_ac: bool,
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
        }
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
    build(&formats, &names, first_dow)
}

fn build(formats: &ClockFormats, names: &LocaleNames, first_dow: u8) -> SysInfo {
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
            loop {
                if last_locale_read.elapsed() >= Duration::from_secs(60) {
                    (formats, names, first_dow) = read_locale();
                    last_locale_read = Instant::now();
                }
                let info = build(&formats, &names, first_dow);
                if last.as_ref() != Some(&info) {
                    last = Some(info.clone());
                    if !tx.send(Event::SysInfo(info)) {
                        return;
                    }
                }
                std::thread::sleep(Duration::from_secs(3));
            }
        });
}
