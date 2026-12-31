//! What `Item::attributes` says about a file: what Windows knows of it.
//!
//! The lower half is that. The upper half is the mode that Linux and others give a file, its kind and who may do what with it, if `HAS_MODE`
//! is set and the kind is one that archives can have. Windows has other uses for these bits, but none that looks like that.
use super::io::HAS_MODES;

pub const READ_ONLY: u32 = 0x1;
pub const HIDDEN: u32 = 0x2;
pub const SYSTEM: u32 = 0x4;
/// Only in versions: this file, or everything in this folder, was out of reach. So nobody has looked at it, and it is as in the version before. Windows has no use for this bit, and whoever extracts files ignores it.
pub const NOT_SEEN: u32 = 0x8;
pub const FOLDER: u32 = 0x10;
/// Of all files that have changed since somebody has last taken this away, which nobody does any more.
pub const ARCHIVE: u32 = 0x20;
/// A link, or something else that leads elsewhere.
pub const REPARSE_POINT: u32 = 0x400;
pub const HAS_MODE: u32 = 0x8000;

/// In a version, of a file with something in it: which file on the disk it was, see `io::which_of`. Everybody else ignores these bits, and so does every Furl before 1.7.1. Two files hardly ever have the same mark, but it can happen.
/// Where there is no mode, it is the upper half: this kind, which no file has, and 12 bits. No other use of these bits looks like that.
const MARKED: u32 = 0o170000;
/// Behind a mode there is only this room in the lower half, and 0 is none. Windows has other uses for these bits, but where there is a mode, nobody has set one of them.
const MARK_BEHIND_A_MODE: u32 = 0x7fc0;

/// Notes which file it is. `which`: 0 if nobody knows.
pub fn with_mark(attributes: u32, which: u64) -> u32 {
    match (which, mode_of(attributes)) {
        (0, _) => attributes,
        (_, None) => attributes & 0xffff | (MARKED | (which & 0xfff) as u32) << 16,
        (_, Some(_)) => attributes & !MARK_BEHIND_A_MODE | short_mark(which) << 6,
    }
}
fn short_mark(which: u64) -> u32 {
    (which % 511) as u32 + 1
}
/// Whether it is the file that was there when a version was made. None if one of them says nothing about that.
pub fn is_same_file(then: u32, which: u64) -> Option<bool> {
    let (mark, now) = match mode_of(then) {
        None => ((then >> 28 == MARKED >> 12).then_some(then >> 16 & 0xfff), (which & 0xfff) as u32),
        Some(_) => (Some((then & MARK_BEHIND_A_MODE) >> 6).filter(|mark| *mark != 0), short_mark(which)),
    };
    mark.filter(|_| which != 0).map(|mark| mark == now)
}

// Kinds of files in a mode.
pub const KIND_MASK: u32 = 0o170000;
pub const A_FILE: u32 = 0o100000;
pub const A_FOLDER: u32 = 0o040000;
pub const A_LINK: u32 = 0o120000;

/// Whether a mode stands for a device, a pipe or a socket. In archives these look like empty files.
pub fn is_device(mode: u32) -> bool {
    matches!(mode & KIND_MASK, 0o010000 | 0o020000 | 0o060000 | 0o140000)
}

/// What is written down of a file with this mode. What is as usual does not say so: then it is the same as from other systems. None if archives
/// have no place for such a thing, like a pipe.
pub fn from_mode(mode: u32) -> Option<u32> {
    let (known, usual) = match mode & KIND_MASK {
        A_FILE => (ARCHIVE | if mode & 0o200 == 0 { READ_ONLY } else { 0 }, A_FILE | 0o644),
        A_FOLDER => (FOLDER, A_FOLDER | 0o755),
        A_LINK => (ARCHIVE, 0), // that it is one has to be told
        _ => return None,
    };
    Some(known | if mode == usual { 0 } else { HAS_MODE | mode << 16 })
}
/// The mode, if there is one.
pub fn mode_of(attributes: u32) -> Option<u32> {
    let mode = attributes >> 16;
    (attributes & HAS_MODE != 0 && matches!(mode & KIND_MASK, A_FILE | A_FOLDER | A_LINK)).then_some(mode)
}
/// What files on this system can have of what an archive of another kind says about them.
pub fn known_here(attributes: u32) -> u32 {
    let mode = if HAS_MODES { mode_of(attributes) } else { None };
    attributes & (READ_ONLY | HIDDEN | SYSTEM) | mode.map_or(0, |mode| HAS_MODE | mode << 16)
}
/// Whether it is a link: then its content is the path that it leads to.
pub fn is_link(attributes: u32) -> bool {
    mode_of(attributes).is_some_and(|mode| mode & KIND_MASK == A_LINK)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mark tells two files apart, and changes nothing about what else the attributes say.
    #[test]
    fn marks() {
        const INTEGRITY: u32 = 0x8000; // what Windows has this bit for on some disks
        let of_windows =
            [0, ARCHIVE, READ_ONLY | HIDDEN | SYSTEM, ARCHIVE | 0x2000, ARCHIVE | 0x0010_0000, ARCHIVE | INTEGRITY];
        let of_linux = [0o100644, 0o100444, 0o100755, 0o104711, 0o120777].map(|mode| from_mode(mode).unwrap());
        for a in of_windows.into_iter().chain(of_linux) {
            assert_eq!(is_same_file(a, 77), None, "{a:x}: nobody has noted anything");
            assert_eq!(with_mark(a, 0), a, "{a:x}: nobody knows");
            let mut others = 0;
            for which in [1, 510, 511, 512, 0xfff, 0x1000, u64::MAX, 0x1234_5678_9abc_def0] {
                let marked = with_mark(a, which);
                assert_eq!((mode_of(marked), is_link(marked)), (mode_of(a), is_link(a)), "{a:x}, {which:x}");
                assert_eq!(known_here(marked), known_here(a), "{a:x}, {which:x}");
                assert_eq!(marked & 0x3f, a & 0x3f, "{a:x}, {which:x}");
                assert_eq!(is_same_file(marked, which), Some(true), "{a:x}, {which:x}");
                assert_eq!(is_same_file(marked, 0), None, "{a:x}, {which:x}");
                assert_eq!(with_mark(marked, which), marked, "{a:x}, {which:x}: noted twice");
                assert_eq!(with_mark(with_mark(a, 99), which), marked, "{a:x}, {which:x}: over another one");
                others += (1..2000).filter(|by| is_same_file(marked, which.wrapping_add(*by)) == Some(false)).count();
            }
            assert!(others > 8 * 1990, "{a:x}: {others}");
        }
    }
}
