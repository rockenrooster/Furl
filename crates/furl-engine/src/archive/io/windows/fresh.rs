//! What files say about themselves, for many of them.
//!
//! Folders have sizes and dates of their own for the files in them. They only follow when a file is closed, and only under the name by which it was open: what was written through another name (a hard
//! link), or what somebody still has open to write, looks there as it was before.
use core::ffi::c_void;
use core::mem::transmute;
use core::ptr::null;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::Path;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
    FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_TRAVERSE,
    OPEN_EXISTING,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::core::{s, w};

use super::super::scan::Facts;
use super::super::which_of;
use super::mapping::run_by;
use super::{File, Identity, facts_of, id_of, name_for};
use crate::Result;
use crate::base::heap;

/// UNICODE_STRING; the sizes are bytes
#[repr(C)]
struct Text {
    size: u16,
    room: u16,
    text: *const u16,
}
/// OBJECT_ATTRIBUTES
#[repr(C)]
struct Which {
    size: u32,
    folder: HANDLE,
    name: *const Text,
    attributes: u32,
    security: *const c_void,
    quality: *const c_void,
}
/// FILE_STAT_INFORMATION
#[repr(C)]
#[derive(Default)]
struct Stat {
    id: i64,
    /// Created, last read, last written, last changed.
    times: [i64; 4],
    allocated: i64,
    size: i64,
    attributes: u32,
    tag: u32,
    names: u32,
    access: u32,
}
/// There since Windows 10 1709. It takes a quarter of the time of GetFileAttributesExW, as it opens nothing.
type Query = unsafe extern "system" fn(*const Which, *mut c_void, *mut c_void, u32, u32) -> i32;
fn query() -> Option<Query> {
    static QUERY: OnceLock<Option<Query>> = OnceLock::new();
    *QUERY.get_or_init(|| unsafe {
        transmute(GetProcAddress(GetModuleHandleW(w!("ntdll.dll")), s!("NtQueryInformationByName")))
    })
}

/// Asks files that lie in the same folder.
pub struct Fresh {
    /// None: they are asked one by one in the usual way. Only the drivers of Windows itself are asked in the other one: those of others get rarer ways wrong.
    folder: Option<(OwnedHandle, Query)>,
    /// What tells the disk from others, if it is one whose numbers for files can be relied on.
    disk: Option<u64>,
}
impl Fresh {
    pub fn new(folder: &Path) -> Self {
        let open = || {
            let query = query()?;
            let flags = FILE_FLAG_BACKUP_SEMANTICS;
            let folder = File::open_handle(&name_for(folder), FILE_TRAVERSE, File::ALL, OPEN_EXISTING, flags)?;
            let is_known = |driver| run_by(folder.as_raw_handle(), driver);
            let is_ntfs = is_known(r"\FileSystem\Ntfs");
            // on ReFS these numbers have twice as many bits as there is room for here
            let disk = match id_of(folder.as_raw_handle(), Path::new("")) {
                Identity::Number(disk, _) if is_ntfs => Some(disk),
                _ => None,
            };
            (is_ntfs || is_known(r"\FileSystem\ReFS")).then_some(((folder, query), disk))
        };
        let (folder, disk) = open().unzip();
        Self { folder, disk: disk.flatten() }
    }
    /// Which file it is, see `which_of`. 0 if that is not certain, or would take longer.
    pub fn which(&self, path: &Path) -> u64 {
        self.disk.and_then(|_| self.ask_quickly(path)).map_or(0, |facts| facts.which)
    }
    /// About a file in there, or what a link leads to.
    pub fn ask(&self, path: &Path) -> Result<Facts> {
        self.ask_quickly(path).map_or_else(|| facts_of(path), Ok)
    }
    fn ask_quickly(&self, path: &Path) -> Option<Facts> {
        const WHAT: u32 = 68; // FileStatInformation
        const ANY_CASE: u32 = 0x40; // OBJ_CASE_INSENSITIVE
        const NONE: u32 = FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT;
        const AWAY: u32 = FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
        let (folder, query) = self.folder.as_ref()?;
        let name: Vec<u16> = heap::gather(path.file_name()?.encode_wide());
        let size = u16::try_from(2 * name.len()).ok()?;
        let name = Text { size, room: size, text: name.as_ptr() };
        let which = Which {
            size: size_of::<Which>() as u32,
            folder: folder.as_raw_handle(),
            name: &name,
            attributes: ANY_CASE,
            security: null(),
            quality: null(),
        };
        let (mut status, mut stat) = ([0usize; 2], Stat::default());
        let size = size_of::<Stat>() as u32;
        let done = unsafe { query(&which, status.as_mut_ptr().cast(), (&raw mut stat).cast(), size, WHAT) };
        // A file whose contents have been moved to the cloud has changed by that. If it were read, all of it would come back.
        let since = if stat.attributes & AWAY == 0 { stat.times[3] } else { stat.times[0] };
        (done == 0 && stat.attributes & NONE == 0).then_some(Facts {
            size: stat.size as u64,
            modified: stat.times[2] as u64,
            since: since as u64,
            which: self.disk.filter(|_| !matches!(stat.id, 0 | -1)).map_or(0, |disk| which_of(disk, stat.id as u64)),
            attributes: stat.attributes,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs::FileTimes;
    use std::os::windows::fs::FileTimesExt;
    use std::time::{Duration, UNIX_EPOCH};

    use windows_sys::Win32::Storage::FileSystem::SetFileAttributesW;

    use super::super::{now, set_folder_times};
    use super::*;

    #[test]
    fn what_folders_do_not_know() {
        let folder = std::env::temp_dir().join(format!("furl-fresh-{}", std::process::id()));
        let began = now() - 1_000_000; // clocks do not always move on
        std::fs::create_dir_all(folder.join("in")).unwrap();
        let (one, other) = (folder.join("in/one \u{e4}"), folder.join("other"));
        std::fs::write(&one, "old").unwrap();
        std::fs::hard_link(&one, &other).unwrap();
        std::fs::write(&other, "written through its other name").unwrap();
        let fresh = Fresh::new(&folder.join("in"));
        assert_eq!(fresh.folder.is_some(), query().is_some(), "this is no ordinary disk");
        let want = facts_of(&other).unwrap();
        assert_eq!(want.size, 30);
        set_folder_times(&other, 131_000_000_000_000_000).unwrap();
        let want = Facts { modified: 131_000_000_000_000_000, ..want };
        for fresh in [fresh, Fresh { folder: None, disk: None }] {
            let now = fresh.ask(&one).unwrap();
            assert_eq!((now.size, now.modified), (want.size, want.modified));
            assert!(now.since >= began, "it has come since then, whatever its date is");
            assert!(fresh.ask(&folder.join("in/none")).is_err());
        }
        // One that has gone to the cloud has changed by that, but it has been there for long.
        let long_ago = UNIX_EPOCH + Duration::from_secs(1_500_000_000);
        let file = std::fs::File::options().write(true).open(&one).unwrap();
        file.set_times(FileTimes::new().set_created(long_ago)).unwrap();
        drop(file);
        let fresh = Fresh::new(&folder.join("in"));
        assert!(fresh.ask(&one).unwrap().since >= began);
        assert_ne!(unsafe { SetFileAttributesW(name_for(&one).as_ptr(), FILE_ATTRIBUTE_OFFLINE) }, 0);
        assert_eq!(fresh.ask(&one).unwrap().since, 131_444_736_000_000_000);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
