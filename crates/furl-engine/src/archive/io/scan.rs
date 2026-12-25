//! Lists what is on the disk.
use core::ptr::null;
use core::sync::atomic::{AtomicBool, Ordering};
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_FILES, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
use windows_sys::Win32::System::SystemServices::{IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK};

use super::names::{native, wildcard_match};
use super::{File, MadeUp, error_of, last_error, ticks};
use crate::base::agenda::Agenda;
use crate::base::heap::Roomy;
use crate::base::pool::{Pool, lock};
use crate::base::{Fault, Res};
use crate::{Input, Result, Skipped};

#[derive(Clone, Default, Debug)]
pub struct Found {
    pub source: PathBuf,
    /// Archive path, '/' separated. What is no Unicode on disk has a replacement character here.
    pub name: String,
    pub size: u64,
    pub modified: u64,
    pub attributes: u32,
    pub folder: bool,
    /// What an earlier version of the archive has of it: where that begins in the stream, and its size.
    pub older: Option<(u64, u64)>,
    /// There is no such file: this is what is read instead.
    pub made: Option<Arc<dyn MadeUp>>,
}
impl Found {
    pub fn open(&self) -> Result<File> {
        self.made
            .as_ref()
            .map_or_else(|| File::open(&self.source), |made| Ok(File::made_up(made.clone(), &self.source)))
    }
    /// Nobody else can change it while it is open.
    pub fn open_still(&self) -> Result<File> {
        if self.made.is_some() { self.open() } else { File::open_still(&self.source) }
    }
}

/// The time as archives want it.
pub fn now() -> u64 {
    let mut t = Default::default();
    unsafe { GetSystemTimePreciseAsFileTime(&mut t) };
    ticks(t)
}

fn attributes_of(path: &std::path::Path) -> Option<WIN32_FILE_ATTRIBUTE_DATA> {
    let mut d = WIN32_FILE_ATTRIBUTE_DATA::default();
    let good = unsafe { GetFileAttributesExW(native(path).as_ptr(), GetFileExInfoStandard, (&raw mut d).cast()) };
    (good != 0).then_some(d)
}
const fn joined(high: u32, low: u32) -> u64 {
    (high as u64) << 32 | low as u64
}
/// Asks for the size of the file itself instead of what its folder says about it.
pub fn refresh_size(file: &mut Found) {
    if file.made.is_none()
        && let Some(d) = attributes_of(&file.source)
    {
        file.size = joined(d.nFileSizeHigh, d.nFileSizeLow);
    }
}

/// Of a file or folder, if there is one.
pub fn size_and_time(path: &std::path::Path) -> Option<(u64, u64)> {
    attributes_of(path).map(|d| (joined(d.nFileSizeHigh, d.nFileSizeLow), ticks(d.ftLastWriteTime)))
}

/// Folders are listed side by side, but everything ends up in the order one thread would have found it.
struct Folder {
    path: PathBuf,
    /// In the archive.
    name: String,
    listing: OnceLock<Listing>,
}
#[derive(Default)]
struct Listing {
    entries: Vec<Found>,
    folders: Vec<Arc<Folder>>,
    problem: Option<Skipped>,
}
struct Scan<'a> {
    exclude: &'a [String],
    on_found: Mutex<&'a (dyn Fn(&Found) -> bool + Sync)>,
    cancelled: AtomicBool,
}
struct Search(HANDLE);
impl Drop for Search {
    fn drop(&mut self) {
        unsafe { FindClose(self.0) };
    }
}
impl Scan<'_> {
    fn note(&self, f: &Found) -> bool {
        let on_found = lock(&self.on_found);
        if !on_found(f) {
            self.cancelled.store(true, Ordering::Relaxed);
        }
        !self.cancelled.load(Ordering::Relaxed)
    }
    fn read(&self, folder: &Folder) -> Listing {
        let mut l = Listing::default();
        let mut d = WIN32_FIND_DATAW::default();
        let mut pattern = native(&folder.path);
        pattern.pop();
        pattern.extend("\\*\0".encode_utf16());
        let (how, flags) = (FindExSearchNameMatch, FIND_FIRST_EX_LARGE_FETCH);
        let problem = |e| Some(Skipped { path: folder.path.clone(), reason: error_of(e, &folder.path) });
        let search =
            unsafe { FindFirstFileExW(pattern.as_ptr(), FindExInfoBasic, (&raw mut d).cast(), how, null(), flags) };
        if search == INVALID_HANDLE_VALUE {
            let e = unsafe { GetLastError() };
            if e != ERROR_FILE_NOT_FOUND {
                l.problem = problem(e);
            }
            return l;
        }
        let search = Search(search);
        loop {
            let end = d.cFileName.iter().position(|&c| c == 0).unwrap_or(d.cFileName.len());
            let leaf = OsString::from_wide(&d.cFileName[..end]);
            let shown = leaf.to_string_lossy();
            if shown != "." && shown != ".." && !self.exclude.iter().any(|p| wildcard_match(p, &shown)) {
                let is_folder = d.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
                let mut x = Found {
                    source: folder.path.join(&leaf),
                    name: if folder.name.is_empty() { shown.into() } else { format!("{}/{shown}", folder.name) },
                    size: if is_folder { 0 } else { joined(d.nFileSizeHigh, d.nFileSizeLow) },
                    modified: ticks(d.ftLastWriteTime),
                    attributes: d.dwFileAttributes,
                    folder: is_folder,
                    older: None,
                    made: None,
                };
                // links to folders are recorded as empty folders, not followed
                let link = d.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
                    && matches!(d.dwReserved0, IO_REPARSE_TAG_SYMLINK | IO_REPARSE_TAG_MOUNT_POINT);
                if is_folder && !link {
                    // what the listing says about a folder can be older than the folder
                    if let Some(own) = attributes_of(&x.source) {
                        x.modified = ticks(own.ftLastWriteTime);
                    }
                    let (path, name) = (x.source.clone(), x.name.clone());
                    l.folders.add(Arc::new(Folder { path, name, listing: OnceLock::new() }));
                }
                if !self.note(&x) {
                    l.folders.clear();
                    return l;
                }
                l.entries.add(x);
            }
            if unsafe { FindNextFileW(search.0, &mut d) } == 0 {
                break;
            }
        }
        // a listing that breaks off must not pass for a complete one
        let e = unsafe { GetLastError() };
        if e != ERROR_NO_MORE_FILES {
            l.problem = problem(e);
        }
        l
    }
}
fn list<'a>(scan: &'a Scan<'_>, folder: Arc<Folder>, agenda: &Agenda<'a>) -> Res {
    if scan.cancelled.load(Ordering::Relaxed) {
        return Ok(());
    }
    let listing = scan.read(&folder);
    for sub in &listing.folders {
        let sub = sub.clone();
        agenda.add(move |agenda| list(scan, sub, agenda));
    }
    let _ = folder.listing.set(listing);
    Ok(())
}
fn collect(folder: Arc<Folder>, found: &mut Vec<Found>, skipped: &mut Vec<Skipped>) {
    // nobody else has it any more, and paths can have thousands of levels
    let mut open = vec![folder];
    while let Some(folder) = open.pop() {
        let Some(listing) = Arc::into_inner(folder).and_then(|f| f.listing.into_inner()) else { continue };
        skipped.extend(listing.problem);
        found.add_each(listing.entries);
        open.add_each(listing.folders.into_iter().rev());
    }
}

/// Lists files and folders below the inputs. `on_found` is told everything at once; the scan is cancelled when it returns
/// false.
pub fn scan(
    inputs: &[Input], exclude: &[String], pool: &Pool, on_found: &(dyn Fn(&Found) -> bool + Sync),
) -> Res<(Vec<Found>, Vec<Skipped>)> {
    let (mut found, mut skipped) = (Vec::new(), Vec::new());
    let scan = Scan { exclude, on_found: Mutex::new(on_found), cancelled: AtomicBool::new(false) };
    for input in inputs {
        // "folder\" and "folder" mean the same
        let source: PathBuf = input.source.components().collect();
        let Some(d) = attributes_of(&source) else {
            skipped.push(Skipped { reason: last_error(&source), path: source });
            continue;
        };
        let mut name = input.archive_path.clone();
        if name.is_empty() {
            let full = std::path::absolute(&source).unwrap_or_default();
            name = full.file_name().unwrap_or_default().to_string_lossy().into_owned();
        }
        name = name.replace('\\', "/");
        name.truncate(name.trim_end_matches('/').len());
        let is_folder = d.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        let f = Found {
            source: source.clone(),
            name: name.clone(),
            size: if is_folder { 0 } else { joined(d.nFileSizeHigh, d.nFileSizeLow) },
            modified: ticks(d.ftLastWriteTime),
            attributes: d.dwFileAttributes,
            folder: is_folder,
            older: None,
            made: None,
        };
        if !name.is_empty() {
            scan.note(&f);
            found.push(f);
        }
        if is_folder && !scan.cancelled.load(Ordering::Relaxed) {
            let root = Arc::new(Folder { path: source, name, listing: OnceLock::new() });
            {
                let agenda = Agenda::new(pool);
                agenda.run(1, usize::MAX, |_| list(&scan, root.clone(), &agenda))?;
            }
            collect(root, &mut found, &mut skipped);
        }
        if scan.cancelled.load(Ordering::Relaxed) {
            return Err(Fault::Cancelled);
        }
    }
    Ok((found, skipped))
}
