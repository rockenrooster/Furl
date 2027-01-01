//! Folders with backups, which nobody may change but the system and administrators. On a second drive, Windows lets everybody change everything, unless somebody says otherwise. Then whoever has a program run in
//! the name of anybody on this PC could delete all backups, or read the files of everybody in them.
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, Prefix};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::*;

/// The drive knows who may do what (FILE_PERSISTENT_ACLS).
const KNOWS_RIGHTS: u32 = 8;

/// Who may do what, in Windows' own words (SDDL).
pub struct Rights(PSECURITY_DESCRIPTOR);
impl Rights {
    pub fn new(text: &str) -> io::Result<Self> {
        let (text, mut made): (Vec<u16>, _) = (text.encode_utf16().chain([0]).collect(), null_mut());
        let (revision, none) = (SDDL_REVISION_1, null_mut());
        let done =
            unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(text.as_ptr(), revision, &mut made, none) };
        if done == 0 { Err(io::Error::last_os_error()) } else { Ok(Self(made)) }
    }
    pub fn as_ptr(&self) -> PSECURITY_DESCRIPTOR {
        self.0
    }
    fn owner(&self) -> PSID {
        let (mut owner, mut is_default) = (null_mut(), 0);
        unsafe { GetSecurityDescriptorOwner(self.0, &mut owner, &mut is_default) };
        owner
    }
    fn list(&self) -> *mut ACL {
        let (mut is_there, mut list, mut is_default) = (0, null_mut(), 0);
        unsafe { GetSecurityDescriptorDacl(self.0, &mut is_there, &mut list, &mut is_default) };
        list
    }
}
impl Drop for Rights {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

/// Makes this folder one that only the system and administrators can change, and with it all that comes into it. An error if it is a link: what that leads to is somebody else's.
///
/// `readers`, `writers`: accounts that may do that as well (SID, "S-1-5-..."). Whoever has set a backup up wants to open it without asking Windows for more rights each time.
///
/// Drives that know no rights (FAT, exFAT) stay as they are, and so do folders on other PCs: who gets in there is up to these.
pub fn lock_up(folder: &Path, readers: &[&str], writers: &[&str]) -> io::Result<()> {
    std::fs::create_dir_all(folder)?;
    if !knows_rights(folder)? {
        return Ok(());
    }
    let mut text = String::from("O:BAD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)");
    for (all, rights) in [(readers, "FRFX"), (writers, "FRFWFXSD")] {
        for who in all.iter().filter(|x| is_account(x)) {
            text += &format!("(A;OICI;{rights};;;{who})");
        }
    }
    let rights = Rights::new(&text)?;
    // opened as what it is: between a look at it and the change somebody could put a link in its place
    let there = std::fs::OpenOptions::new()
        .access_mode(READ_CONTROL | WRITE_DAC | WRITE_OWNER | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(folder)?;
    let kind = there.metadata()?;
    if kind.file_type().is_symlink() || !kind.is_dir() || is_reparse_point(&kind) {
        let why = format!(
            "{} is a link, so no backups are made there. Choose the folder that it leads to.",
            folder.display()
        );
        return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
    }
    let what = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
    let (owner, list, none) = (rights.owner(), rights.list(), null_mut());
    match unsafe { SetSecurityInfo(there.as_raw_handle(), SE_FILE_OBJECT, what, owner, none, list, none.cast()) } {
        NO_ERROR => Ok(()),
        error => Err(io::Error::from_raw_os_error(error as i32)),
    }
}
fn is_reparse_point(kind: &std::fs::Metadata) -> bool {
    std::os::windows::fs::MetadataExt::file_attributes(kind) & FILE_ATTRIBUTE_REPARSE_POINT != 0
}
/// It becomes part of a rule, so nothing else may be in there.
fn is_account(text: &str) -> bool {
    text.strip_prefix("S-1-").is_some_and(|x| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
}
fn knows_rights(folder: &Path) -> io::Result<bool> {
    let is_elsewhere = matches!(
        folder.components().next(),
        Some(Component::Prefix(x)) if matches!(x.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..))
    );
    if is_elsewhere {
        return Ok(false);
    }
    let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let (mut root, mut flags, none) = (vec![0u16; path.len().max(MAX_PATH as usize)], 0, null_mut());
    let known = unsafe {
        GetVolumePathNameW(path.as_ptr(), root.as_mut_ptr(), root.len() as u32) != 0
            && GetVolumeInformationW(root.as_ptr(), none, 0, null_mut(), null_mut(), &mut flags, none, 0) != 0
    };
    if known { Ok(flags & KNOWS_RIGHTS != 0) } else { Err(io::Error::last_os_error()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What it takes to change the owner only the service has, so the rest is tried in `tools/backup-test.ps1`.
    #[test]
    fn what_can_be_a_rule() {
        assert!(is_account("S-1-5-21-1-2-3-1001"));
        for text in ["", "S-1-", "BA", "S-1-5-21)(A;;FA;;;WD", "S-1-5 ", "s-1-5-1"] {
            assert!(!is_account(text), "{text}");
        }
        let rights = Rights::new("O:BAD:PAI(A;OICI;FA;;;SY)(A;OICI;FRFX;;;S-1-5-21-1-2-3-1001)").unwrap();
        assert!(!rights.owner().is_null() && !rights.list().is_null());
        assert!(Rights::new("nonsense").is_err());
    }
    #[test]
    fn where_there_are_rights() {
        assert!(knows_rights(Path::new(r"C:\Windows")).unwrap());
        assert!(!knows_rights(Path::new(r"\\NAS\Backups")).unwrap());
    }
}
