use std::ffi::OsString;
use std::fs::{self, File, Metadata};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    SetFileAttributesW,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::FSCTL_SET_SPARSE;
use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadAffinityMask};

/// Whether programs can keep others from writing to a file.
pub const LOCKS_FILES: bool = true;

/// Read-only and hidden.
pub fn attributes_of(m: &Metadata) -> u32 {
    m.file_attributes() & (FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_HIDDEN)
}
/// FILETIME
pub fn modified(m: &Metadata) -> u64 {
    m.last_write_time()
}
pub fn set_attributes(path: &Path, read_only: bool, hidden: bool) {
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let read_only = if read_only { FILE_ATTRIBUTE_READONLY } else { 0 };
    let attributes = read_only | if hidden { FILE_ATTRIBUTE_HIDDEN } else { 0 };
    assert_ne!(unsafe { SetFileAttributesW(name.as_ptr(), attributes) }, 0);
}
/// As long as the result lives nobody can read the file. None if that cannot be had.
pub fn keep_away_from(path: &Path) -> Option<File> {
    Some(File::options().read(true).share_mode(0).open(path).unwrap())
}
/// To write to a file, as programs do that let others read and write at the same time. With `delete` they may even delete it.
pub fn open_to_write(path: &Path, append: bool, delete: bool) -> std::io::Result<File> {
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | if delete { FILE_SHARE_DELETE } else { 0 };
    let mut how = File::options();
    if append { how.append(true) } else { how.write(true) }.share_mode(share).open(path)
}
pub fn write_at(file: &File, at: u64, bytes: &[u8]) {
    assert_eq!(file.seek_write(bytes, at).unwrap(), bytes.len());
}
/// Names that are no Unicode, with the first and the last letter that are given: half of a character is missing. And what they are called in
/// archives.
pub fn odd_names() -> [(OsString, String); 2] {
    [0xd83d, 0xd83e].map(|half| (OsString::from_wide(&[b'x'.into(), half, b'y'.into()]), "x\u{fffd}y".into()))
}
/// Files that only another system can have. False if this one has nothing of that kind.
pub fn add_peculiar_files(_folder: &Path, _again: bool) -> bool {
    false
}
/// What is left out of it takes no space.
pub fn make_sparse(file: &File) {
    let (none, mut done) = (core::ptr::null_mut(), 0);
    unsafe { DeviceIoControl(file.as_raw_handle(), FSCTL_SET_SPARSE, none, 0, none, 0, &mut done, none.cast()) };
}
/// Keeps the calling thread on one processor.
pub fn stay_on(processor: usize) {
    unsafe { SetThreadAffinityMask(GetCurrentThread(), 1 << processor) };
}
/// So that others can delete it again.
pub fn unlock(path: &Path, m: &Metadata) {
    if m.permissions().readonly() {
        let mut p = m.permissions();
        #[allow(clippy::permissions_set_readonly_false)] // there are no others on Windows
        p.set_readonly(false);
        _ = fs::set_permissions(path, p);
    }
}
