use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata, Permissions};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt, symlink};
use std::path::Path;

use furl_engine::archive::io::set_folder_times;

use crate::folders::each_in;

/// Whether programs can keep others from writing to a file.
pub const LOCKS_FILES: bool = false;

/// Its mode.
pub fn attributes_of(m: &Metadata) -> u32 {
    m.mode()
}
/// FILETIME
pub fn modified(m: &Metadata) -> u64 {
    ((m.mtime() + 11_644_473_600) * 10_000_000 + m.mtime_nsec() / 100) as u64
}
pub fn set_attributes(path: &Path, read_only: bool, _hidden: bool) {
    fs::set_permissions(path, Permissions::from_mode(if read_only { 0o444 } else { 0o644 })).unwrap();
}
/// As long as the result lives nobody can open the file, not even an administrator, or this program itself once more. None if that cannot be had.
/// Whoever opens a file that somebody has a lease on waits until that is given back, or is told so at once if it does not want to wait. The
/// system takes the lease back when somebody has waited for 45 seconds.
pub fn keep_away_from(path: &Path) -> Option<File> {
    let file = File::open(path).unwrap();
    unsafe {
        libc::signal(libc::SIGIO, libc::SIG_IGN); // so we are told that somebody waits
        (libc::fcntl(file.as_raw_fd(), libc::F_SETLEASE, libc::F_WRLCK) == 0).then_some(file)
    }
}
/// To write to a file, as programs do that let others read and write at the same time.
pub fn open_to_write(path: &Path, append: bool, _delete: bool) -> std::io::Result<File> {
    let mut how = File::options();
    if append { how.append(true) } else { how.write(true) }.open(path)
}
pub fn write_at(file: &File, at: u64, bytes: &[u8]) {
    file.write_all_at(bytes, at).unwrap();
}
/// Names that are no Unicode, and what they are called in archives.
pub fn odd_names() -> [(OsString, String); 2] {
    [0xfe, 0xff].map(|b| {
        (OsString::from_vec(vec![b'x', b, b'y']), format!("x{}y", char::from_u32(0xf000 + u32::from(b)).unwrap()))
    })
}
/// Files that only Linux can have: rights, links, names. All of them are old. `again` changes some. False if this system has nothing of that kind.
pub fn add_peculiar_files(folder: &Path, again: bool) -> bool {
    let file = |name: &[u8], mode: u32| {
        let path = folder.join(OsStr::from_bytes(name));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, [name, b" has something in it"].concat()).unwrap();
        fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
    };
    let link = |name: &str, to: &str| {
        _ = fs::remove_file(folder.join(name));
        symlink(to, folder.join(name)).unwrap();
    };
    let all_old = || {
        let mut paths = vec![folder.to_path_buf()];
        each_in(folder, &mut |path, _| paths.push(path.into()));
        paths.iter().rev().for_each(|path| set_folder_times(path, 132_223_104_000_000_000).unwrap()); // 2020
    };
    if again {
        fs::set_permissions(folder.join("program"), Permissions::from_mode(0o644)).unwrap();
        fs::set_permissions(folder.join("private"), Permissions::from_mode(0o750)).unwrap();
        link("to a file", "private/letter");
        all_old();
        return true;
    }
    let names = [&b"program"[..], b"private/letter", b"nobody writes", b"usual"];
    names.iter().zip([0o755, 0o600, 0o444, 0o644]).for_each(|(name, mode)| file(name, mode));
    for name in
        [&b"12:30"[..], b"back\\slash", b"line\nend", b"*?\"<>|", b"dot.", b"space ", b"nul", b"\xff\xfe", b"half \xc3"]
    {
        file(name, 0o644);
    }
    file("private \u{f03a} \u{e000}".as_bytes(), 0o640);
    fs::set_permissions(folder.join("private"), Permissions::from_mode(0o700)).unwrap();
    link("to a file", "usual");
    link("to a folder", "private/");
    link("to nothing", "../not/here: \\ really");
    link("private/to the outside", "/etc");
    all_old();
    true
}
/// Every file is.
pub fn make_sparse(_file: &File) {}
/// Keeps the calling thread on one processor.
pub fn stay_on(processor: usize) {
    let mut set = [0u64; 16];
    set[processor / 64] = 1 << (processor % 64);
    unsafe { libc::sched_setaffinity(0, size_of_val(&set), set.as_ptr().cast()) };
}
/// So that others can delete what is in there again.
pub fn unlock(path: &Path, m: &Metadata) {
    if m.is_dir() && m.mode() & 0o700 != 0o700 {
        _ = fs::set_permissions(path, Permissions::from_mode(0o755));
    }
}
