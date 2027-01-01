//! Whole drives of this PC, for somebody who is going to erase one: what is on them, which ones must stay, and how to get one for oneself alone. Only `Taken::forget` changes anything on a drive.
//!
//! That Windows does not answer is never taken for a yes: if it does not say where a volume lies, nobody gets a drive.
//!
//! No test opens a real drive, not even to ask. `tools/restore-test.ps1` tries all of this in a virtual PC.
use core::ptr::null_mut;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ, FILE_SHARE_WRITE, GetVolumeInformationW, OPEN_EXISTING,
    QueryDosDeviceW, VOLUME_NAME_DOS, VOLUME_NAME_GUID,
};
use windows_sys::Win32::System::Ioctl::{
    DISK_ATTRIBUTE_OFFLINE, DISK_ATTRIBUTE_READ_ONLY, DISK_GEOMETRY_EX, FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME,
    IOCTL_DISK_DELETE_DRIVE_LAYOUT, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_DISK_SET_DISK_ATTRIBUTES,
    IOCTL_DISK_UPDATE_PROPERTIES, IOCTL_STORAGE_QUERY_PROPERTY, SET_DISK_ATTRIBUTES, STORAGE_PROPERTY_QUERY,
};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows_sys::core::w;

use super::mapping::run_by_microsoft;
use super::{
    File, error_of, final_path_as, last_code, last_error, name_for, name_of_volume, paths_of, places_of, volume_with,
    volumes,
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

// kinds of connections
const NOT_SAID: u8 = 0;
const USB: u8 = 7;
const ISCSI: u8 = 9;
const VIRTUAL: u8 = 14;
const IN_A_FILE: u8 = 15;
const POOL: u8 = 16;
const NVME_OVER_NETWORK: u8 = 20;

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
    pub serial: String,
    /// How it is connected, as Windows counts that (STORAGE_BUS_TYPE).
    bus: u8,
}
impl Drive {
    pub fn is_usb(&self) -> bool {
        self.bus == USB
    }
    /// How it is connected, in a word.
    pub fn connection(&self) -> &'static str {
        match self.bus {
            1 => "SCSI",
            2 | 3 => "ATA",
            USB => "USB",
            8 => "RAID",
            ISCSI => "iSCSI",
            10 => "SAS",
            11 => "SATA",
            12 | 13 => "memory card",
            VIRTUAL | IN_A_FILE => "virtual",
            POOL => "storage pool",
            17 => "NVMe",
            NVME_OVER_NETWORK => "NVMe over a network",
            _ => "unknown connection",
        }
    }
    /// Something that behaves like a drive, but lies on others: a virtual disk, a storage pool, or what a program makes up.
    pub fn is_made_up(&self) -> bool {
        matches!(self.bus, VIRTUAL | IN_A_FILE | POOL)
    }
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
        Ok(Self { number, path, model, size, sector, serial: text(24), bus: answer[28] })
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

/// Where a file or folder lies.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Whereabouts {
    /// The drives that Windows names.
    pub drives: Vec<u32>,
    /// It lies on these and on no others, or on another PC. Otherwise any drive of this PC can have a part of it.
    pub is_certain: bool,
}
/// Windows names the drive that a volume says it is on. That can be one that somebody makes up, and then what is on it lies on others: pools, virtual disks in files. Or the path leads to a server, which can be this PC.
pub fn whereabouts(path: &Path) -> Result<Whereabouts> {
    let (volume, is_ordinary) = match lies_in(path) {
        LiesIn::Volume { name, is_ordinary } => (name, is_ordinary),
        LiesIn::Server(name) => {
            return Ok(Whereabouts { drives: Vec::new(), is_certain: !may_be_this_pc(&name) });
        }
        // what there is to know, in case that it is right
        LiesIn::Unknown => {
            return Ok(Whereabouts { drives: drives_under(path).unwrap_or_default(), is_certain: false });
        }
    };
    let Ok(places) = places_of(&volume) else { return Ok(Whereabouts::default()) };
    let drives: Vec<u32> = places.iter().map(|p| p.disk).collect();
    let buses: Vec<u8> = drives.iter().map(|n| Drive::with_number(*n).map_or(NOT_SAID, |d| d.bus)).collect();
    Ok(Whereabouts { drives, is_certain: is_ordinary && are_drives(&buses) })
}
/// Whether all of these are connections of drives that one can touch, and there is one at all.
fn are_drives(buses: &[u8]) -> bool {
    const OTHERS: [u8; 6] = [NOT_SAID, ISCSI, VIRTUAL, IN_A_FILE, POOL, NVME_OVER_NETWORK];
    !buses.is_empty() && !buses.iter().any(|bus| OTHERS.contains(bus))
}
#[derive(PartialEq, Eq, Debug)]
enum LiesIn {
    /// Windows names it like that. `is_ordinary`: its file system is one that Windows brings along.
    Volume {
        name: String,
        is_ordinary: bool,
    },
    Server(String),
    Unknown,
}
/// Wherever links, mounted folders and letters for folders or for other PCs lead. Nothing is read.
fn lies_in(path: &Path) -> LiesIn {
    let h = File::open_handle(&name_for(path), 0, File::ALL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS);
    let Some(h) = h else { return LiesIn::Unknown };
    let called = |how: u32| final_path_as(h.as_raw_handle(), how).map(|x| x.to_string_lossy().into_owned());
    if let Some(name) = called(VOLUME_NAME_GUID).as_deref().and_then(volume_in) {
        return LiesIn::Volume { name: name.into(), is_ordinary: run_by_microsoft(h.as_raw_handle()) };
    }
    called(VOLUME_NAME_DOS).as_deref().and_then(server_in).map_or(LiesIn::Unknown, |x| LiesIn::Server(x.into()))
}
/// "\\?\Volume{...}\" of what lies on it.
fn volume_in(path: &str) -> Option<&str> {
    path.starts_with(r"\\?\Volume{").then(|| path.find(r"}\").map(|end| &path[..end + 2]))?
}
/// "nas" of "\\?\UNC\nas\backups\pc.furl". Behind an @ some have how to connect with it.
fn server_in(path: &str) -> Option<&str> {
    const BEFORE: &str = r"\\?\UNC\";
    let (before, rest) = path.split_at_checked(BEFORE.len())?;
    let name = rest.split(['\\', '@']).next().unwrap_or("");
    (before.eq_ignore_ascii_case(BEFORE) && !name.is_empty()).then_some(name)
}
/// Whether a server that somebody has just read from can be this PC.
fn may_be_this_pc(server: &str) -> bool {
    const SHARES: u16 = 445;
    if let Ok(all) = (server, SHARES).to_socket_addrs() {
        let all: Vec<SocketAddr> = all.collect();
        if !all.is_empty() {
            return all.iter().any(is_own);
        }
    }
    // Nobody knows the name, which Windows may have from elsewhere. But a PC that does not share anything is not it, such as one on which only the system for repairs is running.
    let here = SocketAddr::from(([127, 0, 0, 1], SHARES));
    let asked = TcpStream::connect_timeout(&here, Duration::from_secs(4));
    !asked.is_err_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused)
}
/// Whether this is an address of this PC. Whoever wants to send something to himself does it from the same address. Nothing is sent.
pub fn is_own(address: &SocketAddr) -> bool {
    if address.ip().to_canonical().is_loopback() {
        return true;
    }
    let from = if address.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
    let from = UdpSocket::bind(from).and_then(|s| s.connect(address).and_then(|()| s.local_addr()));
    from.is_ok_and(|from| from.ip() == address.ip())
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Only files are opened here, and nobody asks a drive anything.
    #[test]
    fn where_a_file_lies() {
        let volume = r"\\?\Volume{0a-1}\";
        assert_eq!(volume_in(r"\\?\Volume{0a-1}\backups\pc.furl"), Some(volume));
        assert_eq!((volume_in(r"\\?\D:\pc.furl"), volume_in(r"\\?\Volume{0a-1")), (None, None));
        for (path, server) in [
            (r"\\?\UNC\nas\backups\pc.furl", Some("nas")),
            (r"\\?\unc\10.0.0.7\x", Some("10.0.0.7")),
            (r"\\?\UNC\files.example@SSL\DavWWWRoot\pc.furl", Some("files.example")),
            (r"\\?\UNC\", None),
            (r"\\?\C:\pc.furl", None),
        ] {
            assert_eq!(server_in(path), server, "{path}");
        }

        let folder = std::env::temp_dir().join(format!("furl-whereabouts-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("inside")).unwrap();
        let file = folder.join("inside").join("pc.furl");
        std::fs::write(&file, "an image").unwrap();
        let there = lies_in(&file);
        assert!(matches!(&there, LiesIn::Volume { name, .. } if name.starts_with(r"\\?\Volume{")), "{there:?}");
        assert!(there == lies_in(&folder));
        assert_eq!(lies_in(&folder.join("nothing")), LiesIn::Unknown);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// A share of this PC, whatever somebody calls it, is no other PC.
    #[test]
    fn a_server_that_is_this_pc() {
        for name in ["localhost", "127.0.0.1", "127.0.0.2", "::1"] {
            assert!(may_be_this_pc(name), "{name}");
        }
        assert!(std::env::var("COMPUTERNAME").is_ok_and(|name| may_be_this_pc(&name)));
        // these numbers are for examples in documents, and no PC has them
        assert!(!may_be_this_pc("192.0.2.77") && !may_be_this_pc("198.51.100.3"));
    }

    /// Of a pool, a virtual disk, or something that says nothing, nobody knows on which drives it really lies.
    #[test]
    fn drives_that_one_can_touch() {
        let (usb, raid, sata, nvme) = (7, 8, 11, 17);
        assert!([usb, raid, sata, nvme].iter().all(|bus| are_drives(&[*bus])) && are_drives(&[sata, sata]));
        assert!(!are_drives(&[]));
        for bus in [NOT_SAID, ISCSI, VIRTUAL, IN_A_FILE, POOL, NVME_OVER_NETWORK] {
            assert!(!are_drives(&[bus]) && !are_drives(&[sata, bus]), "{bus}");
        }
    }
}
