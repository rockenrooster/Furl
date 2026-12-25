//! Names of files: for people and in archives.
use super::CASE_MATTERS;

/// Letters that have a small one but stay as they are here, because Windows leaves them alone: its tables are from 2008, and there are a few of which
/// nobody would find the way back.
const STAY: [(u16, u16); 21] = [
    (0x01c5, 0x01c5),
    (0x01c8, 0x01c8),
    (0x01cb, 0x01cb),
    (0x01f2, 0x01f2),
    (0x037f, 0x037f),
    (0x03f4, 0x03f4),
    (0x0524, 0x052e),
    (0x10c7, 0x10cd),
    (0x13a0, 0x13f5),
    (0x1c89, 0x1cbf),
    (0x1e9e, 0x1e9e),
    (0x2126, 0x2126),
    (0x212a, 0x212b),
    (0x2c2f, 0x2c2f),
    (0x2c70, 0x2c70),
    (0x2c7e, 0x2c7f),
    (0x2ceb, 0x2cf2),
    (0xa660, 0xa660),
    (0xa698, 0xa69a),
    (0xa78d, 0xa78d),
    (0xa790, 0xa7ff),
];
/// In lower case, the same for everyone, whatever their language and system: letter by letter as Windows compares names. The order of files in
/// an archive depends on it.
pub fn lower_wide(s: &mut [u16]) {
    let mut before = 0;
    for c in s {
        let large = *c;
        let small = || {
            let mut small = char::from_u32(large.into())?.to_lowercase();
            u16::try_from(u32::from(small.next()?)).ok().filter(|_| small.next().is_none())
        };
        *c = match large {
            0x41..=0x5a => large + 0x20,
            0..0x80 => large,
            // of the letters that take two of these only one alphabet has small ones there
            0xdc00..=0xdc27 if before == 0xd801 => large + 0x28,
            _ if STAY.iter().any(|(first, last)| (*first..=*last).contains(&large)) => large,
            _ => small().unwrap_or(large),
        };
        before = large;
    }
}
pub fn lower(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    let mut wide: Vec<u16> = s.encode_utf16().collect();
    lower_wide(&mut wide);
    String::from_utf16_lossy(&wide)
}
/// Sorted by this, the names in a folder stand as NTFS has them: capital letters decide.
pub fn order_in_folder(name: &str) -> (Vec<u16>, Vec<u16>) {
    let exact: Vec<u16> = name.encode_utf16().collect();
    let mut folded = exact.clone();
    lower_wide(&mut folded);
    for c in folded.iter_mut().filter(|c| (0x61..=0x7a).contains(*c)) {
        *c -= 0x20;
    }
    (folded, exact)
}

/// Another name for a file when somebody has this one already: "folder/name (2).txt".
pub fn numbered(path: &str, number: u32) -> String {
    let name = path.rfind(['/', '\\']).map_or(0, |i| i + 1);
    let end = path.rfind('.').filter(|&dot| dot > name).unwrap_or(path.len());
    format!("{} ({number}){}", &path[..end], &path[end..])
}

/// `*` stands for anything, `?` for one letter; case only matters where it does for files.
pub fn wildcard_match(pattern: &str, name: &str) -> bool {
    let (pattern, name): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    let same = |a: char, b: char| a == b || (!CASE_MATTERS && a.to_lowercase().eq(b.to_lowercase()));
    let (mut p, mut n, mut star, mut mark) = (0, 0, None, 0);
    while n < name.len() {
        if p < pattern.len() && (pattern[p] == '?' || (pattern[p] != '*' && same(pattern[p], name[n]))) {
            p += 1;
            n += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            p += 1;
            mark = n;
        } else if let Some(star) = star {
            p = star + 1;
            mark += 1;
            n = mark;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same that Windows does with every single letter, and with some that take two units.
    #[cfg(windows)]
    #[test]
    fn letters_as_windows_has_them() {
        use core::ptr::null;
        use windows_sys::Win32::Globalization::{LCMAP_LOWERCASE, LCMapStringEx};
        const INVARIANT: [u16; 1] = [0]; // LOCALE_NAME_INVARIANT
        let check = |s: &[u16]| {
            let (mut theirs, mut ours) = ([0; 2], s.to_vec());
            let (n, to) = (s.len() as i32, theirs.as_mut_ptr());
            unsafe { LCMapStringEx(INVARIANT.as_ptr(), LCMAP_LOWERCASE, s.as_ptr(), n, to, n, null(), null(), 0) };
            lower_wide(&mut ours);
            assert_eq!(theirs[..s.len()], ours, "{s:04x?}");
        };
        (1..=0xffff).for_each(|c| check(&[c]));
        for high in 0xd800..0xd840 {
            (0xdc00..0xe000).for_each(|low| check(&[high, low]));
        }
    }

    #[test]
    fn letters() {
        assert_eq!(lower("ÄB/ß İ"), "äb/ß i\u{307}".replace("i\u{307}", &lower("İ")));
        assert_eq!(lower("ÄΣ"), "äσ");
        assert_eq!(numbered("a/b.c/d", 2), "a/b.c/d (2)");
        assert_eq!(numbered("a/b.txt", 3), "a/b (3).txt");
        assert_eq!(numbered("a/.txt", 3), "a/.txt (3)");
    }

    #[test]
    fn patterns() {
        for (pattern, name, fits) in [
            ("*.tmp", "a.tmp", true),
            ("*.tmp", "a.TMP", !CASE_MATTERS),
            ("*.tmp", "a.tmp.b", false),
            ("a?c", "abc", true),
            ("a?c", "ac", false),
            ("*", "", true),
            ("", "a", false),
            ("*a*b*", "xxaybz", true),
            ("ü*", "übung", true),
            ("ü*", "Übung", !CASE_MATTERS),
            ("~$*", "~$a.docx", true),
            ("*b", "abab", true),
        ] {
            assert_eq!(wildcard_match(pattern, name), fits, "{pattern} {name}");
        }
    }
}
