//! Names of files: Linux takes any bytes but '/' and zero, archives only what Windows takes as well.
//!
//! What does not fit gets a place of its own among the characters that Unicode leaves to everybody: byte 0xNN becomes U+F0NN. Cygwin and the Linux that
//! runs inside of Windows (WSL) do the same with ':' and the like when they write to a disk of Windows, so such names are the same on both ways. Bytes that are no UTF-8 go
//! the same way, and so do characters that are in this place already: then every name comes back as it was.
use std::ffi::{CString, OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// As disks count it.
pub fn name_length(name: &OsStr) -> usize {
    name.len()
}
/// For functions of the system.
pub type Name = CString;

/// On Windows, what something is really called looks different from what people know.
pub fn usual_path(path: &Path) -> PathBuf {
    path.into()
}
/// Absolute path for functions of the system, so that the same file has the same name.
pub fn name_for(path: &Path) -> Name {
    let absolute = if path.is_absolute() { None } else { std::path::absolute(path).ok() };
    // no path has a zero in it; if one had, nothing would be there
    CString::new(absolute.as_deref().unwrap_or(path).as_os_str().as_bytes()).unwrap_or_default()
}
/// Names with the same key cannot stand beside each other in a folder.
pub fn key_of(name: &str) -> String {
    name.into()
}
/// The same for a path on the disk.
pub fn key_of_path(path: &Path) -> OsString {
    path.into()
}
/// The same for all that may be the same file. Here every letter counts.
pub fn without_case(name: Name) -> Name {
    name
}

const PLACE: u32 = 0xf000;
/// Whether Windows does not take it in a name.
fn is_foreign(b: u8) -> bool {
    b < 32 || matches!(b, b'\\' | b':' | b'*' | b'?' | b'"' | b'<' | b'>' | b'|')
}
fn put_aside(b: u8) -> char {
    char::from_u32(PLACE + u32::from(b)).unwrap()
}
/// What a name on the disk is called in an archive.
pub fn archive_name(name: &OsStr) -> String {
    let mut out = String::new();
    for part in name.as_bytes().utf8_chunks() {
        for c in part.valid().chars() {
            if (PLACE..PLACE + 256).contains(&c.into()) {
                out.extend(c.encode_utf8(&mut [0; 4]).bytes().map(put_aside));
            } else {
                out.push(u8::try_from(c).ok().filter(|b| is_foreign(*b)).map_or(c, put_aside));
            }
        }
        out.extend(part.invalid().iter().copied().map(put_aside));
    }
    out
}
/// What a part of a path in an archive is called on the disk.
pub fn disk_name(part: &str) -> PathBuf {
    let mut out = Vec::with_capacity(part.len());
    for c in part.chars() {
        // nothing else: a '/' or a dot that comes from there would lead out of the folder
        let byte = u32::from(c).checked_sub(PLACE).and_then(|b| u8::try_from(b).ok());
        match byte.filter(|b| *b != 0 && (is_foreign(*b) || *b >= 128)) {
            Some(b) => out.push(b),
            None => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
    OsString::from_vec(out).into()
}
/// A part of a path from an archive of another kind, so that it can stand in ours. What has been put aside there already stays so: others do that as well.
pub fn name_from_outside(part: &str) -> String {
    part.chars().map(|c| u8::try_from(c).ok().filter(|b| is_foreign(*b)).map_or(c, put_aside)).collect()
}
/// The same for bytes that are supposed to be UTF-8. Here names can be anything.
pub fn text_from_outside(name: &[u8]) -> String {
    archive_name(OsStr::from_bytes(name))
}
/// A path from ours for an archive of another kind, which has names in Unicode as well: only bytes that are none stay aside, and a backslash if it would not be
/// `a_letter` there but separate folders.
pub fn name_for_others(path: &str, a_letter: bool) -> String {
    let foreign = (0..128).filter(|b| is_foreign(*b) && (a_letter || *b != b'\\'));
    foreign.fold(path.to_string(), |path, b| path.replace(put_aside(b), char::from(b).encode_utf8(&mut [0; 4])))
}
/// What somebody has typed to find things in an archive, for `wildcard_match()`: '*' and '?' keep their meaning.
pub fn pattern_for(typed: &OsStr) -> String {
    archive_name(typed).replace(put_aside(b'*'), "*").replace(put_aside(b'?'), "?")
}
/// A path from an archive as people know it.
pub fn shown_path(path: &str) -> String {
    disk_name(path).to_string_lossy().into_owned()
}
/// Whether "a" and "A" are different names.
pub const CASE_MATTERS: bool = true;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_comes_back() {
        let there = |name: &[u8]| archive_name(OsStr::from_bytes(name));
        assert_eq!(there("a b.ü".as_bytes()), "a b.ü");
        assert_eq!(
            there(b"12:30 \\*?\"<>|\n"),
            "12\u{f03a}30 \u{f05c}\u{f02a}\u{f03f}\u{f022}\u{f03c}\u{f03e}\u{f07c}\u{f00a}"
        );
        assert_eq!(there(b"\xff\xc3\xa4\xc3"), "\u{f0ff}ä\u{f0c3}");
        assert_eq!(there("\u{f03a}".as_bytes()), "\u{f0ef}\u{f080}\u{f0ba}");
        for name in ["a:b", "\u{f0fe}\u{f05c}", "ä"].map(name_from_outside) {
            assert_eq!(name_from_outside(&name_for_others(&name, true)), name);
        }
        assert_eq!(name_for_others("\u{f03f}\u{f05c}\u{f0fe}/x", false), "?\u{f05c}\u{f0fe}/x");
        assert_eq!(name_for_others("\u{f03f}\u{f05c}\u{f0fe}/x", true), "?\\\u{f0fe}/x");
        let mut n = 1u64;
        for size in 1..2000 {
            let name: Vec<u8> = (0..size % 40 + 1)
                .map(|_| {
                    n = n.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
                    if size % 3 == 0 { b"\xef\x80\xba:a."[(n >> 40) as usize % 6] } else { (n >> 40) as u8 }
                })
                .filter(|b| !matches!(b, 0 | b'/'))
                .collect();
            let name = OsStr::from_bytes(&name);
            assert_eq!(disk_name(&archive_name(name)).as_os_str(), name);
        }
        // from an archive that somebody has made to do harm
        for bad in ["\u{f02e}\u{f02e}", "\u{f02f}etc", "\u{f000}"] {
            assert_eq!(disk_name(bad), Path::new(bad));
        }
    }
}
