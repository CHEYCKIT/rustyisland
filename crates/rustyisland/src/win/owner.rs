//! Watching the program the island belongs to (rustyfiles): asked to "close with rustyfiles", the island leaves when it
//! does. Two ways to know whom to watch: a `--quit-with <pid>` argument (the launcher passes its own), or the settings'
//! switch, which follows every running process with the launcher's exe name.

use std::collections::HashMap;

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};

pub struct OwnerWatch {
    /// pid -> process handle (SYNCHRONIZE), opened once and kept until it exits.
    handles: HashMap<u32, HANDLE>,
    /// Follow every process whose exe file is this name instead of fixed pids.
    exe: Option<String>,
    /// A watched process was seen running; an empty `handles` after that means it left.
    seen: bool,
}

/// Every running process as (pid, exe file name).
fn processes() -> Vec<(u32, String)> {
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return Vec::new() };
        let mut out = Vec::new();
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
                out.push((e.th32ProcessID, String::from_utf16_lossy(&e.szExeFile[..len])));
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        out
    }
}

fn open(pid: u32) -> Option<HANDLE> {
    unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid).ok() }
}

impl OwnerWatch {
    /// Watch one process (the `--quit-with` argument).
    pub fn pid(pid: u32) -> Self {
        let mut w = OwnerWatch { handles: HashMap::new(), exe: None, seen: true };
        if let Some(h) = open(pid) {
            w.handles.insert(pid, h);
        }
        w
    }

    /// Watch every process running `exe` (e.g. "rustyfiles.exe"); ones that start later are picked up too.
    pub fn exe(exe: &str) -> Self {
        OwnerWatch { handles: HashMap::new(), exe: Some(exe.to_string()), seen: false }
    }

    /// Called now and then: true once a process that was watched has exited (or, for `pid`, was already gone).
    pub fn gone(&mut self) -> bool {
        self.handles.retain(|_, h| unsafe { WaitForSingleObject(*h, 0) == WAIT_TIMEOUT });
        if let Some(name) = &self.exe {
            for (pid, exe) in processes() {
                if exe.eq_ignore_ascii_case(name) && !self.handles.contains_key(&pid) {
                    if let Some(h) = open(pid) {
                        self.handles.insert(pid, h);
                    }
                }
            }
        }
        self.seen |= !self.handles.is_empty();
        self.seen && self.handles.is_empty()
    }
}

impl Drop for OwnerWatch {
    fn drop(&mut self) {
        for (_, h) in self.handles.drain() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}
