//! Whole drives of this PC, for somebody who is going to erase one: what is on them, which ones must stay, and how to get one for oneself alone. Only `Taken::forget` changes anything on a drive.
//!
//! That Windows does not answer is never taken for a yes: if it does not say where a volume lies, nobody gets a drive.
//!
//! No test opens a real drive, not even to ask. `tools/restore-test.ps1` tries all of this in a virtual PC.
use core::ptr::null_mut;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_SHARE_READ, FILE_SHARE_WRITE, GetVolumeInformationW, OPEN_EXISTING, QueryDosDeviceW,
};
use windows_sys::Win32::System::Ioctl::{
    DISK_ATTRIBUTE_OFFLINE, DISK_ATTRIBUTE_READ_ONLY, DISK_GEOMETRY_EX, FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME,
    IOCTL_DISK_DELETE_DRIVE_LAYOUT, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_DISK_SET_DISK_ATTRIBUTES,
    IOCTL_DISK_UPDATE_PROPERTIES, IOCTL_STORAGE_QUERY_PROPERTY, SET_DISK_ATTRIBUTES, STORAGE_PROPERTY_QUERY,
};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows_sys::core::w;

use super::{
    File, error_of, last_code, last_error, name_for, name_of_volume, paths_of, places_of, volume_with, volumes,
};
use crate::base::heap::Roomy;
use crate::{Errc, Error, Result};

/// Its own name for Windows.
fn path_of(number: u32) -> PathBuf {
    format!(r"\\.\PhysicalDrive{number}").into()
}
fn open(path: &Path, access: u32) -> Result<File> {
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
    let handle = File::open_handle(&name_for(path), access, share, OPEN_EXISTING, 0).ok_or_else(|| last_error(path))?;
    Ok(File { handle: Ok(handle), path: path.to_path_buf(), together: OnceLock::new() })
}

/// What a drive says about itself.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Drive {
    pub number: u32,
    pub path: PathBuf,
    /// Who has made it, and what it is called. May be empty.
    pub model: String,
    pub size: u64,
    pub sector: u32,
    /// No other one of the same model has it, so nobody takes one for the other if they change places. May be empty.
    serial: String,
}
impl Drive {
    /// `Errc::NotFound` if there is none with this number. Nobody needs special rights to ask.
    pub fn with_number(number: u32) -> Result<Self> {
        let path = path_of(number);
        let drive = open(&path, 0)?;
        let mut shape = [DISK_GEOMETRY_EX::default()];
        if drive.control(IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &0u8, &mut shape).is_none() {
            return Err(last_error(&path)); // a card reader without a card, for example
        }
        // STORAGE_DEVICE_DESCRIPTOR: a head of numbers, some of which say where the texts begin
        let mut answer = [0u8; 1024];
        let _ = drive.control(IOCTL_STORAGE_QUERY_PROPERTY, &STORAGE_PROPERTY_QUERY::default(), &mut answer);
        let text = |place: usize| {
            let at = u32::from_le_bytes(answer[place..place + 4].try_into().unwrap()) as usize;
            let text = answer.get(at..).filter(|_| at != 0).unwrap_or_default();
            let end = text.iter().position(|b| *b == 0).unwrap_or(0);
            String::from_utf8_lossy(&text[..end]).trim().to_string()
        };
        let model = format!("{} {}", text(12), text(16)).trim().to_string();
        let (size, sector) = (shape[0].DiskSize as u64, shape[0].Geometry.BytesPerSector);
        Ok(Self { number, path, model, size, sector, serial: text(24) })
    }
    /// Fails if this process may not write to it. Nothing happens to the drive.
    pub fn may_be_written(&self) -> Result {
        open(&self.path, GENERIC_READ | GENERIC_WRITE).map(|_| ()).map_err(|e| match e.code {
            Errc::AccessDenied => {
                let why = "Windows only lets administrators write to a whole drive. Run Furl as administrator.";
                Error::new(Errc::AccessDenied, why, &self.path)
            }
            _ => e,
        })
    }
    /// Those that this PC has.
    pub fn all() -> Vec<Self> {
        /// There can be gaps, where some have gone.
        const MOST: u32 = 128;
        (0..MOST).filter_map(|n| Self::with_number(n).ok()).collect()
    }
}

/// A volume that lies on a drive.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct OnDrive {
    /// Where people see it, such as "D:\". May be nowhere.
    pub paths: Vec<String>,
    /// What they call it. May be empty.
    pub label: String,
    pub size: u64,
    /// Windows names it like that.
    name: String,
    /// It also lies on other drives.
    pub is_spread: bool,
}
/// All volumes of which something lies on this drive.
pub fn volumes_on(number: u32) -> Result<Vec<OnDrive>> {
    let mut found = Vec::new();
    for name in volumes()? {
        let places = places_of(&name)?;
        if places.iter().any(|p| p.disk == number) {
            let mut label = [0; 261];
            let asked = unsafe {
                let nothing = null_mut();
                let root = name_for(Path::new(&name));
                GetVolumeInformationW(root.as_ptr(), label.as_mut_ptr(), 260, nothing, nothing, nothing, null_mut(), 0)
            };
            let end = label.iter().position(|c| *c == 0).unwrap_or(0);
            found.add(OnDrive {
                paths: paths_of(&name)?,
                label: if asked != 0 { String::from_utf16_lossy(&label[..end]) } else { String::new() },
                size: places.iter().map(|p| p.size).sum(),
                is_spread: places.iter().any(|p| p.disk != number),
                name,
            });
        }
    }
    Ok(found)
}

/// The drives that a file or folder lies on. None if that is on another PC, for example.
pub fn drives_under(path: &Path) -> Result<Vec<u32>> {
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let Ok(name) = name_of_volume(&volume_with(&real)?) else { return Ok(Vec::new()) };
    Ok(places_of(&name)?.iter().map(|p| p.disk).collect())
}
/// Those that this Windows runs from: where it lies itself, and what the PC has started from. That can be two different ones.
pub fn drives_of_windows() -> Result<Vec<u32>> {
    let mut folder = [0; 300];
    let length = unsafe { GetSystemWindowsDirectoryW(folder.as_mut_ptr(), folder.len() as u32) } as usize;
    if length == 0 || length >= folder.len() {
        return Err(last_error(Path::new("")));
    }
    let mut all = drives_under(Path::new(&String::from_utf16_lossy(&folder[..length])))?;
    // "\Device\HarddiskVolume1". If nothing stands there, it has started from somewhere else, as a system for repairs does.
    let (mut system, mut size) = ([0u16; 300], 600);
    let (key, value) = (w!("SYSTEM\\Setup"), w!("SystemPartition"));
    let to = system.as_mut_ptr().cast();
    let asked = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key, value, RRF_RT_REG_SZ, null_mut(), to, &mut size) };
    if ![ERROR_SUCCESS, ERROR_FILE_NOT_FOUND].contains(&asked) {
        return Err(error_of(asked, Path::new("")));
    }
    if asked == ERROR_SUCCESS {
        for name in volumes()? {
            let bare: Vec<u16> =
                name.trim_start_matches(r"\\?\").trim_end_matches('\\').encode_utf16().chain([0]).collect();
            let mut device = [0u16; 300];
            if unsafe { QueryDosDeviceW(bare.as_ptr(), device.as_mut_ptr(), device.len() as u32) } == 0 {
                return Err(last_error(Path::new(&name)));
            }
            let text = |x: &[u16; 300]| String::from_utf16_lossy(&x[..x.iter().position(|c| *c == 0).unwrap_or(0)]);
            if text(&device).eq_ignore_ascii_case(&text(&system)) {
                all.extend(places_of(&name)?.iter().map(|p| p.disk));
            }
        }
    }
    Ok(all)
}

/// A drive that nobody else uses as long as this is there.
pub struct Taken {
    /// To write to, and to read from.
    pub drive: File,
    /// The volumes that were on it. They stay locked.
    _volumes: Vec<File>,
}
impl Taken {
    /// Fails if anybody has something open on it, and has not changed anything then.
    pub fn take(number: u32) -> Result<Self> {
        let path = path_of(number);
        let mut locked = Vec::new();
        for volume in volumes_on(number)? {
            let shown = volume.paths.first().cloned().unwrap_or_else(|| volume.name.clone());
            if volume.is_spread {
                let why =
                    "This drive belongs together with others, for example as a dynamic disk. Furl can't erase it.";
                return Err(Error::new(Errc::Unsupported, why, shown));
            }
            let bare = volume.name.trim_end_matches('\\');
            let file = open(Path::new(bare), GENERIC_READ | GENERIC_WRITE)
                .map_err(|e| Error { path: shown.clone().into(), ..e })?;
            // somebody who only looks at new files lets go of them after a moment
            let mut tries = 0;
            while file.control::<_, u8>(FSCTL_LOCK_VOLUME, &0u8, &mut []).is_none() {
                tries += 1;
                if tries == 20 {
                    if last_code() != ERROR_ACCESS_DENIED {
                        return Err(last_error(Path::new(&shown)));
                    }
                    let why = format!(
                        "Another program is using {shown}. Close everything that uses this drive, and try again."
                    );
                    return Err(Error::new(Errc::AccessDenied, why, shown));
                }
                std::thread::sleep(Duration::from_millis(150));
            }
            locked.add(file);
        }
        let drive = open(&path, GENERIC_READ | GENERIC_WRITE)?;
        // new ones may be switched off, and until the next start is enough
        let on = SET_DISK_ATTRIBUTES {
            Version: size_of::<SET_DISK_ATTRIBUTES>() as u32,
            AttributesMask: DISK_ATTRIBUTE_OFFLINE | DISK_ATTRIBUTE_READ_ONLY,
            ..Default::default()
        };
        let _ = drive.control::<_, u8>(IOCTL_DISK_SET_DISK_ATTRIBUTES, &on, &mut []);
        for volume in &locked {
            if volume.control::<_, u8>(FSCTL_DISMOUNT_VOLUME, &0u8, &mut []).is_none() {
                return Err(last_error(&volume.path));
            }
        }
        Ok(Self { drive, _volumes: locked })
    }
    /// Takes the partitions off the drive, and with them their letters. Whoever writes over them while they have a letter makes Windows ask people whether it should format them.
    pub fn forget(&self) {
        // if that doesn't work, they go as soon as their table is overwritten
        let _ = self.drive.control::<_, u8>(IOCTL_DISK_DELETE_DRIVE_LAYOUT, &0u8, &mut []);
        self.look_again();
    }
    /// Windows looks once more which partitions there are.
    pub fn look_again(&self) {
        let _ = self.drive.control::<_, u8>(IOCTL_DISK_UPDATE_PROPERTIES, &0u8, &mut []);
    }
}
