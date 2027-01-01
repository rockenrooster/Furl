//! Drive letters that somebody has connected to a shared folder of another PC. They are only there for whoever has done that, and not for the service: it needs the folder itself.
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf, Prefix};

use windows_sys::Win32::Foundation::NO_ERROR;
use windows_sys::Win32::NetworkManagement::WNet::WNetGetConnectionW;

/// "Z:\Photos" is "\\NAS\Family\Photos", if somebody has connected Z: to that. Everything else stays as it is.
pub fn real_path(path: &Path) -> PathBuf {
    with(path, |letter| {
        let (name, mut to, mut length) = ([u16::from(letter), u16::from(b':'), 0], [0u16; 1024], 1024);
        let found = unsafe { WNetGetConnectionW(name.as_ptr(), to.as_mut_ptr(), &mut length) };
        let end = to.iter().position(|&c| c == 0)?;
        (found == NO_ERROR && end > 0).then(|| std::ffi::OsString::from_wide(&to[..end]).into())
    })
}
fn with(path: &Path, connected: impl Fn(u8) -> Option<PathBuf>) -> PathBuf {
    let mut parts = path.components();
    let Some(Component::Prefix(first)) = parts.next() else { return path.into() };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = first.kind() else { return path.into() };
    // "Z:Photos" depends on where a program is, and nobody means that
    let Some(Component::RootDir) = parts.next() else { return path.into() };
    let Some(share) = connected(letter) else { return path.into() };
    // the share ends without a backslash, and a path in it may be empty
    let rest = parts.as_path();
    if rest.as_os_str().encode_wide().next().is_none() { share } else { share.join(rest) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_of_shares() {
        let connected = |letter: u8| (letter.eq_ignore_ascii_case(&b'Z')).then(|| PathBuf::from(r"\\NAS\Family"));
        for (path, real) in [
            (r"Z:\", r"\\NAS\Family"),
            (r"z:\Photos\2026", r"\\NAS\Family\Photos\2026"),
            (r"Z:/Photos", r"\\NAS\Family\Photos"),
            (r"\\?\Z:\Photos", r"\\NAS\Family\Photos"),
            (r"D:\Photos", r"D:\Photos"),
            (r"\\Other\Share\x", r"\\Other\Share\x"),
            ("Z:Photos", "Z:Photos"),
            ("Photos", "Photos"),
            ("", ""),
        ] {
            assert_eq!(with(Path::new(path), connected), Path::new(real), "{path}");
        }
        // Windows itself: the drive with Windows is never one of another PC
        assert_eq!(real_path(Path::new(r"C:\Windows")), Path::new(r"C:\Windows"));
    }
}
