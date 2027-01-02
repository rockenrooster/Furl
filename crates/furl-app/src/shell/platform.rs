//! Small wrappers around the parts of Windows the app talks to.
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};

use furl_engine::{ARCHIVE_EXTENSIONS, DISK_EXTENSIONS};
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*;
use windows::Win32::Security::{
    DuplicateTokenEx, GetTokenInformation, SecurityImpersonation, TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID,
    TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation, TokenPrimary,
};
use windows::Win32::Storage::FileSystem::{GetFileAttributesW, INVALID_FILE_ATTRIBUTES};
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::System::ProcessStatus::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{
    ALL_PROCESSOR_GROUPS, CreateProcessWithTokenW, GetActiveProcessorCount, GetCurrentProcess, GetExitCodeProcess,
    GetProcessTimes, OpenProcess, OpenProcessToken, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    STARTUPINFOW, WaitForSingleObject,
};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::Shell::Common::{COMDLG_FILTERSPEC, ITEMIDLIST};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

use crate::base::words::Language;
use crate::ui::host::Load;

// ---- pickers

fn path_of(item: &IShellItem) -> Option<PathBuf> {
    unsafe {
        let text = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = std::ffi::OsString::from_wide(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        Some(path).filter(|p| !p.is_empty()).map(PathBuf::from)
    }
}

struct Picker(IFileOpenDialog);
impl Picker {
    fn new(title: &str, ok: Option<&str>, options: FILEOPENDIALOGOPTIONS) -> Result<Self> {
        unsafe {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetOptions(dialog.GetOptions()? | options | FOS_FORCEFILESYSTEM)?;
            dialog.SetTitle(&HSTRING::from(title))?;
            if let Some(ok) = ok {
                dialog.SetOkButtonLabel(&HSTRING::from(ok))?;
            }
            Ok(Self(dialog))
        }
    }
    fn run(&self, owner: HWND) -> Result<Vec<PathBuf>> {
        unsafe {
            self.0.Show(Some(owner))?;
            let items = self.0.GetResults()?;
            let all = 0..items.GetCount()?;
            Ok(all.filter_map(|i| path_of(&items.GetItemAt(i).ok()?)).collect())
        }
    }
}
pub fn pick_files(owner: HWND) -> Vec<PathBuf> {
    let options = FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST;
    Picker::new(t!("Add files"), Some(t!("Add")), options).and_then(|p| p.run(owner)).unwrap_or_default()
}
pub fn pick_folders(owner: HWND) -> Vec<PathBuf> {
    let options = FOS_ALLOWMULTISELECT | FOS_PICKFOLDERS;
    Picker::new(t!("Add folders"), Some(t!("Add")), options).and_then(|p| p.run(owner)).unwrap_or_default()
}
fn pick_one(owner: HWND, picker: Result<Picker>, start: &Path) -> Option<PathBuf> {
    let picker = picker.ok()?;
    unsafe {
        let start: Result<IShellItem> = SHCreateItemFromParsingName(&HSTRING::from(start), None);
        if let Ok(start) = start {
            _ = picker.0.SetFolder(&start);
        }
    }
    picker.run(owner).ok()?.pop()
}
pub fn pick_folder(owner: HWND, title: &str, start: &Path) -> Option<PathBuf> {
    pick_one(owner, Picker::new(title, Some(t!("Select folder")), FOS_PICKFOLDERS), start)
}
pub fn pick_file(owner: HWND, title: &str, start: &Path) -> Option<PathBuf> {
    pick_one(owner, Picker::new(title, Some(t!("Select")), FOS_FILEMUSTEXIST), start)
}
/// What the picker for archives shows at first: "*.furl;*.zip;..."
pub fn archive_patterns() -> String {
    let all = ARCHIVE_EXTENSIONS.map(|e| e.0);
    // "*.gz" finds "a.tar.gz" as well.
    let covered = |e: &str| all.iter().any(|other| other.len() < e.len() && e.ends_with(other));
    let patterns: Vec<String> = all.iter().filter(|e| !covered(e)).map(|e| format!("*{e}")).collect();
    patterns.join(";")
}
pub fn pick_archive(owner: HWND) -> Option<PathBuf> {
    let picker = Picker::new(t!("Open archive"), None, FOS_FILEMUSTEXIST).ok()?;
    let patterns = HSTRING::from(archive_patterns());
    let disks = HSTRING::from(DISK_EXTENSIONS.map(|e| format!("*{e}")).join(";"));
    let names = [t!("Archives"), t!("Self-extracting archives"), t!("Disk images"), t!("All files")];
    let names = names.map(HSTRING::from);
    let name = |i: usize| PCWSTR(names[i].as_ptr());
    let kinds = [
        COMDLG_FILTERSPEC { pszName: name(0), pszSpec: PCWSTR(patterns.as_ptr()) },
        COMDLG_FILTERSPEC { pszName: name(1), pszSpec: w!("*.exe") },
        COMDLG_FILTERSPEC { pszName: name(2), pszSpec: PCWSTR(disks.as_ptr()) },
        COMDLG_FILTERSPEC { pszName: name(3), pszSpec: w!("*.*") },
    ];
    _ = unsafe { picker.0.SetFileTypes(&kinds) };
    picker.run(owner).ok()?.pop()
}

// ---- opening things

fn open(owner: HWND, what: &HSTRING) {
    unsafe { ShellExecuteW(Some(owner), w!("open"), what, None, None, SW_SHOWNORMAL) };
}
/// If a name has no ending, Windows first looks for a program of that name beside it, with `.com` or `.exe`, also if there is a folder or a file that is called just
/// that. Whoever got `Harbour.zip` and `Harbour.exe` in one download, extracted the archive and wanted to see the folder started the program. With a
/// backslash at its end only a folder can be meant.
fn as_folder(path: &Path) -> HSTRING {
    let mut name = path.as_os_str().to_os_string();
    if !name.as_encoded_bytes().ends_with(b"\\") {
        name.push("\\");
    }
    name.into()
}
/// Whether Windows could take another file for this one, see `as_folder`.
fn is_ambiguous(file: &Path) -> bool {
    file.file_name().is_none_or(|name| !name.to_string_lossy().trim_end_matches(['.', ' ']).contains('.'))
}
/// The thing itself for Explorer, and no name that somebody looks up.
struct ShellItem(*mut ITEMIDLIST);
impl ShellItem {
    fn of(path: &Path) -> Option<Self> {
        let mut item = std::ptr::null_mut();
        unsafe { SHParseDisplayName(&HSTRING::from(path), None, &mut item, 0, None) }.ok()?;
        Some(Self(item))
    }
}
impl Drop for ShellItem {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0.cast())) };
    }
}
pub fn reveal_in_explorer(owner: HWND, path: &Path) {
    if path.is_dir() {
        return open(owner, &as_folder(path));
    }
    if let Some(item) = ShellItem::of(path) {
        _ = unsafe { SHOpenFolderAndSelectItems(item.0, None, 0) };
    }
}
/// Explorer opens it, and that always runs in the name of whoever is signed in, without more rights. `file`: complete, or Explorer shows its own start page.
pub fn open_with_explorer(file: &Path) -> bool {
    let Some(windows) = std::env::var_os("SystemRoot").filter(|_| file.is_absolute()) else { return false };
    let mut line = OsString::from("\"");
    line.push(file);
    line.push("\"");
    std::process::Command::new(Path::new(&windows).join("explorer.exe")).raw_arg(line).spawn().is_ok()
}
pub fn open_with_windows(owner: HWND, file: &Path) -> bool {
    let name = HSTRING::from(file);
    unsafe {
        if GetFileAttributesW(&name) == INVALID_FILE_ATTRIBUTES {
            return false;
        }
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            hwnd: owner,
            lpFile: PCWSTR(name.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        let item = if is_ambiguous(file) { ShellItem::of(file) } else { None };
        if let Some(item) = &item {
            (info.lpFile, info.lpIDList) = (PCWSTR::null(), item.0.cast());
            info.fMask |= SEE_MASK_IDLIST;
        } else if is_ambiguous(file) {
            return false;
        }
        if ShellExecuteExW(&mut info).is_ok() || GetLastError() == ERROR_CANCELLED {
            return true;
        }
        let flags = OAIF_EXEC | OAIF_ALLOW_REGISTRATION;
        let choose = OPENASINFO { pcszFile: PCWSTR(name.as_ptr()), pcszClass: PCWSTR::null(), oaifInFlags: flags };
        match SHOpenWithDialog(Some(owner), &choose) {
            Ok(()) => true,
            Err(e) => e.code() == ERROR_CANCELLED.to_hresult(),
        }
    }
}
/// Pages in the browser or in the settings of Windows. It would start a program just as readily.
pub fn open_page(owner: HWND, page: &str) {
    if page.starts_with("https://") || page.starts_with("ms-settings:") {
        open(owner, &HSTRING::from(page));
    }
}

// ---- clipboard

pub fn clipboard_text(owner: HWND) -> String {
    let mut out = String::new();
    unsafe {
        let kind = CF_UNICODETEXT.0.into();
        if IsClipboardFormatAvailable(kind).is_err() || OpenClipboard(Some(owner)).is_err() {
            return out;
        }
        if let Ok(data) = GetClipboardData(kind) {
            let memory = HGLOBAL(data.0);
            let text = GlobalLock(memory).cast::<u16>();
            if !text.is_null() {
                let all = std::slice::from_raw_parts(text, GlobalSize(memory) / 2);
                let end = all.iter().position(|&c| c == 0).unwrap_or(all.len());
                out = String::from_utf16_lossy(&all[..end]);
                _ = GlobalUnlock(memory);
            }
        }
        _ = CloseClipboard();
    }
    out
}
/// False if it couldn't be done.
pub fn set_clipboard_text(owner: HWND, text: &str) -> bool {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let mut is_there = false;
    unsafe {
        // only one program can have it at a time, mostly for a moment
        let opens = |i: u32| {
            if i != 0 {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            OpenClipboard(Some(owner)).is_ok()
        };
        if !(0..10).any(opens) {
            return false;
        }
        _ = EmptyClipboard();
        if let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, text.len() * 2) {
            let to = GlobalLock(memory).cast::<u16>();
            if !to.is_null() {
                to.copy_from_nonoverlapping(text.as_ptr(), text.len());
                _ = GlobalUnlock(memory);
            }
            // from here on it belongs to the clipboard
            is_there = SetClipboardData(CF_UNICODETEXT.0.into(), Some(HANDLE(memory.0))).is_ok();
            if !is_there {
                _ = GlobalFree(Some(memory));
            }
        }
        _ = CloseClipboard();
    }
    is_there
}

// ---- how Windows is set

pub fn registry_text(root: HKEY, key: &HSTRING, name: &str) -> Option<String> {
    let name = HSTRING::from(name);
    let mut size = 0;
    unsafe {
        let first = RegGetValueW(root, key, &name, RRF_RT_REG_SZ, None, None, Some(&mut size));
        if first != ERROR_SUCCESS {
            return None;
        }
        let mut data = vec![0u16; size as usize / 2 + 1];
        let to = Some(data.as_mut_ptr().cast());
        if RegGetValueW(root, key, &name, RRF_RT_REG_SZ, None, to, Some(&mut size)) != ERROR_SUCCESS {
            return None;
        }
        let end = data.iter().position(|&c| c == 0).unwrap_or(data.len());
        Some(String::from_utf16_lossy(&data[..end]))
    }
}
fn personal(name: PCWSTR, otherwise: u32) -> u32 {
    let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let (mut value, mut size) = (0u32, 4);
    let to = Some((&raw mut value).cast());
    let read = unsafe { RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_DWORD, None, to, Some(&mut size)) };
    if read == ERROR_SUCCESS { value } else { otherwise }
}
/// The one that Windows speaks to this user.
pub fn language() -> Language {
    let mut name = [0; 85];
    let n = unsafe { LCIDToLocaleName(GetUserDefaultUILanguage().into(), Some(&mut name), 0) };
    Language::of_code(&String::from_utf16_lossy(&name[..(n - 1).max(0) as usize]))
}
/// The "app mode" colour setting.
pub fn uses_dark() -> bool {
    personal(w!("AppsUseLightTheme"), 1) == 0
}
/// Transparency effects, needed for Mica.
pub fn uses_transparency() -> bool {
    personal(w!("EnableTransparency"), 1) != 0
}
pub fn uses_high_contrast() -> bool {
    let size = size_of::<HIGHCONTRASTW>() as u32;
    let mut info = HIGHCONTRASTW { cbSize: size, ..Default::default() };
    let to = Some((&raw mut info).cast());
    let asked = unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, size, to, Default::default()) };
    asked.is_ok() && info.dwFlags.contains(HCF_HIGHCONTRASTON)
}
pub fn uses_animations() -> bool {
    let mut on = BOOL(1);
    _ = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&raw mut on).cast()), Default::default()) };
    on.as_bool()
}

/// Runs this program with other rights, which Windows asks for, until it is done. False when it was not allowed to, or has not
/// been able to do its work.
pub fn run_as_administrator(owner: HWND, arguments: &str) -> bool {
    ask_administrator(owner, arguments, 60) == Some(Some(0))
}
/// The same, with what it has ended with: nothing if nobody knows after so many seconds. None if somebody has said no. If anything else was in the way, Windows has told that already.
pub fn ask_administrator(owner: HWND, arguments: &str, seconds: u32) -> Option<Option<u32>> {
    let process = start_with_rights(owner, arguments, SW_HIDE)?;
    unsafe {
        let mut code = 0;
        let ended = WaitForSingleObject(process, seconds * 1000) == WAIT_OBJECT_0;
        let known = ended && GetExitCodeProcess(process, &mut code).is_ok();
        _ = CloseHandle(process);
        Some(known.then_some(code))
    }
}
/// The same with a window, and nobody waits for it. False if somebody has said no.
pub fn open_as_administrator(owner: HWND, arguments: &str) -> bool {
    let process = start_with_rights(owner, arguments, SW_SHOWNORMAL);
    process.map(|process| unsafe { CloseHandle(process) }).is_some()
}
/// Whether this program has the rights of an administrator now.
fn has_rights() -> bool {
    let (mut token, mut info, mut size) = (HANDLE::default(), TOKEN_ELEVATION::default(), 0);
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return true; // whoever isn't sure is careful
        }
        let (to, length) = (Some((&raw mut info).cast()), size_of::<TOKEN_ELEVATION>() as u32);
        let known = GetTokenInformation(token, TokenElevation, to, length, &mut size).is_ok();
        _ = CloseHandle(token);
        !known || info.TokenIsElevated != 0
    }
}
/// Starts this program once more without the rights of an administrator, whether this one has them or not. It gets those of Explorer, which shows the desktop.
pub fn start_without_rights(arguments: &str) -> bool {
    let program = own_path();
    if !has_rights() {
        return std::process::Command::new(program).raw_arg(arguments).spawn().is_ok();
    }
    let mut line: Vec<u16> = format!("\"{}\" {arguments}", program.display()).encode_utf16().chain([0]).collect();
    let mut start = || -> Result<()> {
        unsafe {
            let mut id = 0;
            GetWindowThreadProcessId(GetShellWindow(), Some(&mut id));
            let explorer = Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id)?);
            let (mut its, mut own) = (HANDLE::default(), HANDLE::default());
            OpenProcessToken(*explorer, TOKEN_DUPLICATE, &mut its)?;
            let its = Owned::new(its);
            let rights =
                TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT | TOKEN_ADJUST_SESSIONID;
            DuplicateTokenEx(*its, rights, None, SecurityImpersonation, TokenPrimary, &mut own)?;
            let own = Owned::new(own);
            let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
            let (mut made, line) = (PROCESS_INFORMATION::default(), Some(PWSTR(line.as_mut_ptr())));
            let program = HSTRING::from(program.as_path());
            CreateProcessWithTokenW(
                *own,
                Default::default(),
                &program,
                line,
                Default::default(),
                None,
                None,
                &startup,
                &mut made,
            )?;
            drop((Owned::new(made.hProcess), Owned::new(made.hThread)));
            Ok(())
        }
    };
    start().is_ok()
}
fn start_with_rights(owner: HWND, arguments: &str, show: SHOW_WINDOW_CMD) -> Option<HANDLE> {
    let (program, arguments) = (HSTRING::from(own_path().as_path()), HSTRING::from(arguments));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
        hwnd: owner,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(program.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        nShow: show.0,
        ..Default::default()
    };
    let started = unsafe { ShellExecuteExW(&mut info) }.is_ok() && !info.hProcess.is_invalid();
    started.then_some(info.hProcess)
}

/// What this program takes of the PC, as the Task Manager counts it: without files that are only mapped, which can be
/// larger than all memory there is.
pub fn load() -> Load {
    let seconds = |t: FILETIME| ((u64::from(t.dwHighDateTime) << 32) + u64::from(t.dwLowDateTime)) as f64 / 1e7;
    unsafe {
        let me = GetCurrentProcess();
        let [mut began, mut ended, mut kernel, mut user] = [FILETIME::default(); 4];
        _ = GetProcessTimes(me, &mut began, &mut ended, &mut kernel, &mut user);
        let mut now = PROCESS_MEMORY_COUNTERS_EX2::default();
        now.cb = size_of_val(&now) as u32;
        let memory = if K32GetProcessMemoryInfo(me, (&raw mut now).cast(), now.cb).as_bool() {
            now.PrivateWorkingSetSize
        } else {
            // before Windows 10 22H2
            let mut old = PROCESS_MEMORY_COUNTERS_EX::default();
            old.cb = size_of_val(&old) as u32;
            _ = K32GetProcessMemoryInfo(me, (&raw mut old).cast(), old.cb);
            old.PrivateUsage.min(old.WorkingSetSize)
        };
        let mut all = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        _ = GlobalMemoryStatusEx(&mut all);
        Load {
            worked: seconds(kernel) + seconds(user),
            processors: GetActiveProcessorCount(ALL_PROCESSOR_GROUPS),
            memory: memory as u64,
            memory_total: all.ullTotalPhys,
        }
    }
}

/// Of the running program.
pub fn own_path() -> PathBuf {
    std::env::current_exe().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_of_this_program() {
        let before = load();
        // what somebody has asked for counts as soon as it is used
        let some = vec![1u8; 64 << 20];
        let start = std::time::Instant::now();
        while start.elapsed().as_millis() < 120 {
            std::hint::black_box(some.iter().map(|b| u64::from(*b)).sum::<u64>());
        }
        let after = load();
        assert!(after.memory >= before.memory + (48 << 20), "{before:?} {after:?}");
        assert!(after.worked > before.worked + 0.05 && after.processors >= 1, "{before:?} {after:?}");
        assert!(after.memory < after.memory_total);
    }

    #[test]
    fn nothing_else_of_that_name() {
        let folder = |path: &str| as_folder(Path::new(path)).to_string_lossy();
        assert_eq!(folder("C:\\x\\Harbour"), "C:\\x\\Harbour\\");
        assert_eq!(folder("C:\\x\\Harbour\\"), "C:\\x\\Harbour\\");
        assert_eq!(folder("C:\\"), "C:\\");
        let ambiguous = |path: &str| is_ambiguous(Path::new(path));
        assert!(ambiguous("C:\\x.y\\readme") && ambiguous("C:\\x\\readme.") && ambiguous("C:\\x\\readme. "));
        assert!(!ambiguous("C:\\x\\readme.txt") && !ambiguous("C:\\x\\.profile"));
    }

    #[test]
    fn what_the_picker_shows() {
        let patterns = HSTRING::from(archive_patterns());
        assert!(archive_patterns().starts_with("*.furl;*.furl.exe;*.zip;"));
        let shown = |name: &str| unsafe { PathMatchSpecW(&HSTRING::from(name), &patterns) }.as_bool();
        assert!(!shown("x.txt") && !shown("zip"));
        for (extension, _) in ARCHIVE_EXTENSIONS {
            assert!(shown(&format!("x{extension}")), "{extension}");
        }
    }
}
