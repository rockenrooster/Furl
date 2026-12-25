//! What `Item::attributes` says about a file: what Windows knows of it.
//!
//! The lower half is that. The upper half is the mode that Linux and others give a file, its kind and who may do what with it, if `HAS_MODE`
//! is set and the kind is one that archives can have. Windows has other uses for these bits, but none that looks like that.
use super::io::HAS_MODES;

pub const READ_ONLY: u32 = 0x1;
pub const HIDDEN: u32 = 0x2;
pub const SYSTEM: u32 = 0x4;
pub const FOLDER: u32 = 0x10;
/// Of all files that have changed since somebody has last taken this away, which nobody does any more.
pub const ARCHIVE: u32 = 0x20;
/// A link, or something else that leads elsewhere.
pub const REPARSE_POINT: u32 = 0x400;
pub const HAS_MODE: u32 = 0x8000;

// Kinds of files in a mode.
pub const KIND_MASK: u32 = 0o170000;
pub const A_FILE: u32 = 0o100000;
pub const A_FOLDER: u32 = 0o040000;
pub const A_LINK: u32 = 0o120000;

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
