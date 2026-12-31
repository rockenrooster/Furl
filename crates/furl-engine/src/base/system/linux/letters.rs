//! Character sets, messages, and the time on the wall.
use core::ffi::c_char;
use core::mem::zeroed;
use std::ffi::CString;
use std::io;
use std::sync::Once;

use libc::{iconv, iconv_close, iconv_open, iconv_t, localtime_r, mktime, time_t, tm};

// The upper halves of the two sets that are needed most. A small system does not have even these.
const OF_DOS: &str = "\
     ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒ\
     áíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐\
     └┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀\
     αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}\
     ";
const OF_WINDOWS: &str = "\
     €\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8d}Ž\u{8f}\u{90}‘’“”•–—˜™š›œ\u{9d}žŸ\
     \u{a0}¡¢£¤¥¦§¨©ª«¬\u{ad}®¯°±²³´µ¶·¸¹º»¼½¾¿\
     ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏÐÑÒÓÔÕÖ×ØÙÚÛÜÝÞß\
     àáâãäåæçèéêëìíîïðñòóôõö÷øùúûüýþÿ\
     ";
fn upper_half(code_page: u32) -> Option<&'static str> {
    match code_page {
        437 => Some(OF_DOS),
        1252 => Some(OF_WINDOWS),
        _ => None,
    }
}

/// What old programs for DOS and Windows have written in, where people speak the language that this system is set to: ANSI, and OEM as in the
/// command line.
pub fn old_code_pages() -> [u32; 2] {
    let set = |name: &str| std::env::var(name).ok().filter(|x| !x.is_empty());
    let locale = ["LC_ALL", "LC_CTYPE", "LANG"].into_iter().find_map(set).unwrap_or_default();
    let (language, country) = (locale.get(..2).unwrap_or(""), locale.get(3..5).unwrap_or(""));
    match language {
        "ja" => [932, 932],
        "ko" => [949, 949],
        "zh" if matches!(country, "TW" | "HK" | "MO") => [950, 950],
        "zh" => [936, 936],
        "th" => [874, 874],
        "vi" => [1258, 1258],
        "ru" | "uk" | "be" | "bg" => [1251, 866],
        "pl" | "cs" | "sk" | "hu" | "ro" | "hr" | "sl" | "sq" => [1250, 852],
        "lt" | "lv" | "et" => [1257, 775],
        "el" => [1253, 737],
        "tr" => [1254, 857],
        "he" => [1255, 862],
        "de" | "fr" | "es" | "it" | "pt" | "nl" | "da" | "nb" | "nn" | "no" | "sv" | "fi" | "is" | "ca" => [1252, 850],
        "en" if country == "GB" => [1252, 850],
        _ => [1252, 437],
    }
}

/// One of the C library's converters.
struct Converter(iconv_t);
impl Drop for Converter {
    fn drop(&mut self) {
        unsafe { iconv_close(self.0) };
    }
}
/// None if it does not know the set, or if something does not fit.
fn converted(s: &[u8], from: &str, to: &str) -> Option<Vec<u8>> {
    let name = |s: &str| CString::new(s).unwrap();
    let c = unsafe { iconv_open(name(to).as_ptr(), name(from).as_ptr()) };
    if c as isize == -1 {
        return None;
    }
    let c = Converter(c);
    let mut out = vec![0u8; s.len() * 4 + 16];
    let (mut from, mut left) = (s.as_ptr().cast_mut().cast::<c_char>(), s.len());
    let (mut to, mut room) = (out.as_mut_ptr().cast::<c_char>(), out.len());
    // a number other than 0 says how many letters became something else
    let good = unsafe { iconv(c.0, &mut from, &mut left, &mut to, &mut room) } == 0 && left == 0;
    let n = out.len() - room;
    out.truncate(n);
    good.then_some(out)
}
/// Bytes that are written in one of these.
pub fn decoded(s: &[u8], code_page: u32) -> Option<String> {
    if let Some(upper) = upper_half(code_page).or_else(|| (s.is_ascii()).then_some("")) {
        let one = |b: &u8| if *b < 128 { Some(char::from(*b)) } else { upper.chars().nth(usize::from(*b) - 128) };
        return s.iter().map(one).collect();
    }
    converted(s, &format!("CP{code_page}"), "UTF-8").and_then(|x| String::from_utf8(x).ok()).or_else(|| decoded(s, 437))
}
/// The other way round. None if it does not have all of the letters.
pub fn encoded(s: &str, code_page: u32) -> Option<Vec<u8>> {
    if s.is_empty() {
        return None;
    }
    let Some(upper) = upper_half(code_page).or_else(|| s.is_ascii().then_some("")) else {
        return converted(s.as_bytes(), "UTF-8", &format!("CP{code_page}"));
    };
    let one = |c: char| match u8::try_from(u32::from(c)) {
        Ok(b) if b < 128 => Some(b),
        _ => upper.chars().position(|x| x == c).map(|i| i as u8 + 128),
    };
    s.chars().map(one).collect()
}

/// What the system says about an error code, empty if it says nothing.
pub fn message_of(code: u32) -> String {
    if code == crate::archive::io::END_OF_FILE {
        return "Reached the end of the file.".into();
    }
    let said = io::Error::from_raw_os_error(code as i32).to_string();
    said.rfind(" (os error").map_or(said.clone(), |end| format!("{}.", &said[..end]))
}

const SECOND: i64 = 10_000_000; // FILETIME counts steps of 100 ns
const UNTIL_1970: i64 = 11_644_473_600;
/// Year, month, day, hour and minute, by the clock on the wall and the rules of that day. `time`: FILETIME, UTC.
pub fn local_date(time: u64) -> Option<[u16; 5]> {
    know_the_zone();
    let seconds: time_t = i64::try_from(time).ok()? / SECOND - UNTIL_1970;
    let mut t: tm = unsafe { zeroed() };
    if unsafe { localtime_r(&seconds, &mut t) }.is_null() {
        return None;
    }
    let all = [t.tm_year + 1900, t.tm_mon + 1, t.tm_mday, t.tm_hour, t.tm_min];
    let mut out = [0; 5];
    for (out, x) in out.iter_mut().zip(all) {
        *out = u16::try_from(x).ok().filter(|x| *x < 10_000)?;
    }
    Some(out)
}
/// What a clock on the wall shows at this time (FILETIME, UTC), by the rules of that day ...
pub fn local_time(utc: u64) -> Option<u64> {
    know_the_zone();
    let utc = i64::try_from(utc).ok()?;
    let seconds: time_t = utc / SECOND - UNTIL_1970;
    let mut t: tm = unsafe { zeroed() };
    if unsafe { localtime_r(&seconds, &mut t) }.is_null() {
        return None;
    }
    u64::try_from(utc + t.tm_gmtoff * SECOND).ok()
}
/// ... and back.
pub fn from_local_time(local: u64) -> Option<u64> {
    know_the_zone();
    let local = i64::try_from(local).ok()?;
    let (seconds, rest) = (local / SECOND - UNTIL_1970, local % SECOND);
    // the clock on the wall as if it was in Greenwich, only to take the time apart
    let mut t: tm = unsafe { zeroed() };
    if unsafe { libc::gmtime_r(&seconds, &mut t) }.is_null() {
        return None;
    }
    t.tm_isdst = -1; // whether that day had summer time is for the system to know
    let seconds = unsafe { mktime(&mut t) };
    u64::try_from((seconds + UNTIL_1970) * SECOND + rest).ok()
}
fn know_the_zone() {
    unsafe extern "C" {
        fn tzset();
    }
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe { tzset() });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets_of_old() {
        assert_eq!(decoded(b"\x81\xe1\xff\x9b", 437).unwrap(), "\u{fc}\u{df}\u{a0}\u{a2}");
        assert_eq!(decoded(b"\x80\xfc\x81", 1252).unwrap(), "\u{20ac}\u{fc}\u{81}");
        for page in [437, 1252] {
            let all: Vec<u8> = (0..=255).collect();
            assert_eq!(encoded(&decoded(&all, page).unwrap(), page).unwrap(), all);
        }
        assert_eq!((encoded("\u{416}", 437), encoded("", 437)), (None, None));
        // whatever the system knows of the others, something comes out
        assert_eq!(decoded(b"abc", 932).unwrap(), "abc");
        assert!(decoded(b"\x82\xa0", 932).is_some());
    }
}
