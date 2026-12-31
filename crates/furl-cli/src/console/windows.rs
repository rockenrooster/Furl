//! The console of Windows.
use core::ptr::null;
use core::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::io::stdin;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{ERROR_OPERATION_ABORTED, FILETIME, GetLastError, SYSTEMTIME, SetLastError};
use windows_sys::Win32::System::Console::*;
use windows_sys::Win32::System::IO::CancelIoEx;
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
static PRESSED: AtomicBool = AtomicBool::new(false);
/// While somebody is asked something.
static ASKS: AtomicBool = AtomicBool::new(false);
/// Windows calls this in a thread of its own.
unsafe extern "system" fn on_ctrl_c(_: u32) -> i32 {
    PRESSED.store(true, SeqCst);
    if let Some(f) = WHEN_CANCELLED.get() {
        f();
    }
    // Ctrl+C only ends a reading that has begun. If it comes a moment before, that would wait for a line that nobody is going to type.
    let begin = Instant::now();
    while ASKS.load(SeqCst) && begin.elapsed() < Duration::from_secs(5) {
        unsafe { CancelIoEx(GetStdHandle(STD_INPUT_HANDLE), null()) };
        std::thread::sleep(Duration::from_millis(1));
    }
    1
}
/// Instead of ending the program, Ctrl+C calls f.
pub fn on_cancel(f: fn()) {
    _ = WHEN_CANCELLED.set(f);
    unsafe { SetConsoleCtrlHandler(Some(on_ctrl_c), 1) };
}

/// Asks something and reads a line. A `secret` one does not appear on the screen. None after Ctrl+C: the standard library would just go on
/// reading then.
pub fn answer(secret: bool, ask: impl FnOnce()) -> Option<String> {
    let mut line = String::new();
    unsafe {
        let (keyboard, mut mode) = (GetStdHandle(STD_INPUT_HANDLE), 0);
        if GetConsoleMode(keyboard, &mut mode) == 0 {
            // a file, or another program
            ask();
            _ = stdin().read_line(&mut line);
        } else {
            if secret {
                SetConsoleMode(keyboard, mode & !ENABLE_ECHO_INPUT);
            }
            ask();
            // Windows 10 takes no more letters for a line than there is room for here, and does not say so. Windows 11 gives the rest the next time.
            let (mut all, mut part) = (Vec::new(), [0u16; 8192]);
            ASKS.store(true, SeqCst);
            let good = loop {
                if PRESSED.load(SeqCst) {
                    break false;
                }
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
            ASKS.store(false, SeqCst);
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
