//! Looks a notification up in Windows' own notification database, for what the listener leaves out of a website's
//! notification: its address and the icon the browser saved. Read-only, through the SQLite that ships with Windows.
//! The database is not a documented interface, so every failure here only means "no more than the listener said".

use std::ffi::{CString, c_char, c_void};

use island_core::toastxml::{self, ToastXml};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::core::{s, w};

const READONLY: i32 = 1;
const ROW: i32 = 100;

type Open = unsafe extern "system" fn(*const c_char, *mut *mut c_void, i32, *const c_char) -> i32;
type BusyTimeout = unsafe extern "system" fn(*mut c_void, i32) -> i32;
type Prepare = unsafe extern "system" fn(*mut c_void, *const c_char, i32, *mut *mut c_void, *mut *const c_char) -> i32;
type Step = unsafe extern "system" fn(*mut c_void) -> i32;
type ColumnInt = unsafe extern "system" fn(*mut c_void, i32) -> i64;
type ColumnBlob = unsafe extern "system" fn(*mut c_void, i32) -> *const u8;
type ColumnBytes = unsafe extern "system" fn(*mut c_void, i32) -> i32;
type Close = unsafe extern "system" fn(*mut c_void) -> i32;

struct Sqlite {
    open: Open,
    busy_timeout: BusyTimeout,
    prepare: Prepare,
    step: Step,
    int: ColumnInt,
    blob: ColumnBlob,
    bytes: ColumnBytes,
    finalize: Close,
    close: Close,
}

fn load() -> Option<Sqlite> {
    unsafe {
        let dll = LoadLibraryExW(w!("winsqlite3.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        macro_rules! get {
            ($name:literal, $type:ty) => {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, $type>(GetProcAddress(dll, s!($name))?)
            };
        }
        Some(Sqlite {
            open: get!("sqlite3_open_v2", Open),
            busy_timeout: get!("sqlite3_busy_timeout", BusyTimeout),
            prepare: get!("sqlite3_prepare_v2", Prepare),
            step: get!("sqlite3_step", Step),
            int: get!("sqlite3_column_int64", ColumnInt),
            blob: get!("sqlite3_column_blob", ColumnBlob),
            bytes: get!("sqlite3_column_bytes", ColumnBytes),
            finalize: get!("sqlite3_finalize", Close),
            close: get!("sqlite3_close", Close),
        })
    }
}

static SQLITE: std::sync::OnceLock<Option<Sqlite>> = std::sync::OnceLock::new();

fn database_path() -> Option<CString> {
    let path = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Microsoft\Windows\Notifications\wpndatabase.db");
    CString::new(path.to_str()?).ok()
}

/// A change hint for unpackaged installations where NotificationChanged fails.
/// Never inspect payloads here or mistake a busy/partial query for an empty list.
pub fn toast_ids() -> Option<Vec<i64>> {
    let sql = SQLITE.get_or_init(load).as_ref()?;
    let path = database_path()?;
    unsafe {
        let mut db = std::ptr::null_mut();
        let mut row = std::ptr::null_mut();
        let mut result = None;
        let query = c"SELECT Id FROM Notification WHERE Type = 'toast' ORDER BY Id";
        if (sql.open)(path.as_ptr(), &mut db, READONLY, std::ptr::null()) == 0
            && (sql.prepare)(db, query.as_ptr(), -1, &mut row, std::ptr::null_mut()) == 0
        {
            let mut ids = Vec::new();
            loop {
                match (sql.step)(row) {
                    ROW => ids.push((sql.int)(row, 0)),
                    101 => { // SQLITE_DONE
                        result = Some(ids);
                        break;
                    }
                    _ => break,
                }
            }
            (sql.finalize)(row);
        }
        (sql.close)(db);
        result
    }
}

/// The stored XML of the notification with this title and text, preferring the one with the listener's id.
pub fn find(id: u32, title: &str, body: &str) -> Option<ToastXml> {
    look(id, title, body).or_else(|| {
        // Windows may save it a moment after announcing it
        std::thread::sleep(std::time::Duration::from_millis(300));
        look(id, title, body)
    })
}

/// One read of the database. A miss is logged with the step it stopped at, never with any text.
fn look(id: u32, title: &str, body: &str) -> Option<ToastXml> {
    let miss = |why: String| super::log::log(&format!("notification database: {why}"));
    let Some(sql) = SQLITE.get_or_init(load).as_ref() else {
        miss("winsqlite3.dll could not be loaded".into());
        return None;
    };
    let path = database_path()?;
    let mut found = None;
    unsafe {
        let mut db = std::ptr::null_mut();
        let opened = (sql.open)(path.as_ptr(), &mut db, READONLY, std::ptr::null());
        if opened == 0 {
            (sql.busy_timeout)(db, 200);
            let mut row = std::ptr::null_mut();
            let query = c"SELECT Id, Payload FROM Notification WHERE Type = 'toast' ORDER BY Id DESC LIMIT 60";
            let prepared = (sql.prepare)(db, query.as_ptr(), -1, &mut row, std::ptr::null_mut());
            if prepared == 0 {
                let (mut rows, mut titles, mut ids) = (0, 0, 0);
                let end = loop {
                    let step = (sql.step)(row);
                    if step != ROW {
                        break step;
                    }
                    rows += 1;
                    let same_id = (sql.int)(row, 0) == i64::from(id);
                    ids += i32::from(same_id);
                    let data = (sql.blob)(row, 1);
                    let len = (sql.bytes)(row, 1);
                    if data.is_null() || len <= 0 {
                        continue;
                    }
                    let xml = toastxml::parse(&String::from_utf8_lossy(std::slice::from_raw_parts(data, len as usize)));
                    titles += i32::from(xml.has_title(title));
                    if xml.is(title, body) {
                        found = Some(xml);
                        if same_id {
                            break ROW;
                        }
                    }
                };
                (sql.finalize)(row);
                if found.is_none() {
                    miss(format!("no match in {rows} rows (end {end}, same id {ids}, same title {titles})"));
                }
            } else {
                miss(format!("query failed ({prepared})"));
            }
        } else {
            miss(format!("open failed ({opened})"));
        }
        // a handle is returned even when opening fails
        (sql.close)(db);
    }
    found
}
