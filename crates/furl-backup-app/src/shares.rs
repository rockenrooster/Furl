//! Folders that other PCs share. The service isn't the person who has opened the window, so these don't know it, however often that person has typed a password before. It needs a name and a password of its own for each PC.
//!
//! Windows keeps both for it, like those that people have saved themselves, and takes them by itself from then on. Nothing of that stands in the files of the service.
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
    let why = std::fs::read_dir(format!(r"\\{pc}\{share}")).err()?;
    why.raw_os_error().is_some_and(|x| CLOSED.contains(&(x as u32))).then_some(pc)
}
/// Tries the name and the password, and only if they are right Windows keeps them. An error is in words for people.
pub fn sign_in(path: &Path, user: &str, password: &str) -> Result<(), String> {
    let (pc, share) = share_of(path).ok_or("This folder isn't on another PC.")?;
    let (mut remote, name, secret) = (wide(&format!(r"\\{pc}\{share}")), wide(user), wide(password));
    let place = NETRESOURCEW { dwType: RESOURCETYPE_DISK, lpRemoteName: remote.as_mut_ptr(), ..Default::default() };
    let connect = || unsafe { WNetAddConnection2W(&place, secret.as_ptr(), name.as_ptr(), CONNECT_TEMPORARY) };
    let mut error = connect();
    // Windows is there already with another name, or without one, and can't be both
    if error == ERROR_SESSION_CREDENTIAL_CONFLICT {
        unsafe { WNetCancelConnection2W(place.lpRemoteName, 0, 1) };
        error = connect();
    }
    match error {
        NO_ERROR => {}
        ERROR_LOGON_FAILURE | ERROR_INVALID_PASSWORD | ERROR_BAD_USERNAME => {
            return Err(format!("{pc} doesn't know this name, or the password is wrong."));
        }
        ERROR_ACCESS_DENIED => return Err(format!("{user} may not open this folder on {pc}.")),
        error => {
            let why = io::Error::from_raw_os_error(error as i32);
            return Err(format!("{pc} doesn't let Furl Backup in: {why}"));
        }
    }
    let (mut target, mut name) = (wide(&pc), wide(user));
    // without the zero at the end
    let mut secret: Vec<u8> = password.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let kept = CREDENTIALW {
        Type: CRED_TYPE_DOMAIN_PASSWORD,
        TargetName: target.as_mut_ptr(),
        CredentialBlobSize: secret.len() as u32,
        CredentialBlob: if secret.is_empty() { null_mut() } else { secret.as_mut_ptr() },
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
    }
}
