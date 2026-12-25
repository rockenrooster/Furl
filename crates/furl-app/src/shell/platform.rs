//! Small wrappers around the parts of Windows the app talks to.
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use furl_engine::ARCHIVE_EXTENSIONS;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::{GetFileAttributesW, INVALID_FILE_ATTRIBUTES};
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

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
    fn new(title: &str, ok: Option<PCWSTR>, options: FILEOPENDIALOGOPTIONS) -> Result<Self> {
        unsafe {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetOptions(dialog.GetOptions()? | options | FOS_FORCEFILESYSTEM)?;
            dialog.SetTitle(&HSTRING::from(title))?;
            if let Some(ok) = ok {
                dialog.SetOkButtonLabel(ok)?;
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
    Picker::new("Add files", Some(w!("Add")), options).and_then(|p| p.run(owner)).unwrap_or_default()
}
pub fn pick_folders(owner: HWND) -> Vec<PathBuf> {
    let options = FOS_ALLOWMULTISELECT | FOS_PICKFOLDERS;
    Picker::new("Add folders", Some(w!("Add")), options).and_then(|p| p.run(owner)).unwrap_or_default()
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
    pick_one(owner, Picker::new(title, Some(w!("Select folder")), FOS_PICKFOLDERS), start)
}
pub fn pick_file(owner: HWND, title: &str, start: &Path) -> Option<PathBuf> {
    pick_one(owner, Picker::new(title, Some(w!("Select")), FOS_FILEMUSTEXIST), start)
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
    let picker = Picker::new("Open archive", None, FOS_FILEMUSTEXIST).ok()?;
    let patterns = HSTRING::from(archive_patterns());
    let kinds = [
        COMDLG_FILTERSPEC { pszName: w!("Archives"), pszSpec: PCWSTR(patterns.as_ptr()) },
        COMDLG_FILTERSPEC { pszName: w!("Self-extracting archives"), pszSpec: w!("*.exe") },
        COMDLG_FILTERSPEC { pszName: w!("All files"), pszSpec: w!("*.*") },
    ];
    _ = unsafe { picker.0.SetFileTypes(&kinds) };
    picker.run(owner).ok()?.pop()
}

// ---- opening things

fn open(owner: HWND, what: &HSTRING) {
    unsafe { ShellExecuteW(Some(owner), w!("open"), what, None, None, SW_SHOWNORMAL) };
}
pub fn reveal_in_explorer(owner: HWND, path: &Path) {
    let name = HSTRING::from(path);
    if path.is_dir() {
        return open(owner, &name);
    }
    unsafe {
        let mut item = std::ptr::null_mut();
        if SHParseDisplayName(&name, None, &mut item, 0, None).is_ok() {
            _ = SHOpenFolderAndSelectItems(item, None, 0);
            CoTaskMemFree(Some(item.cast()));
        }
    }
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
pub fn set_clipboard_text(owner: HWND, text: &str) {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        if OpenClipboard(Some(owner)).is_err() {
            return;
        }
        _ = EmptyClipboard();
        if let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, text.len() * 2) {
            let to = GlobalLock(memory).cast::<u16>();
            if to.is_null() {
                _ = GlobalFree(Some(memory));
                _ = CloseClipboard();
                return;
            }
            to.copy_from_nonoverlapping(text.as_ptr(), text.len());
            _ = GlobalUnlock(memory);
            // from here on it belongs to the clipboard
            if SetClipboardData(CF_UNICODETEXT.0.into(), Some(HANDLE(memory.0))).is_err() {
                _ = GlobalFree(Some(memory));
            }
        }
        _ = CloseClipboard();
    }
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
    let (program, arguments) = (HSTRING::from(own_path().as_path()), HSTRING::from(arguments));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
        hwnd: owner,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(program.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    unsafe {
        if ShellExecuteExW(&mut info).is_err() || info.hProcess.is_invalid() {
            return false;
        }
        let mut code = u32::MAX;
        let ended = WaitForSingleObject(info.hProcess, 60_000) == WAIT_OBJECT_0;
        let known = ended && GetExitCodeProcess(info.hProcess, &mut code).is_ok();
        _ = CloseHandle(info.hProcess);
        known && code == 0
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
