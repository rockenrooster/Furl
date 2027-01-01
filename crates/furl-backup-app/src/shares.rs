//! Folders that other PCs share. The service isn't the person who has opened the window, so these don't know it, however often that person has typed a password before. It needs a name and a password of its own for each PC.
//!
//! Windows keeps both for it, encrypted, and only the system can read them. Nothing of that stands in the files of the service. Windows doesn't take them by itself: after a restart it says that there is no such session (seen on LTSC 2019). So
//! whoever wants to go into such a folder calls `enter` first.
use std::io;
use std::path::{Component, Path, Prefix};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::NetworkManagement::WNet::*;
use windows_sys::Win32::Security::Credentials::*;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
/// The PC and what it shares, such as "NAS" and "Backups" of "\\NAS\Backups\2026". None for everything that is on this PC.
fn share_of(path: &Path) -> Option<(String, String)> {
    let Some(Component::Prefix(prefix)) = path.components().next() else { return None };
    match prefix.kind() {
        Prefix::UNC(pc, share) | Prefix::VerbatimUNC(pc, share) => {
            Some((pc.to_string_lossy().into_owned(), share.to_string_lossy().into_owned()))
        }
        _ => None,
    }
}
/// The name of the PC that doesn't let the service in without a password. None if all is well, and also if that PC can't be reached just now: it may be off.
pub fn is_closed(path: &Path) -> Option<String> {
    const CLOSED: [u32; 6] = [
        ERROR_ACCESS_DENIED,
        ERROR_LOGON_FAILURE,
        ERROR_INVALID_PASSWORD,
        ERROR_ACCOUNT_RESTRICTION,
        ERROR_SMB_GUEST_LOGON_BLOCKED,
        ERROR_BAD_USERNAME,
    ];
    let (pc, share) = share_of(path)?;
    enter(path);
    let why = std::fs::read_dir(format!(r"\\{pc}\{share}")).err()?;
    why.raw_os_error().is_some_and(|x| CLOSED.contains(&(x as u32))).then_some(pc)
}
/// How Windows keeps the name and the password for a PC.
fn called(pc: &str) -> Vec<u16> {
    wide(&format!("Furl Backup: {}", pc.to_lowercase()))
}
/// Goes into what a PC shares with this name and password. What Windows says if that doesn't work.
fn connect(pc: &str, share: &str, user: &[u16], password: &[u16]) -> Result<(), u32> {
    let mut remote = wide(&format!(r"\\{pc}\{share}"));
    let place = NETRESOURCEW { dwType: RESOURCETYPE_DISK, lpRemoteName: remote.as_mut_ptr(), ..Default::default() };
    let connect = || unsafe { WNetAddConnection2W(&place, password.as_ptr(), user.as_ptr(), CONNECT_TEMPORARY) };
    let mut error = connect();
    // Windows is there already with another name, or without one, and can't be both
    if error == ERROR_SESSION_CREDENTIAL_CONFLICT {
        unsafe { WNetCancelConnection2W(place.lpRemoteName, 0, 1) };
        error = connect();
    }
    if error == NO_ERROR { Ok(()) } else { Err(error) }
}
/// Before anything in this folder is read or written. Does nothing for folders on this PC, and for those of PCs that nobody has typed a password for. If it doesn't work, whoever opens the folder hears why.
pub fn enter(path: &Path) {
    let Some((pc, share)) = share_of(path) else { return };
    let mut kept = null_mut();
    if unsafe { CredReadW(called(&pc).as_ptr(), CRED_TYPE_GENERIC, 0, &mut kept) } == 0 {
        return;
    }
    unsafe {
        let (one, text) = (&*kept, |from: *const u16, length: usize| -> Vec<u16> {
            let text = if length == 0 { &[] } else { std::slice::from_raw_parts(from, length) };
            text.iter().copied().chain([0]).collect()
        });
        let user = text(one.UserName, (0..).take_while(|i| *one.UserName.add(*i) != 0).count());
        // it lies in there as it was written, two bytes for each
        let secret = text(one.CredentialBlob.cast(), one.CredentialBlobSize as usize / 2);
        _ = connect(&pc, &share, &user, &secret);
        CredFree(kept.cast());
    }
}
/// Tries the name and the password until Windows restarts. Returns what the PC is called. An error is in words for people.
pub fn visit(path: &Path, user: &str, password: &str) -> Result<String, String> {
    let (pc, share) = share_of(path).ok_or("This folder isn't on another PC.")?;
    connect(&pc, &share, &wide(user), &wide(password)).map_err(|error| match error {
        ERROR_LOGON_FAILURE | ERROR_INVALID_PASSWORD | ERROR_BAD_USERNAME => {
            format!("{pc} doesn't know this name, or the password is wrong.")
        }
        ERROR_ACCESS_DENIED => format!("{user} may not open this folder on {pc}."),
        error => format!("{pc} doesn't let Furl Backup in: {}", io::Error::from_raw_os_error(error as i32)),
    })?;
    Ok(pc)
}
/// The same, and if they are right Windows keeps them.
pub fn sign_in(path: &Path, user: &str, password: &str) -> Result<(), String> {
    let pc = visit(path, user, password)?;
    let (mut target, mut name) = (called(&pc), wide(user));
    // without the zero at the end
    let mut secret: Vec<u16> = password.encode_utf16().collect();
    let kept = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: target.as_mut_ptr(),
        CredentialBlobSize: size_of_val(&secret[..]) as u32,
        CredentialBlob: if secret.is_empty() { null_mut() } else { secret.as_mut_ptr().cast() },
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: name.as_mut_ptr(),
        ..Default::default()
    };
    if unsafe { CredWriteW(&kept, 0) } == 0 {
        return Err(format!("Windows didn't save the password: {}", io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_lies_on_another_pc() {
        for (path, expected) in [
            (r"\\NAS\Backups\2026", Some(("NAS", "Backups"))),
            (r"\\NAS\Backups", Some(("NAS", "Backups"))),
            (r"\\?\UNC\NAS\Backups\x", Some(("NAS", "Backups"))),
            (r"C:\Backups", None),
            (r"\\.\PhysicalDrive0", None),
            (r"\\?\C:\x", None),
            ("Backups", None),
        ] {
            let found = share_of(Path::new(path));
            assert_eq!(found.as_ref().map(|(a, b)| (&a[..], &b[..])), expected, "{path}");
        }
        assert_eq!(is_closed(Path::new(r"C:\Windows")), None);
        assert!(sign_in(Path::new(r"C:\Windows"), "a", "b").is_err());
        enter(Path::new(r"C:\Windows")); // nothing to do
    }
}
