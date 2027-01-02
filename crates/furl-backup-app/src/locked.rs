//! Folders with backups, which nobody may change but the system and administrators. On a second drive, Windows lets everybody change everything, unless somebody says otherwise. Then whoever has a program run in
//! the name of anybody on this PC could delete all backups, or read the files of everybody in them.
use std::fs::File;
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
/// Whoever has made a folder can change its rights for as long as he has it open, whatever these are by then. So one that is there already has to belong to an administrator, or to one of the `readers`.
///
/// `anew`: also if it has been locked before. Otherwise what administrators have changed about it since then stays.
///
/// Returns the folder: as long as that is open, nobody can move it away, or one that it lies in, and put another one in its place. None if nothing was locked: drives that know no rights (FAT, exFAT) stay as they are, and so do
/// folders on other PCs, as who gets in there is up to these.
pub fn lock_up(folder: &Path, readers: &[&str], writers: &[&str], anew: bool) -> io::Result<Option<File>> {
    if let Some(above) = folder.parent() {
        std::fs::create_dir_all(above)?;
    }
    if !knows_rights(folder)? {
        return std::fs::create_dir_all(folder).map(|()| None);
    }
    let mut text = String::from("O:BAD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)");
    for (all, rights) in [(readers, "FRFX"), (writers, "FRFWFXSD")] {
        for who in all.iter().filter(|x| is_account(x)) {
            text += &format!("(A;OICI;{rights};;;{who})");
        }
    }
    let rights = Rights::new(&text)?;
    make(folder, &rights)?;
    // opened as what it is: between a look at it and the change somebody could put a link in its place
    let open = |access| {
        let mut how = std::fs::OpenOptions::new();
        how.access_mode(access).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        how.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).open(folder)
    };
    let there = open(READ_CONTROL | FILE_READ_ATTRIBUTES)?;
    let refused = |why: &str| Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} {why}", folder.display())));
    let kind = there.metadata()?;
    if kind.file_type().is_symlink() || !kind.is_dir() || is_reparse_point(&kind) {
        return refused("is a link, so Furl Backup doesn't use it. Choose the folder that it leads to.");
    }
    let (is_ours, is_locked) = whose(&there, readers)?;
    if !is_ours {
        return refused(
            "wasn't made by an administrator, so Furl Backup doesn't use it. Rename this folder, then try again. If there are backups in it, first make a new folder with the old name and copy them into that one.",
        );
    }
    if is_locked && !anew {
        return Ok(Some(there));
    }
    let what = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
    let (owner, list, none) = (rights.owner(), rights.list(), null_mut());
    // still the same one, as the first one is open
    let to_change = open(READ_CONTROL | WRITE_DAC | WRITE_OWNER)?;
    match unsafe { SetSecurityInfo(to_change.as_raw_handle(), SE_FILE_OBJECT, what, owner, none, list, none.cast()) } {
        NO_ERROR => Ok(Some(there)),
        error => Err(io::Error::from_raw_os_error(error as i32)),
    }
}
/// Why an archive isn't added to, see `is_ours`.
pub const PUT_THERE: &str = "Somebody without administrator rights has put this archive there and could read new backups in it, so nothing was added. If you trust this archive, put a copy of your own in its place.";
/// The same for a single file in a folder that is locked now: whoever has put it there before can give himself all rights to it whenever he wants. `accounts`: whose files are fine as well (SID). Never a link.
pub fn is_ours(file: &Path, accounts: &[&str]) -> io::Result<bool> {
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    let access = READ_CONTROL | FILE_READ_ATTRIBUTES;
    let there = std::fs::OpenOptions::new().access_mode(access).custom_flags(flags).open(file)?;
    Ok(!there.metadata()?.file_type().is_symlink() && whose(&there, accounts)?.0)
}
/// Whether `lock_up` would take something away from somebody: other files are in this folder, and people can still change them. A folder that is locked already stays as it is, whatever an administrator has put in there.
pub fn would_lock_others(folder: &Path) -> bool {
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    let there = || std::fs::OpenOptions::new().access_mode(READ_CONTROL).custom_flags(flags).open(folder);
    let is_open = || Ok::<_, io::Error>(knows_rights(folder)? && !whose(&there()?, &[])?.1);
    // whoever can't look hears why as soon as he tries to lock it
    has_other_files(folder) && is_open().unwrap_or(false)
}
/// Anything but archives, and what is left of one that broke off.
fn has_other_files(folder: &Path) -> bool {
    // Windows makes these by itself, and nobody sees them
    const OF_WINDOWS: [&str; 2] = ["desktop.ini", "thumbs.db"];
    std::fs::read_dir(folder).into_iter().flatten().flatten().any(|x| {
        let name = x.file_name().to_string_lossy().to_lowercase();
        let is_ours = name.ends_with(".furl") || name.contains(".furl.") && name.ends_with(".tmp");
        let is_file = x.file_type().is_ok_and(|x| x.is_file());
        !is_file || !(is_ours || OF_WINDOWS.contains(&&name[..]))
    })
}
/// What somebody has put into a folder before it was locked stays his, and he can go on changing it.
pub fn are_all_ours(folder: &Path) -> io::Result<bool> {
    for entry in std::fs::read_dir(folder)? {
        let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
        let there = std::fs::OpenOptions::new().access_mode(READ_CONTROL).custom_flags(flags).open(entry?.path())?;
        if !whose(&there, &[])?.0 {
            return Ok(false);
        }
    }
    Ok(true)
}
/// Whether nobody without the rights of an administrator can put another program in the place of one that lies in this folder: what Windows starts as a service from there can do everything. That goes for the folder, for all that is in it,
/// and for every folder above it, as somebody could move that away.
pub fn is_safe_for_programs(folder: &Path) -> io::Result<bool> {
    const WRITE: u32 = CHANGE | FILE_WRITE_DATA | FILE_APPEND_DATA; // for a folder: new files and folders in it
    for entry in std::fs::read_dir(folder)? {
        if !is_only_for_administrators(&entry?.path(), WRITE)? {
            return Ok(false);
        }
    }
    // also where a link leads on the way
    for folder in [folder, &folder.canonicalize()?] {
        if !knows_rights(folder)? || !is_only_for_administrators(folder, WRITE)? {
            return Ok(false);
        }
        if !stays_in_place(folder)? {
            return Ok(false);
        }
    }
    Ok(true)
}
const CHANGE: u32 = DELETE | WRITE_DAC | WRITE_OWNER | GENERIC_ALL | GENERIC_WRITE | FILE_DELETE_CHILD;
/// Whether only administrators can change the folders above it, or somebody could move one of these away.
fn stays_in_place(path: &Path) -> io::Result<bool> {
    for above in path.ancestors().skip(1) {
        // anybody may make a folder in C:\, and that changes nothing that is there
        if !is_only_for_administrators(above, CHANGE)? {
            return Ok(false);
        }
    }
    Ok(true)
}
/// The same for a single file: nobody else can change it, or put another one in its place.
pub fn is_safe_file(file: &Path) -> io::Result<bool> {
    if !knows_rights(file)? || !is_only_for_administrators(file, CHANGE | FILE_WRITE_DATA | FILE_APPEND_DATA)? {
        return Ok(false);
    }
    stays_in_place(&file.canonicalize()?)
}
/// Whether everybody else has none of these rights.
fn is_only_for_administrators(path: &Path, rights: u32) -> io::Result<bool> {
    // the installer of Windows: most of Windows belongs to it
    const INSTALLER: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
    const ALLOWED: u32 = 0;
    const ALLOWED_IF: u32 = 9;
    const DENIED: [u32; 2] = [1, 10];
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    let there = std::fs::OpenOptions::new().access_mode(READ_CONTROL).custom_flags(flags).open(path)?;
    let (mut owner, mut list, mut all, none) = (null_mut(), null_mut(), null_mut(), null_mut());
    let is_one = |who: PSID| unsafe {
        let known = [WinBuiltinAdministratorsSid, WinLocalSystemSid];
        known.iter().any(|x| IsWellKnownSid(who, *x) != 0) || name_of(who).is_some_and(|x| x == INSTALLER)
    };
    unsafe {
        let (handle, what) = (there.as_raw_handle(), OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION);
        let error = GetSecurityInfo(handle, SE_FILE_OBJECT, what, &mut owner, none, &mut list, null_mut(), &mut all);
        if error != NO_ERROR {
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        // without any list everybody may do everything
        let mut is = is_one(owner) && !list.is_null();
        for i in 0..if is { u32::from((*list).AceCount) } else { 0 } {
            let mut rule = null_mut();
            is &= GetAce(list, i, &mut rule) != 0;
            if !is {
                break;
            }
            let rule = rule.cast::<ACCESS_ALLOWED_ACE>();
            let (kind, how) = (u32::from((*rule).Header.AceType), u32::from((*rule).Header.AceFlags));
            // some only go for what comes into the folder later
            if how & INHERIT_ONLY_ACE != 0 || DENIED.contains(&kind) {
                continue;
            }
            is &= match kind {
                ALLOWED | ALLOWED_IF => (*rule).Mask & rights == 0 || is_one((&raw mut (*rule).SidStart).cast()),
                _ => false, // nobody knows
            };
        }
        LocalFree(all);
        Ok(is)
    }
}
/// "S-1-5-..."
unsafe fn name_of(who: PSID) -> Option<String> {
    let mut text = null_mut();
    unsafe {
        if ConvertSidToStringSidW(who, &mut text) == 0 {
            return None;
        }
        let length = (0..).take_while(|i| *text.add(*i) != 0).count();
        let name = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
        LocalFree(text.cast());
        Some(name)
    }
}
/// With these rights from the first moment on, or somebody could open it before it has them.
fn make(folder: &Path, rights: &Rights) -> io::Result<()> {
    let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let who = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: rights.as_ptr(),
        bInheritHandle: 0,
    };
    if unsafe { CreateDirectoryW(path.as_ptr(), &who) } != 0 {
        return Ok(());
    }
    let why = io::Error::last_os_error();
    if why.kind() == io::ErrorKind::AlreadyExists { Ok(()) } else { Err(why) }
}
/// Whether the system, an administrator or one of these accounts has made it, and whether `lock_up` has been here: what comes from a copy, or from the folder above, has no rights of its own.
fn whose(there: &File, accounts: &[&str]) -> io::Result<(bool, bool)> {
    let (mut owner, mut all, none) = (null_mut(), null_mut(), null_mut());
    let (mut control, mut revision) = (0, 0);
    unsafe {
        let (handle, what) = (there.as_raw_handle(), OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION);
        let error = GetSecurityInfo(handle, SE_FILE_OBJECT, what, &mut owner, none, null_mut(), null_mut(), &mut all);
        if error != NO_ERROR {
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        let mut is = [WinBuiltinAdministratorsSid, WinLocalSystemSid].iter().any(|x| IsWellKnownSid(owner, *x) != 0);
        let has_own =
            GetSecurityDescriptorControl(all, &mut control, &mut revision) != 0 && control & SE_DACL_PROTECTED != 0;
        let is_locked = is && has_own;
        is = is || name_of(owner).is_some_and(|name| accounts.contains(&&name[..]));
        LocalFree(all);
        Ok((is, is_locked))
    }
}
fn is_reparse_point(kind: &std::fs::Metadata) -> bool {
    std::os::windows::fs::MetadataExt::file_attributes(kind) & FILE_ATTRIBUTE_REPARSE_POINT != 0
}
/// It becomes part of a rule, so nothing else may be in there.
fn is_account(text: &str) -> bool {
    text.strip_prefix("S-1-").is_some_and(|x| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
}
/// Whether the file system there knows who may do what.
pub fn knows_rights(folder: &Path) -> io::Result<bool> {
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
    use std::path::PathBuf;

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
    /// Whoever has made a folder can change its rights for as long as he has it open, whatever these are by then. So nobody uses one that somebody without rights has made.
    #[test]
    fn a_folder_that_somebody_has_made_first() {
        let room = std::env::temp_dir().join(format!("furl-backup-locked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&room);
        std::fs::create_dir_all(room.join("PC")).unwrap();
        let open = |path: &Path| {
            let mut how = std::fs::OpenOptions::new();
            how.access_mode(READ_CONTROL).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(path).unwrap()
        };
        assert!(whose(&open(Path::new(&std::env::var_os("ProgramData").unwrap())), &[]).unwrap().0);
        // the installer of Windows has made this one, and it is no administrator
        let windows = open(Path::new(&std::env::var_os("SystemRoot").unwrap()));
        assert_eq!(whose(&windows, &["S-1-5-21-1-2-3-1001"]).unwrap(), (false, false));
        let its = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
        assert_eq!(
            whose(&windows, &[its]).unwrap(),
            (true, false),
            "but he who has set up the backup may have made it"
        );
        // whoever runs this with the rights of an administrator has made one of theirs
        if !whose(&open(&room.join("PC")), &[]).unwrap().0 {
            let why = lock_up(&room.join("PC"), &[], &[], true).unwrap_err().to_string();
            assert!(why.contains("made by an administrator"), "{why}");
            // the backups that somebody wants to continue may be in there
            assert!(!why.contains("delete") && why.contains("copy them"), "{why}");
        }
        assert_eq!(are_all_ours(&room).unwrap(), whose(&open(&room.join("PC")), &[]).unwrap().0);
        std::fs::remove_dir_all(room.join("PC")).unwrap();
        assert!(are_all_ours(&room).unwrap(), "nothing is in there");
        std::fs::remove_dir_all(&room).unwrap();
    }
    /// Nobody can change his photos any more if the folder is locked that a backup lies in as well.
    #[test]
    fn a_folder_with_other_files_in_it() {
        let room = std::env::temp_dir().join(format!("furl-backup-others-{}", std::process::id()));
        std::fs::create_dir_all(&room).unwrap();
        assert!(!would_lock_others(&room) && !would_lock_others(&room.join("none")));
        for name in ["Daily.furl", "Other.FURL", "New.furl.12-34-1.tmp", "desktop.ini"] {
            std::fs::write(room.join(name), "x").unwrap();
        }
        assert!(!would_lock_others(&room), "only backups");
        for name in ["photo.jpg", "a.tmp", "Daily.furl.txt"] {
            std::fs::write(room.join(name), "x").unwrap();
            assert!(would_lock_others(&room), "{name}");
            std::fs::remove_file(room.join(name)).unwrap();
        }
        std::fs::create_dir(room.join("Folder.furl")).unwrap();
        assert!(would_lock_others(&room), "a folder is no archive, whatever it's called");
        std::fs::remove_dir_all(&room).unwrap();
    }
    /// The installer of Windows is an account like any other here.
    #[test]
    fn a_file_that_somebody_has_put_there() {
        let of_windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\ntdll.dll");
        let its = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
        assert!(!is_ours(&of_windows, &["S-1-5-21-1-2-3-1001"]).unwrap() && is_ours(&of_windows, &[its]).unwrap());
        assert!(is_ours(Path::new(r"C:\no such file"), &[]).is_err());
    }
    #[test]
    fn where_a_program_can_lie() {
        let of_windows = |name: &str| PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(name);
        assert!(is_safe_for_programs(&of_windows("Cursors")).unwrap());
        // everybody can put files in there
        let folder = PathBuf::from(std::env::var_os("ProgramData").unwrap());
        assert!(!is_only_for_administrators(&folder, FILE_WRITE_DATA).unwrap());
        assert!(is_only_for_administrators(&folder, FILE_DELETE_CHILD | DELETE).unwrap());
        let drive = of_windows("").ancestors().last().unwrap().to_path_buf();
        assert!(is_only_for_administrators(&drive, FILE_DELETE_CHILD | DELETE | WRITE_DAC).unwrap());
        // and whoever runs this can do everything in his own folder
        let own = std::env::temp_dir().join(format!("furl-backup-program-{}", std::process::id()));
        std::fs::create_dir_all(&own).unwrap();
        assert!(!is_safe_for_programs(&own).unwrap());
        // the same for a single file
        assert!(is_safe_file(&of_windows(r"System32\ntdll.dll")).unwrap());
        std::fs::write(own.join("Winre.wim"), "anything").unwrap();
        assert!(!stays_in_place(&own.join("Winre.wim")).unwrap() && stays_in_place(&of_windows("System32")).unwrap());
        assert!(!is_safe_file(&own.join("Winre.wim")).unwrap() && is_safe_file(&own.join("nothing")).is_err());
        std::fs::remove_dir_all(&own).unwrap();
        assert!(is_safe_for_programs(Path::new(r"C:\no such folder")).is_err());
    }
    #[test]
    fn where_there_are_rights() {
        assert!(knows_rights(Path::new(r"C:\Windows")).unwrap());
        assert!(!knows_rights(Path::new(r"\\NAS\Backups")).unwrap());
    }
}
