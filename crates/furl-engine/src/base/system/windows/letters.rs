//! Character sets, messages, and the time on the wall.
use core::ptr::null;

use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::Globalization::*;
use windows_sys::Win32::Storage::FileSystem::{FileTimeToLocalFileTime, LocalFileTimeToFileTime};
use windows_sys::Win32::System::Diagnostics::Debug::{
    FORMAT_MESSAGE_FROM_SYSTEM, FORMAT_MESSAGE_IGNORE_INSERTS, FormatMessageW,
};
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

/// What old programs on this PC write in: ANSI, and OEM as in the command line. Asked in the usual way, the system says UTF-8 when that
/// has been switched on for this program or for everything, but the files are still what they are.
pub fn old_code_pages() -> [u32; 2] {
    [(LOCALE_IDEFAULTANSICODEPAGE, CP_ACP), (LOCALE_IDEFAULTCODEPAGE, CP_OEMCP)].map(|(what, usual)| {
        let mut page = 0u32;
        let (what, to) = (what | LOCALE_RETURN_NUMBER, (&raw mut page).cast());
        let known = unsafe { GetLocaleInfoEx(LOCALE_NAME_SYSTEM_DEFAULT, what, to, 2) } != 0;
        // small numbers stand for "none"
        if known && page > 3 { page } else { usual }
    })
}
/// Bytes that are written in one of these.
pub fn decoded(s: &[u8], code_page: u32) -> Option<String> {
    let mut wide = vec![0; s.len()];
    let (n, room) = (s.len() as i32, wide.len() as i32);
    let n = unsafe { MultiByteToWideChar(code_page, 0, s.as_ptr(), n, wide.as_mut_ptr(), room) };
    (n > 0 || s.is_empty()).then(|| String::from_utf16_lossy(&wide[..n.max(0) as usize]))
}
/// The other way round. None if it does not have all of the letters.
pub fn encoded(s: &str, code_page: u32) -> Option<Vec<u8>> {
    let wide: Vec<u16> = s.encode_utf16().collect();
    let mut out = vec![0; wide.len() * 4];
    let (n, room, mut lossy) = (wide.len() as i32, out.len() as i32, 0);
    let (flags, to) = (WC_NO_BEST_FIT_CHARS, out.as_mut_ptr());
    let n = unsafe { WideCharToMultiByte(code_page, flags, wide.as_ptr(), n, to, room, null(), &mut lossy) };
    if n <= 0 || lossy != 0 {
        return None;
    }
    out.truncate(n as usize);
    Some(out)
}

/// What Windows says about an error code, empty if it says nothing.
pub fn message_of(code: u32) -> String {
    let mut text = [0u16; 512];
    let n = unsafe {
        FormatMessageW(
            FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
            null(),
            code,
            0,
            text.as_mut_ptr(),
            text.len() as u32,
            null(),
        )
    };
    String::from_utf16_lossy(&text[..n as usize]).trim_end().to_string()
}

fn converted(t: u64, convert: unsafe extern "system" fn(*const FILETIME, *mut FILETIME) -> i32) -> Option<u64> {
    let from = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
    let mut to = FILETIME::default();
    let good = unsafe { convert(&from, &mut to) } != 0;
    good.then(|| u64::from(to.dwHighDateTime) << 32 | u64::from(to.dwLowDateTime))
}
/// Year, month, day, hour and minute, by the clock on the wall and the rules of that day. `time`: FILETIME, UTC.
pub fn local_date(time: u64) -> Option<[u16; 5]> {
    let utc = FILETIME { dwLowDateTime: time as u32, dwHighDateTime: (time >> 32) as u32 };
    let (mut t, mut s) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    let known =
        unsafe { FileTimeToSystemTime(&utc, &mut t) != 0 && SystemTimeToTzSpecificLocalTime(null(), &t, &mut s) != 0 };
    known.then_some([s.wYear, s.wMonth, s.wDay, s.wHour, s.wMinute])
}
/// What a clock on the wall shows at this time (FILETIME, UTC), by the rules that are in force today ...
pub fn local_time(utc: u64) -> Option<u64> {
    converted(utc, FileTimeToLocalFileTime)
}
/// ... and back.
pub fn from_local_time(local: u64) -> Option<u64> {
    converted(local, LocalFileTimeToFileTime)
}
