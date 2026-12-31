use std::ffi::{CStr, OsStr, OsString, c_char, c_int, c_void};
use std::fs::{self, File, Metadata, Permissions};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::time::Duration;

use furl_engine::archive::io::set_folder_times;

use crate::folders::each_in;

/// Whether programs can keep others from writing to a file.
pub const LOCKS_FILES: bool = false;

/// Its mode.
pub fn has_old_library() -> bool {
    false
}
pub fn attributes_of(m: &Metadata) -> u32 {
    m.mode()
}
/// FILETIME
pub fn modified(m: &Metadata) -> u64 {
    ((m.mtime() + 11_644_473_600) * 10_000_000 + m.mtime_nsec() / 100) as u64
}
pub fn set_attributes(path: &Path, read_only: bool, _hidden: bool) {
    fs::set_permissions(path, Permissions::from_mode(if read_only { 0o444 } else { 0o644 })).unwrap();
}
/// As long as the result lives nobody can open the file, not even an administrator, or this program itself once more. None if that cannot be had.
/// Whoever opens a file that somebody has a lease on waits until that is given back, or is told so at once if it does not want to wait. The
/// system takes the lease back when somebody has waited for 45 seconds.
pub fn keep_away_from(path: &Path) -> Option<File> {
    let file = File::open(path).unwrap();
    unsafe {
        libc::signal(libc::SIGIO, libc::SIG_IGN); // so we are told that somebody waits
        (libc::fcntl(file.as_raw_fd(), libc::F_SETLEASE, libc::F_WRLCK) == 0).then_some(file)
    }
}
/// As long as the result lives nobody can write to the first bytes of the file, but to all others. None if that cannot be had.
pub fn keep_the_beginning(_path: &Path, _bytes: u32) -> Option<File> {
    None
}
/// To write to a file, as programs do that let others read and write at the same time.
pub fn open_to_write(path: &Path, append: bool, _delete: bool) -> std::io::Result<File> {
    let mut how = File::options();
    if append { how.append(true) } else { how.write(true) }.open(path)
}
pub fn write_at(file: &File, at: u64, bytes: &[u8]) {
    file.write_all_at(bytes, at).unwrap();
}
/// Names that are no Unicode, and what they are called in archives.
pub fn odd_names() -> [(OsString, String); 2] {
    [0xfe, 0xff].map(|b| {
        (OsString::from_vec(vec![b'x', b, b'y']), format!("x{}y", char::from_u32(0xf000 + u32::from(b)).unwrap()))
    })
}
/// Files that only Linux can have: rights, links, names. All of them are old. `again` changes some. False if this system has nothing of that kind.
pub fn add_peculiar_files(folder: &Path, again: bool) -> bool {
    let file = |name: &[u8], mode: u32| {
        let path = folder.join(OsStr::from_bytes(name));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, [name, b" has something in it"].concat()).unwrap();
        fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
    };
    let link = |name: &str, to: &str| {
        _ = fs::remove_file(folder.join(name));
        symlink(to, folder.join(name)).unwrap();
    };
    let all_old = || {
        let mut paths = vec![folder.to_path_buf()];
        each_in(folder, &mut |path, _| paths.push(path.into()));
        paths.iter().rev().for_each(|path| set_folder_times(path, 132_223_104_000_000_000).unwrap()); // 2020
    };
    if again {
        fs::set_permissions(folder.join("program"), Permissions::from_mode(0o644)).unwrap();
        fs::set_permissions(folder.join("private"), Permissions::from_mode(0o750)).unwrap();
        link("to a file", "private/letter");
        all_old();
        return true;
    }
    let names = [&b"program"[..], b"private/letter", b"nobody writes", b"usual"];
    names.iter().zip([0o755, 0o600, 0o444, 0o644]).for_each(|(name, mode)| file(name, mode));
    for name in
        [&b"12:30"[..], b"back\\slash", b"line\nend", b"*?\"<>|", b"dot.", b"space ", b"nul", b"\xff\xfe", b"half \xc3"]
    {
        file(name, 0o644);
    }
    file("private \u{f03a} \u{e000}".as_bytes(), 0o640);
    fs::set_permissions(folder.join("private"), Permissions::from_mode(0o700)).unwrap();
    link("to a file", "usual");
    link("to a folder", "private/");
    link("to nothing", "../not/here: \\ really");
    link("private/to the outside", "/etc");
    all_old();
    true
}
/// Every file is.
pub fn make_sparse(_file: &File) {}
/// Keeps the calling thread on one processor.
pub fn stay_on(processor: usize) {
    let mut set = [0u64; 16];
    set[processor / 64] = 1 << (processor % 64);
    unsafe { libc::sched_setaffinity(0, size_of_val(&set), set.as_ptr().cast()) };
}
/// So that others can delete what is in there again.
pub fn unlock(path: &Path, m: &Metadata) {
    if m.is_dir() && m.mode() & 0o700 != 0o700 {
        _ = fs::set_permissions(path, Permissions::from_mode(0o755));
    }
}

/// For as long as this lives, somebody who is not root can also look into files and folders that nobody may read. Archives can say that, and Furl does what they say.
pub struct Opened(Vec<(PathBuf, Permissions)>);
impl Opened {
    /// A file, or a folder without what is in there.
    pub fn new(path: &Path) -> Self {
        let mut all = Self(Vec::new());
        all.add(path);
        all
    }
    /// With everything below it.
    pub fn whole(folder: &Path) -> Self {
        let (mut all, mut next) = (Self::new(folder), vec![folder.to_path_buf()]);
        while let Some(folder) = next.pop() {
            for e in fs::read_dir(folder).into_iter().flatten().flatten() {
                all.add(&e.path());
                next.extend(e.file_type().is_ok_and(|t| t.is_dir()).then(|| e.path()));
            }
        }
        all
    }
    fn add(&mut self, path: &Path) {
        let Ok(m) = fs::symlink_metadata(path) else { return };
        let needed = if m.is_dir() { 0o500 } else { 0o400 };
        // for root there is nothing to do, and links have no rights of their own
        if m.is_symlink() || m.mode() & needed == needed || unsafe { libc::geteuid() } == 0 {
            return;
        }
        if fs::set_permissions(path, Permissions::from_mode(m.mode() | needed)).is_ok() {
            self.0.push((path.into(), m.permissions()));
        }
    }
}
impl Drop for Opened {
    fn drop(&mut self) {
        // what is in a folder comes before the folder
        while let Some((path, before)) = self.0.pop() {
            _ = fs::set_permissions(path, before);
        }
    }
}

/// How long the processors have worked for this program.
pub fn busy_time() -> Duration {
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    assert!(unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut now) } == 0);
    Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
}

/// Makes a link. False if this user may not.
pub fn link_to(there: &Path, link: &Path) -> bool {
    symlink(there, link).is_ok()
}

/// Here nobody can do that.
pub fn unchanged_since(_path: &Path, _time: u64) -> bool {
    false
}
pub fn hide_link(_link: &Path) {}

/// There are none.
pub fn junction_to(there: &Path, link: &Path) -> bool {
    link_to(there, link)
}

/// Only an administrator can take back what others have given away.
pub fn at_usual_priority(_program: &mut std::process::Command) {}
/// Whether a program that is running takes the processor only while nobody else wants it.
pub fn lets_others_go_first(program: &std::process::Child) -> bool {
    let status = fs::read_to_string(format!("/proc/{}/stat", program.id())).unwrap_or_default();
    // behind the name, which can have blanks in it: nice is the 19th of all fields
    status.rsplit(')').next().and_then(|rest| rest.split_whitespace().nth(16)) == Some("19")
}

const PAGE: usize = 4096;
/// What the places are called in that table where the loader puts the address of a function: GLOB_DAT and JUMP_SLOT.
const PLACES: [u32; 2] = if cfg!(target_arch = "aarch64") { [1025, 1026] } else { [6, 7] };
// ---- the table through which the calls of a program into libraries go, which the loader fills in

/// What the loader has read of this program: where it lies, and its own list of tables.
#[derive(Clone, Copy)]
struct Program {
    base: usize,
    tables: *const [u64; 2],
}
unsafe fn this_program() -> Program {
    unsafe extern "C" fn first(info: *mut libc::dl_phdr_info, _: libc::size_t, out: *mut c_void) -> c_int {
        let (info, out) = (&*info, &mut *out.cast::<Program>());
        let heads = std::slice::from_raw_parts(info.dlpi_phdr, info.dlpi_phnum.into());
        let dynamic = heads.iter().find(|h| h.p_type == libc::PT_DYNAMIC).expect("this is no static program");
        *out = Program { base: info.dlpi_addr as usize, tables: (info.dlpi_addr + dynamic.p_vaddr) as *const _ };
        1 // the others are libraries
    }
    let mut p = Program { base: 0, tables: null() };
    libc::dl_iterate_phdr(Some(first), (&raw mut p).cast());
    p
}
/// Calls f(place) for every place in the table that holds this function.
unsafe fn each_place(name: &str, mut f: impl FnMut(*mut *const c_void)) {
    let p = this_program();
    let table = |wanted: u64| {
        let mut t = p.tables;
        while (*t)[0] != 0 {
            if (*t)[0] == wanted {
                return (*t)[1] as usize;
            }
            t = t.add(1);
        }
        0
    };
    let (names, symbols) = (table(5) as *const c_char, table(6) as *const [u32; 6]);
    // those that are filled in at the beginning, and those of functions
    for (at, size) in [(table(7), table(8)), (table(23), table(2))] {
        for r in 0..size / 24 {
            let [place, info, _] = *(at as *const [u64; 3]).add(r);
            let (kind, symbol) = (info as u32, (info >> 32) as usize);
            if PLACES.contains(&kind)
                && CStr::from_ptr(names.add((*symbols.add(symbol))[0] as usize)).to_bytes() == name.as_bytes()
            {
                f((p.base + place as usize) as *mut *const c_void);
            }
        }
    }
}
/// What it holds for this function. Not every program has all of them.
///
/// # Safety
/// `F` is the type of that function.
pub unsafe fn original<F: Copy>(name: &str) -> Option<F> {
    let mut there = null();
    each_place(name, |place| there = *place);
    (!there.is_null()).then(|| std::mem::transmute_copy(&there))
}
/// Leads all calls of this function that the program makes to another one.
///
/// # Safety
/// That has to take and return the same.
pub unsafe fn redirect(name: &str, to: *const c_void) {
    each_place(name, |place| {
        let page = place as usize / PAGE * PAGE;
        libc::mprotect(page as *mut c_void, 2 * PAGE, libc::PROT_READ | libc::PROT_WRITE);
        *place = to;
    });
}

type Next = unsafe extern "C" fn(*mut libc::DIR) -> *mut libc::dirent64;
static NEXT: OnceLock<Next> = OnceLock::new();
unsafe extern "C" fn next(folder: *mut libc::DIR) -> *mut libc::dirent64 {
    let there = NEXT.get().unwrap()(folder);
    if !there.is_null() && super::breaks_off_at(OsStr::from_bytes(CStr::from_ptr((*there).d_name.as_ptr()).to_bytes()))
    {
        *libc::__errno_location() = libc::EIO;
        return null_mut();
    }
    there
}
pub(super) fn watch_listings() {
    NEXT.get_or_init(|| unsafe {
        let there = original("readdir64").expect("folders are listed in another way");
        redirect("readdir64", next as *const c_void);
        there
    });
}
/// The files and folders below this one that this program itself has open.
pub fn open_below(folder: &Path) -> Vec<OsString> {
    let folder = fs::canonicalize(folder).unwrap();
    let all = fs::read_dir("/proc/self/fd").unwrap().filter_map(|x| fs::read_link(x.ok()?.path()).ok());
    all.filter(|x| x.starts_with(&folder)).map(PathBuf::into_os_string).collect()
}
