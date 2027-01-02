//! The installer (installer\Furl.iss) as seen from the program.
use std::fs::File;
use std::io::Read;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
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
pub const WITH_WINDOW: &str = "/SILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS";
/// The same, and Furl Backup comes along. Everything else stays as it was chosen in Setup: with /TASKS or /MERGETASKS, Setup would take the boxes as they are in a new installation.
pub const WITH_BACKUP: &str = "/SILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS /ADDBACKUP";
/// For a service. Nobody sees anything, and no window opens afterwards.
pub const WITHOUT_WINDOW: &str = "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS";

fn own_folder() -> PathBuf {
    own_path().parent().map(PathBuf::from).unwrap_or_default()
}
/// Where the installer has put Furl, if it is installed.
pub fn installed_folder() -> Option<PathBuf> {
    registry_text(HKEY_LOCAL_MACHINE, &HSTRING::from(ENTRY), "InstallLocation").map(PathBuf::from)
}
/// Whether this program is where the installer has put it. Furl Backup has a folder of its own if Furl lies where everybody can change it.
pub fn is_installed_copy() -> bool {
    let (own, programs) = (own_folder(), std::env::var_os("ProgramFiles").map(PathBuf::from));
    let of_backup = programs.map(|x| x.join("Furl Backup"));
    installed_folder().is_some_and(|place| same_place(&place, &own) || of_backup.is_some_and(|x| same_place(&x, &own)))
}

/// The program of Furl Backup, if it's installed. Its service says where that is.
pub fn backup_program() -> Option<PathBuf> {
    let line = registry_text(
        HKEY_LOCAL_MACHINE,
        &HSTRING::from("SYSTEM\\CurrentControlSet\\Services\\FurlBackup"),
        "ImagePath",
    )?;
    // "C:\...\FurlBackup.exe" --service
    Some(PathBuf::from(line.strip_prefix('"')?.split('"').next()?)).filter(|x| x.is_file())
}

/// Checks size and SHA-256 once more, while nobody can change the file any more, and starts it. One sentence when that does
/// not work. The installer starts the same file again when Windows has asked for administrator rights, and until then it
/// has to stay what it is: so whoever calls keeps it open as long as the process runs.
pub fn start_installer(file: &Path, size: u64, sha256: &str, how: &str) -> Result<(Child, File), String> {
    if !running(&installed_folder().unwrap_or_else(own_folder).join("furl.exe")).is_empty() {
        // the installer would end it in the middle of its work
        return Err(t!("The furl command is still running. Try again when it finishes.").into());
    }
    // As long as this is open nobody can write to the file or put another one in its place.
    let opened = File::options().read(true).share_mode(FILE_SHARE_READ.0).open(file);
    let mut held = opened.map_err(|_| t!("Furl couldn't open the installer. Download it again."))?;
    let (mut sha, mut got, mut buffer) = (Sha256::new(), 0, vec![0; 1 << 20]);
    while let Ok(n @ 1..) = held.read(&mut buffer) {
        sha.add(&buffer[..n]);
        got += n as u64;
    }
    if got != size || sha.finish() != sha256 {
        return Err(t!("Furl couldn't verify the installer. Download it again.").into());
    }
    match Command::new(file).raw_arg(how).spawn() {
        Ok(process) => Ok((process, held)),
        // of Windows: a rule of whoever looks after this PC
        Err(e) if e.raw_os_error() == Some(1260) => {
            Err(t!("A policy on this PC doesn't allow the installer to start. Ask whoever looks after this PC.").into())
        }
        Err(_) => Err(t!("Windows did not allow the installer to start.").into()),
    }
}
