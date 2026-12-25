//! The installer (installer\Furl.iss) as seen from the program.
use std::fs::File;
use std::io::Read;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_SHARE_READ, GetFileAttributesW, GetFinalPathNameByHandleW,
    INVALID_FILE_ATTRIBUTES, VOLUME_NAME_DOS,
};
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows::core::HSTRING;

use super::trust::Sha256;
use crate::shell::platform::{own_path, registry_text};
use crate::shell::processes::{running, same_place};

/// Where Windows lists it, by the AppId in installer\Furl.iss. Never to be changed: another one would install a second copy
/// beside the first.
pub const ENTRY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{E6A8C772-4A80-4EC4-AA5F-BCE8049E0667}_is1";
/// It asks nothing and only shows how far it is, so that the moment between closing and opening is not a blank.
const ARGUMENTS: &str = "/SILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS";

fn own_folder() -> PathBuf {
    own_path().parent().map(PathBuf::from).unwrap_or_default()
}
/// Whether this program is where the installer has put it.
pub fn is_installed_copy() -> bool {
    let place = registry_text(HKEY_LOCAL_MACHINE, &HSTRING::from(ENTRY), "InstallLocation");
    place.is_some_and(|place| same_place(Path::new(&place), &own_folder()))
}

/// Checks size and SHA-256 once more, while nobody can change the file any more, and starts it. One sentence when that does
/// not work. The installer starts the same file again when Windows has asked for administrator rights, and until then it
/// has to stay what it is: so whoever calls keeps it open as long as the process runs.
pub fn start_installer(file: &Path, size: u64, sha256: &str) -> Result<(Child, File), String> {
    if !running(&own_folder().join("furl.exe")).is_empty() {
        // the installer would end it in the middle of its work
        return Err("The furl command is still working. Try again when it is done.".into());
    }
    let attrs = unsafe { GetFileAttributesW(&HSTRING::from(file)) };
    if attrs == INVALID_FILE_ATTRIBUTES || attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err("The installer is not there any more. Download it again.".into());
    }
    // As long as this is open nobody can write to the file or put another one in its place.
    let opened = File::options().read(true).share_mode(FILE_SHARE_READ.0).open(file);
    let mut held = opened.map_err(|_| "The installer is not there any more. Download it again.")?;
    let mut resolved = vec![0u16; 1024];
    let len = unsafe {
        GetFinalPathNameByHandleW(HANDLE(held.as_raw_handle()), &mut resolved, VOLUME_NAME_DOS)
    } as usize;
    if len == 0 || len >= resolved.len() {
        return Err("The installer could not be verified. Download it again.".into());
    }
    let final_text = String::from_utf16_lossy(&resolved[..len]);
    let final_clean = final_text.strip_prefix(r"\\?\").unwrap_or(&final_text);
    if !same_place(Path::new(final_clean), file) {
        return Err("The installer could not be verified. Download it again.".into());
    }
    let (mut sha, mut got, mut buffer) = (Sha256::new(), 0, vec![0; 1 << 20]);
    while let Ok(n @ 1..) = held.read(&mut buffer) {
        sha.add(&buffer[..n]);
        got += n as u64;
    }
    if got != size || sha.finish() != sha256 {
        return Err("The installer is not what it should be. Download it again.".into());
    }
    match Command::new(final_clean).raw_arg(ARGUMENTS).spawn() {
        Ok(process) => Ok((process, held)),
        Err(_) => Err("Windows did not allow the installer to start.".into()),
    }
}
