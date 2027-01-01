//! The volumes of this PC, and where they lie. Nothing that is on them is read for that, and nobody needs special rights to ask. Whoever is about to read a disk that is in use relies on the answers: that Windows
//! fails to give one is never the same as a no.
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{
    ERROR_INVALID_FUNCTION, ERROR_MORE_DATA, ERROR_NO_MEDIA_IN_DRIVE, ERROR_NO_MORE_FILES, ERROR_NOT_READY,
    ERROR_NOT_SUPPORTED, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW,
    GetVolumePathNamesForVolumeNameW, OPEN_EXISTING,
};

use super::{File, last_error, name_for};
use crate::base::heap::Roomy;
use crate::{Errc, Error, Result};

/// A stretch of a disk, in bytes. The disks have numbers, as in "\\.\PhysicalDrive3".
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Place {
    pub disk: u32,
    pub at: u64,
    pub size: u64,
}

fn text(name: &[u16]) -> String {
    String::from_utf16_lossy(&name[..name.iter().position(|c| *c == 0).unwrap_or(name.len())])
}

/// The names of all volumes, as Windows gives them: "\\?\Volume{...}\".
pub fn volumes() -> Result<Vec<String>> {
    let (mut all, mut name) = (Vec::new(), [0; 64]);
    let end = unsafe {
        let search = FindFirstVolumeW(name.as_mut_ptr(), name.len() as u32);
        if search == INVALID_HANDLE_VALUE {
            return Err(last_error(Path::new("")));
        }
        let end = loop {
            all.add(text(&name));
            if FindNextVolumeW(search, name.as_mut_ptr(), name.len() as u32) == 0 {
                break last_error(Path::new(""));
            }
        };
        FindVolumeClose(search);
        end
    };
    if end.os_code == ERROR_NO_MORE_FILES { Ok(all) } else { Err(end) }
}
/// Where a volume lies: one place, unless it is spread over several, and none at all if it lies on no disk, such as a CD, or if there is nothing in the drive. `volume`: "\\?\Volume{...}\" or "C:\".
pub fn places_of(volume: &str) -> Result<Vec<Place>> {
    const GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
    const MOST: usize = 32;
    let bare = volume.trim_end_matches('\\');
    let device = if bare.len() == 2 { format!(r"\\.\{bare}") } else { bare.to_string() };
    let name: Vec<u16> = device.encode_utf16().chain([0]).collect();
    let path = PathBuf::from(device);
    // to ask, but not to read
    let handle = File::open_handle(&name, 0, File::ALL, OPEN_EXISTING, 0).ok_or_else(|| last_error(&path))?;
    let volume = File { handle: Ok(handle), path, together: OnceLock::new() };
    // how many there are, and then for each the disk, the first byte and the size, all of them in eight bytes
    let mut answer = [0u64; 1 + 3 * MOST];
    let Some(there) = volume.control(GET_VOLUME_DISK_EXTENTS, &0u8, &mut answer) else {
        let e = last_error(&volume.path);
        // whoever is in charge of it has never heard of such places, or it is a card reader without a card
        let nowhere = [ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED, ERROR_NOT_READY, ERROR_NO_MEDIA_IN_DRIVE]
            .contains(&e.os_code);
        return if nowhere { Ok(Vec::new()) } else { Err(e) };
    };
    let count = answer[0] as u32 as usize;
    let Some(places) = answer.get(1..1 + 3 * count).filter(|_| there > 3 * count) else {
        return Err(Error::new(Errc::Unsupported, "This drive lies in more places than Furl can list.", &volume.path));
    };
    Ok(places.chunks_exact(3).map(|p| Place { disk: p[0] as u32, at: p[1], size: p[2] }).collect())
}
/// Where the volume begins on which this lies, as people see it: "C:\\", or a folder. `real`: what the path is really called, as nobody looks where links lead.
pub fn volume_with(real: &Path) -> Result<PathBuf> {
    let (name, mut root) = (name_for(real), vec![0; real.as_os_str().len() + 300]);
    if unsafe { GetVolumePathNameW(name.as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0 {
        return Err(last_error(real));
    }
    Ok(text(&root).into())
}
/// The name of the volume that begins there. An error if it has none, like what another PC shares.
pub fn name_of_volume(root: &Path) -> Result<String> {
    let mut name = [0; 64];
    if unsafe { GetVolumeNameForVolumeMountPointW(name_for(root).as_ptr(), name.as_mut_ptr(), name.len() as u32) } == 0
    {
        return Err(last_error(root));
    }
    Ok(text(&name))
}
/// Where people see this volume: as a drive ("C:\\") or in a folder. Nothing if they do not.
pub fn paths_of(volume: &str) -> Result<Vec<String>> {
    let name: Vec<u16> = volume.encode_utf16().chain([0]).collect();
    let (mut paths, mut size) = (vec![0; 512], 0);
    loop {
        // names with a zero behind each, and another one behind all of them
        let (to, room) = (paths.as_mut_ptr(), paths.len() as u32);
        if unsafe { GetVolumePathNamesForVolumeNameW(name.as_ptr(), to, room, &mut size) } != 0 {
            return Ok(paths.split(|c| *c == 0).take_while(|p| !p.is_empty()).map(String::from_utf16_lossy).collect());
        }
        let e = last_error(Path::new(volume));
        if e.os_code != ERROR_MORE_DATA || size as usize <= paths.len() {
            return Err(e);
        }
        paths.resize(size as usize, 0);
    }
}
