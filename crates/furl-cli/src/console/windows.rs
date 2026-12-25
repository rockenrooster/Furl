//! The console of Windows.
use core::ptr::null;
use std::io::stdin;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{ERROR_OPERATION_ABORTED, FILETIME, GetLastError, SYSTEMTIME, SetLastError};
use windows_sys::Win32::System::Console::*;
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

/// Other tools of Windows look for lines that end like this.
pub const LINE_END: &str = "\r\n";
/// What of the help is only for another system.
pub const IN_HELP: [(&str, &str); 0] = [];

/// Whether somebody sees what is written.
pub fn is_terminal() -> bool {
    let mut mode = 0;
    unsafe { GetConsoleMode(GetStdHandle(STD_OUTPUT_HANDLE), &mut mode) != 0 }
}

static WHEN_CANCELLED: OnceLock<fn()> = OnceLock::new();
unsafe extern "system" fn on_ctrl_c(_: u32) -> i32 {
    if let Some(f) = WHEN_CANCELLED.get() {
        f();
    }
    1
}
/// Instead of ending the program, Ctrl+C calls f.
pub fn on_cancel(f: fn()) {
    _ = WHEN_CANCELLED.set(f);
    unsafe { SetConsoleCtrlHandler(Some(on_ctrl_c), 1) };
}

/// Reads a line. A `secret` one does not appear on the screen. None after Ctrl+C: the standard library would just go on
/// reading then.
pub fn answer(secret: bool) -> Option<String> {
    let mut line = String::new();
    unsafe {
        let (keyboard, mut mode) = (GetStdHandle(STD_INPUT_HANDLE), 0);
        if GetConsoleMode(keyboard, &mut mode) == 0 {
            // a file, or another program
            _ = stdin().read_line(&mut line);
        } else {
            if secret {
                SetConsoleMode(keyboard, mode & !ENABLE_ECHO_INPUT);
            }
            let (mut all, mut part) = (Vec::new(), [0u16; 256]);
            let good = loop {
                let mut n = 0;
                SetLastError(0);
                let read = ReadConsoleW(keyboard, part.as_mut_ptr().cast(), part.len() as u32, &mut n, null());
                if read == 0 || GetLastError() == ERROR_OPERATION_ABORTED {
                    break false;
                }
                all.extend_from_slice(&part[..n as usize]);
                if n == 0 || all.ends_with(&[u16::from(b'\n')]) {
                    break true;
                }
            };
            SetConsoleMode(keyboard, mode);
            if !good {
                return None;
            }
            line = String::from_utf16_lossy(&all);
        }
    }
    Some(line.trim_end_matches(['\r', '\n']).into())
}

/// Year, month, day, hour and minute, by the clock on the wall. `time`: FILETIME.
pub fn local_date(time: u64) -> Option<[u16; 5]> {
    let utc = FILETIME { dwLowDateTime: time as u32, dwHighDateTime: (time >> 32) as u32 };
    let (mut t, mut s) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    let known =
        unsafe { FileTimeToSystemTime(&utc, &mut t) != 0 && SystemTimeToTzSpecificLocalTime(null(), &t, &mut s) != 0 };
    known.then_some([s.wYear, s.wMonth, s.wDay, s.wHour, s.wMinute])
}
