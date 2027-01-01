//! Numbers, sizes, times and dates the way the app shows them. Separators follow the user's locale.
use super::words;
use std::sync::OnceLock;

use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::Globalization::*;
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTimeEx};
use windows::core::{HSTRING, PCWSTR, w};

/// The locale of the user.
const USER: PCWSTR = PCWSTR::null();

struct Separators {
    thousand: String,
    decimal: String,
}
fn separators() -> &'static Separators {
    static SEPARATORS: OnceLock<Separators> = OnceLock::new();
    SEPARATORS
        .get_or_init(|| Separators { thousand: locale(LOCALE_STHOUSAND, ","), decimal: locale(LOCALE_SDECIMAL, ".") })
}
fn locale(what: u32, otherwise: &str) -> String {
    let mut buffer = [0; 80];
    let n = unsafe { GetLocaleInfoEx(USER, what, Some(&mut buffer)) };
    if n > 0 { until_zero(&buffer) } else { otherwise.into() }
}
fn until_zero(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())])
}

fn fixed(value: f64, decimals: usize) -> String {
    format!("{value:.decimals$}").replacen('.', &separators().decimal, 1)
}

fn scale_bytes(mut bytes: f64) -> (f64, &'static str) {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut i = 0;
    // 999.95 rounds up to 1000.0, which would read as four digits; move on to the next unit first.
    while bytes >= 999.95 && i + 1 < UNITS.len() {
        bytes /= 1024.0;
        i += 1;
    }
    (bytes, UNITS[i])
}

pub fn from_filetime(t: u64) -> FILETIME {
    FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 }
}
pub fn to_filetime(t: &FILETIME) -> u64 {
    u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)
}
fn local_time(filetime: u64) -> SYSTEMTIME {
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        _ = FileTimeToSystemTime(&from_filetime(filetime), &mut utc);
        _ = SystemTimeToTzSpecificLocalTimeEx(None, &utc, &mut local);
    }
    local
}
fn date_text(time: &SYSTEMTIME, flags: ENUM_DATE_FORMATS_FLAGS, pattern: PCWSTR) -> String {
    let mut buffer = [0; 80];
    unsafe { GetDateFormatEx(USER, flags, Some(time), pattern, Some(&mut buffer), PCWSTR::null()) };
    until_zero(&buffer)
}
fn day_number(time: &SYSTEMTIME) -> i64 {
    let midnight = SYSTEMTIME { wHour: 0, wMinute: 0, wSecond: 0, wMilliseconds: 0, ..*time };
    let mut t = FILETIME::default();
    _ = unsafe { SystemTimeToFileTime(&midnight, &mut t) };
    (to_filetime(&t) / 864_000_000_000) as i64
}

/// 4,498
pub fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut text = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i != 0 && (digits.len() - i) % 3 == 0 {
            text += &separators().thousand;
        }
        text.push(c);
    }
    text
}
/// 105.6 MB
pub fn size(bytes: u64) -> String {
    let (value, unit) = scale_bytes(bytes as f64);
    if bytes < 1000 { format!("{bytes} {unit}") } else { format!("{} {unit}", fixed(value, 1)) }
}
/// 106 MB, but 4.2 MB
pub fn size_round(bytes: u64) -> String {
    let (value, unit) = scale_bytes(bytes as f64);
    let digits = usize::from(value < 9.95);
    if bytes < 1000 { format!("{bytes} {unit}") } else { format!("{} {unit}", fixed(value, digits)) }
}
/// 412 MB/s
pub fn speed(bytes_per_second: f64) -> String {
    size_round(bytes_per_second.max(0.0) as u64) + "/s"
}
/// 0.31 s, 12 s, 1 min 5 s
pub fn seconds(seconds: f64) -> String {
    let seconds = seconds.max(0.0);
    if seconds < 0.995 {
        return fixed(seconds.max(0.01), 2) + " s";
    }
    if seconds < 9.95 {
        return fixed(seconds, 1) + " s";
    }
    let whole = seconds.round() as u64;
    match (whole / 60, whole % 60) {
        (0, s) => format!("{s} s"),
        (m, 0) if m < 60 => format!("{m} min"),
        (m, s) if m < 60 => t!("{} min {} s", m, s),
        (m, _) => t!("{} h {} min", m / 60, m % 60),
    }
}
/// 0:12, 1:02:33
pub fn clock(seconds: f64) -> String {
    let whole = seconds.max(0.0) as u64;
    if whole < 3600 {
        return format!("{}:{:02}", whole / 60, whole % 60);
    }
    format!("{}:{:02}:{:02}", whole / 3600, whole / 60 % 60, whole % 60)
}
fn time_text(t: &SYSTEMTIME) -> String {
    let mut time = [0; 80];
    unsafe { GetTimeFormatEx(USER, TIME_NOSECONDS, Some(t), PCWSTR::null(), Some(&mut time)) };
    until_zero(&time)
}
/// Short date and time, local time.
pub fn date(filetime: u64) -> String {
    if filetime == 0 {
        return String::new();
    }
    let t = local_time(filetime);
    format!("{} {}", date_text(&t, DATE_SHORTDATE, PCWSTR::null()), time_text(&t))
}
/// 9:04 PM
pub fn time(filetime: u64) -> String {
    time_text(&local_time(filetime))
}
pub fn time_of(hour: u16, minute: u16) -> String {
    time_text(&SYSTEMTIME { wHour: hour, wMinute: minute, ..local_time(now()) })
}
/// What somebody has typed: "9:04 PM", "21.04", "9p" or just "21".
pub fn parse_time(text: &str) -> Option<(u16, u16)> {
    let text = text.trim().to_lowercase();
    let half = |what, otherwise: &str| {
        let own = locale(what, "").to_lowercase();
        (!own.is_empty() && text.contains(&own)) || text.contains(otherwise)
    };
    let (is_am, is_pm) = (half(LOCALE_S1159, "a"), half(LOCALE_S2359, "p"));
    let mut numbers = text.split(|c: char| !c.is_ascii_digit()).filter(|x| !x.is_empty());
    let hour: u16 = numbers.next()?.parse().ok()?;
    let minute: u16 = numbers.next().map_or(Some(0), |x| x.parse().ok())?;
    let hour = match hour {
        1..=12 if is_am || is_pm => hour % 12 + if is_pm { 12 } else { 0 },
        0..=23 => hour,
        _ => return None,
    };
    (minute < 60 && numbers.next().is_none()).then_some((hour, minute))
}
/// December 20, and with the year if it is so long ago, or so far away, that somebody could mean another one.
pub fn month_and_day(filetime: u64) -> String {
    let t = local_time(filetime);
    if days_until(filetime).abs() > 300 {
        return date_text(&t, DATE_SHORTDATE, PCWSTR::null());
    }
    let pattern = HSTRING::from(locale(LOCALE_SMONTHDAY, "MMMM d"));
    date_text(&t, ENUM_DATE_FORMATS_FLAGS(0), PCWSTR(pattern.as_ptr()))
}
/// 0 for today, 1 for tomorrow, -1 for yesterday.
pub fn days_until(filetime: u64) -> i64 {
    day_number(&local_time(filetime)) - day_number(&local_time(now()))
}
/// From Monday on: "Mon", or all of it.
pub fn weekday(number: usize, whole: bool) -> String {
    const NAMES: [(u32, u32); 7] = [
        (LOCALE_SABBREVDAYNAME1, LOCALE_SDAYNAME1),
        (LOCALE_SABBREVDAYNAME2, LOCALE_SDAYNAME2),
        (LOCALE_SABBREVDAYNAME3, LOCALE_SDAYNAME3),
        (LOCALE_SABBREVDAYNAME4, LOCALE_SDAYNAME4),
        (LOCALE_SABBREVDAYNAME5, LOCALE_SDAYNAME5),
        (LOCALE_SABBREVDAYNAME6, LOCALE_SDAYNAME6),
        (LOCALE_SABBREVDAYNAME7, LOCALE_SDAYNAME7),
    ];
    let (short, long) = NAMES[number % 7];
    locale(if whole { long } else { short }, "?")
}
/// Today, Yesterday, Tuesday, 3/12/2026
pub fn day(filetime: u64) -> String {
    if filetime == 0 {
        return String::new();
    }
    let t = local_time(filetime);
    match day_number(&local_time(now())) - day_number(&t) {
        0 => t!("Today").into(),
        1 => t!("Yesterday").into(),
        2..7 => date_text(&t, ENUM_DATE_FORMATS_FLAGS(0), w!("dddd")),
        _ => date_text(&t, DATE_SHORTDATE, PCWSTR::null()),
    }
}
/// 3 files. Other languages may have one form for all numbers: then the text is "{} files".
pub fn plural(n: u64, one: &str, many: &str) -> String {
    if let Some(text) = words::known(&format!("{{}} {many}")) {
        return words::fill(text, &[&count(n)]);
    }
    format!("{} {}", count(n), if n == 1 { one } else { many })
}

/// How much smaller `packed` is than `size`, 0 to 100. Files that did not shrink count as 0.
pub fn saved_percent(size: u64, packed: u64) -> u32 {
    if size == 0 || packed >= size {
        return 0;
    }
    let saved = 100.0 * (1.0 - packed as f64 / size as f64);
    (saved + 0.5).floor().clamp(0.0, 99.0) as u32
}
/// 80% smaller, or nothing
pub fn saved_text(size: u64, packed: u64) -> String {
    match saved_percent(size, packed) {
        0 => String::new(),
        percent => t!("{}% smaller", percent),
    }
}

/// FILETIME
pub fn now() -> u64 {
    to_filetime(&unsafe { GetSystemTimeAsFileTime() })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As in the United States, whatever this PC is set to.
    fn plain(s: String) -> String {
        let s = s.replace(&separators().thousand, "'");
        s.replace(&separators().decimal, ".").replace('\'', ",")
    }

    #[test]
    fn sizes() {
        for (n, exact, round) in [
            (0, "0 B", "0 B"),
            (999, "999 B", "999 B"),
            (1000, "1.0 KB", "1.0 KB"),
            (1023, "1.0 KB", "1.0 KB"),
            (110_729_625, "105.6 MB", "106 MB"),
            (4_404_019, "4.2 MB", "4.2 MB"),
            (1_048_000_000, "999.5 MB", "999 MB"),
            (1_048_550_000, "1.0 GB", "1.0 GB"),
        ] {
            assert_eq!((plain(size(n)), plain(size_round(n))), (exact.into(), round.into()), "{n}");
        }
        assert_eq!(plain(speed(432_013_312.0)), "412 MB/s");
        assert_eq!(plain(count(4_498)), "4,498");
        assert_eq!(plain(count(1_234_567)), "1,234,567");
        assert_eq!(count(12), "12");
    }

    #[test]
    fn times() {
        for (n, text) in [
            (0.0, "0.01 s"),
            (0.312, "0.31 s"),
            (0.996, "1.0 s"),
            (9.94, "9.9 s"),
            (12.4, "12 s"),
            (60.0, "1 min"),
            (65.0, "1 min 5 s"),
            (3723.0, "1 h 2 min"),
        ] {
            assert_eq!(plain(seconds(n)), text, "{n}");
        }
        assert_eq!((clock(12.9), clock(3753.0)), ("0:12".into(), "1:02:33".into()));
        assert_eq!(day(now()), "Today");
        assert_eq!(day(now() - 864_000_000_000), "Yesterday");
        assert_eq!((day(0), date(0)), (String::new(), String::new()));
        assert!(!date(now()).is_empty() && !day(now() - 30 * 864_000_000_000).is_empty());
    }

    #[test]
    fn times_that_are_typed() {
        for (text, time) in [
            ("9:04 PM", Some((21, 4))),
            ("9.30 a.m.", Some((9, 30))),
            ("12am", Some((0, 0))),
            ("12:15 pm", Some((12, 15))),
            (" 21 ", Some((21, 0))),
            ("21:00", Some((21, 0))),
            ("0:5", Some((0, 5))),
            ("24:00", None),
            ("9:60", None),
            ("9:30:15", None),
            ("99999999", None),
            ("nine", None),
            ("", None),
        ] {
            assert_eq!(parse_time(text), time, "{text:?}");
        }
        for (hour, minute) in [(0, 0), (9, 30), (12, 1), (21, 0), (23, 59)] {
            assert_eq!(parse_time(&time_of(hour, minute)), Some((hour, minute)), "{}", time_of(hour, minute));
        }
        let day = 864_000_000_000;
        assert_eq!([now(), now() + day, now() - 3 * day].map(days_until), [0, 1, -3]);
        assert!((0..7).all(|i| weekday(i, true).len() >= weekday(i, false).len()));
        // the last day of a year is no long date on the first of the next one
        let year = |n: u64| local_time(now() - n * day).wYear.to_string();
        assert!([0, 1, 200, 299].iter().all(|&n| !month_and_day(now() - n * day).contains(&year(n))));
        assert!(
            month_and_day(now() - 400 * day)
                == date_text(&local_time(now() - 400 * day), DATE_SHORTDATE, PCWSTR::null())
        );
    }

    #[test]
    fn savings() {
        assert_eq!(saved_percent(100, 20), 80);
        assert_eq!(saved_percent(1000, 1), 99);
        assert_eq!(saved_percent(0, 0) + saved_percent(5, 5) + saved_percent(5, 9), 0);
        assert_eq!((saved_text(100, 20), saved_text(9, 9)), ("80% smaller".into(), String::new()));
        assert_eq!((plural(1, "file", "files"), plural(3, "file", "files")), ("1 file".into(), "3 files".into()));
    }
}
