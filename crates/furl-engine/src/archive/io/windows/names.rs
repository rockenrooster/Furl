//! Names of files as Windows wants them.
use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::archive::io::{lower, lower_wide};
use crate::base::heap::{self, Roomy};

const BACKSLASH: u16 = b'\\' as u16;

/// For functions of the system.
pub type Name = Vec<u16>;

/// As disks count it.
pub fn name_length(name: &OsStr) -> usize {
    name.encode_wide().count()
}
/// For functions of Windows: UTF-16 with a zero at the end.
fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    heap::gather(s.as_ref().encode_wide().chain([0]))
}

/// The way people know a path that has that prefix, as Windows gives them out for what something is really called.
pub fn usual_path(path: &Path) -> PathBuf {
    let s: Vec<u16> = heap::gather(path.as_os_str().encode_wide());
    let after = |prefix: &str| s.strip_prefix(&prefix.encode_utf16().collect::<Vec<_>>()[..]);
    let network: Vec<u16> = r"\\".encode_utf16().collect();
    let parts = match after(r"\\?\UNC\") {
        Some(rest) => [&network, rest],
        // without a letter, there is nothing that people know
        None => [&[], after(r"\\?\").filter(|rest| rest.get(1) == Some(&u16::from(b':'))).unwrap_or(&s)],
    };
    OsString::from_wide(&heap::gather(parts.into_iter().flatten().copied())).into()
}
/// Absolute path for functions of Windows, with the prefix that lifts the 260 character limit if it needs that.
pub fn name_for(path: &Path) -> Vec<u16> {
    let absolute = if path.is_absolute() { None } else { std::path::absolute(path).ok() };
    let mut s = wide(absolute.as_deref().unwrap_or(path));
    for c in &mut s {
        if *c == u16::from(b'/') {
            *c = BACKSLASH;
        }
    }
    let begins = |x: &[u16], with: &str| x.iter().copied().zip(with.encode_utf16()).filter(|(a, b)| a == b).count();
    if begins(&s, r"\\?\") == 4 || begins(&s, r"\\.\") == 4 {
        return s;
    }
    let dots = |s: &[u16]| {
        let is = |a: &[u16], b: &str| a.iter().copied().eq(b.encode_utf16());
        s.windows(3).any(|x| is(x, r"\..") || is(x, r"\.\"))
    };
    if s.len() <= 240 && !dots(&s) {
        return s;
    }
    s.pop();
    let network = begins(&s, r"\\") == 2;
    let mut out: Vec<u16> = if network { r"\\?\UNC\" } else { r"\\?\" }.encode_utf16().collect();
    // the drive, or the server and what it shares
    let fixed = if network { 2 } else { 1 };
    let mut parts: Vec<&[u16]> = Vec::new();
    for (i, part) in s[if network { 2 } else { 0 }..].split(|&c| c == BACKSLASH).enumerate() {
        let is = |x: &str| part.iter().copied().eq(x.encode_utf16());
        if i < fixed {
            parts.add(part);
        } else if is("..") {
            if parts.len() > fixed {
                parts.pop();
            }
        } else if !part.is_empty() && !is(".") {
            parts.add(part);
        }
    }
    for (i, part) in parts.iter().enumerate() {
        if i != 0 {
            out.add(BACKSLASH);
        }
        out.add_all(part);
    }
    if parts.len() <= fixed {
        out.add(BACKSLASH);
    }
    out.add(0);
    out
}

/// Names with the same key cannot stand beside each other in a folder.
pub fn key_of(name: &str) -> String {
    lower(name)
}
/// The same for a path on the disk.
pub fn key_of_path(path: &Path) -> OsString {
    lower(&path.to_string_lossy()).into()
}
/// The same for all that may be the same file, whatever the case of its letters.
pub fn without_case(mut name: Name) -> Name {
    lower_wide(&mut name);
    name
}

/// Whether "aux.c" stands for the same device as "aux". Up to Windows 10 it does. Windows 11 takes it for a file like any other, and there it keeps its name.
fn endings_do_not_help() -> bool {
    static SAYS: OnceLock<bool> = OnceLock::new();
    // Windows itself makes "\\.\aux" of it then
    *SAYS.get_or_init(|| !std::path::absolute(r"C:\aux.c").is_ok_and(|path| path == Path::new(r"C:\aux.c")))
}
/// Names Windows cannot handle well get an underscore.
fn safe_name(part: &str) -> String {
    safe_name_if(part, endings_do_not_help())
}
fn safe_name_if(part: &str, with_endings: bool) -> String {
    let mut s = part.to_string();
    if s.ends_with(['.', ' ']) {
        s.pop();
        s.push('_');
    }
    let stem = s.split('.').next().unwrap_or("").trim_end_matches(' '); // "nul .txt" is a device as well
    let up = stem.to_ascii_uppercase();
    let numbered = |x: &str| {
        // the raised digits 1, 2 and 3 count as well
        matches!(x, "\u{b9}" | "\u{b2}" | "\u{b3}") || (x.len() == 1 && matches!(x.as_bytes()[0], b'1'..=b'9'))
    };
    let device = matches!(&up[..], "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || up.strip_prefix("COM").or(up.strip_prefix("LPT")).is_some_and(numbered);
    if device && (stem.len() == s.len() || with_endings) {
        s.insert(stem.len(), '_');
    }
    s
}
/// What a part of a path in an archive is called on the disk.
pub fn disk_name(part: &str) -> PathBuf {
    safe_name(part).into()
}
/// And the other way round. What is no Unicode has a replacement character there.
pub fn archive_name(name: &OsStr) -> String {
    name.to_string_lossy().into_owned()
}
/// A part of a path from an archive of another kind, so that it can stand in ours. What Windows does not take is lost.
pub fn name_from_outside(part: &str) -> String {
    part.chars().map(|c| if c < ' ' || "\\:*?\"<>|".contains(c) { '_' } else { c }).collect()
}
/// The same for bytes that are supposed to be UTF-8.
pub fn text_from_outside(name: &[u8]) -> String {
    String::from_utf8_lossy(name).into_owned()
}
/// A path from ours for an archive of another kind. Everybody takes what Windows takes.
pub fn name_for_others(path: &str, _a_letter: bool) -> String {
    path.into()
}
/// What somebody has typed to find things in an archive, for `wildcard_match()`.
pub fn pattern_for(typed: &OsStr) -> String {
    typed.to_string_lossy().replace('\\', "/")
}
/// A path from an archive as people know it.
pub fn shown_path(path: &str) -> String {
    path.into()
}
/// Whether "a" and "A" are different names.
pub const CASE_MATTERS: bool = false;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_outside() {
        assert_eq!(name_from_outside("a:b\\c\u{1}.\"d\""), "a_b_c_._d_");
    }

    #[test]
    fn names_for_the_system() {
        let check = |path: &str, expected: &str| {
            let s = name_for(Path::new(path));
            assert_eq!(String::from_utf16_lossy(&s), format!("{expected}\0"), "{path}");
        };
        let long = "x".repeat(300);
        check("C:/a/b.txt", r"C:\a\b.txt");
        check(r"C:\a\..\b\.\c", r"\\?\C:\b\c");
        check(r"C:\a\..", r"\\?\C:\");
        check(r"C:\..\..\a", r"\\?\C:\a");
        check(&format!("C:/{long}/"), &format!(r"\\?\C:\{long}"));
        check(&format!(r"\\server\share\{long}\.\b"), &format!(r"\\?\UNC\server\share\{long}\b"));
        check(r"\\server\share\..\b", r"\\?\UNC\server\share\b");
        check(r"\\?\C:\a\..\b", r"\\?\C:\a\..\b");
        assert!(name_for(Path::new("a")).len() > 3);
        for (path, usual) in [
            (r"\\?\C:\a\b.txt", r"C:\a\b.txt"),
            (r"\\?\C:\", r"C:\"),
            (r"\\?\UNC\server\share\a", r"\\server\share\a"),
            (r"\\?\Volume{0}\a", r"\\?\Volume{0}\a"),
            (r"C:\a", r"C:\a"),
            (r"..\a", r"..\a"),
        ] {
            assert_eq!(usual_path(Path::new(path)), Path::new(usual));
        }
    }

    #[test]
    fn names_that_windows_takes() {
        // what is there, up to Windows 10, and since Windows 11
        for (name, before, now) in [
            ("a.txt", "a.txt", "a.txt"),
            ("a. ..", "a. ._", "a. ._"),
            ("nul", "nul_", "nul_"),
            ("NUL.txt", "NUL_.txt", "NUL.txt"),
            ("nul .txt", "nul_ .txt", "nul .txt"),
            ("aux.", "aux_", "aux_"),
            ("aux.tar.gz", "aux_.tar.gz", "aux.tar.gz"),
            ("com1", "com1_", "com1_"),
            ("com0", "com0", "com0"),
            ("Com\u{b9}.a", "Com\u{b9}_.a", "Com\u{b9}.a"),
            ("lpt", "lpt", "lpt"),
            ("conout$", "conout$_", "conout$_"),
            ("console", "console", "console"),
            ("...", ".._", ".._"),
        ] {
            assert_eq!([safe_name_if(name, true), safe_name_if(name, false)], [before, now], "{name}");
        }
        assert_eq!(crate::archive::io::local_path(Path::new("C:\\x"), "a/con/b."), Path::new("C:\\x\\a\\con_\\b_"));
    }
}
