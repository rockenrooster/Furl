//! Other programs that are running.
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
};
use windows::core::{BOOL, PWSTR};

use super::furl_window::CLASS;

struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        _ = unsafe { CloseHandle(self.0) };
    }
}
/// Whether both mean the same place, however they are written: in other letters, or with short names of folders.
pub fn same_place(a: &Path, b: &Path) -> bool {
    let plain = |p: &Path| p.to_string_lossy().trim_end_matches('\\').to_lowercase();
    let real = |p: &Path| p.canonicalize().map(|p| plain(&p)).ok();
    plain(a) == plain(b) || real(a).is_some_and(|a| real(b) == Some(a))
}
fn path_of(process: u32) -> Option<PathBuf> {
    unsafe {
        let process = Owned(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?);
        let (mut path, mut length) = (vec![0u16; 32768], 32768);
        QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut length).ok()?;
        Some(String::from_utf16_lossy(&path[..length as usize]).into())
    }
}
/// The processes for which this is true: number, the one that has started it, name of its program.
fn processes(mut is_meant: impl FnMut(u32, u32, &str) -> bool) -> Vec<u32> {
    let mut found = Vec::new();
    unsafe {
        let Ok(all) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map(Owned) else { return found };
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(all.0, &mut entry).is_ok();
        while more {
            let end = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            let (process, name) = (entry.th32ProcessID, String::from_utf16_lossy(&entry.szExeFile[..end]));
            if is_meant(process, entry.th32ParentProcessID, &name) {
                found.push(process);
            }
            more = Process32NextW(all.0, &mut entry).is_ok();
        }
    }
    found
}
/// All processes that run this program.
pub fn running(program: &Path) -> Vec<u32> {
    let Some(ours) = program.file_name().map(|n| n.to_string_lossy()) else { return Vec::new() };
    processes(|process, _, name| {
        name.eq_ignore_ascii_case(&ours) && path_of(process).is_some_and(|p| same_place(&p, program))
    })
}
/// Ends all processes of that name that have loaded this library, wherever it lies by now. Only those that this program may look into.
pub fn end_with_library(name: &str, library: &Path) {
    let plain = |p: &Path| p.to_string_lossy().to_lowercase();
    let has_it = |process| unsafe {
        let Ok(all) = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, process).map(Owned) else { return false };
        let mut entry = MODULEENTRY32W { dwSize: size_of::<MODULEENTRY32W>() as u32, ..Default::default() };
        let mut more = Module32FirstW(all.0, &mut entry).is_ok();
        while more {
            let end = entry.szExePath.iter().position(|&c| c == 0).unwrap_or(0);
            if plain(Path::new(&String::from_utf16_lossy(&entry.szExePath[..end]))) == plain(library) {
                return true;
            }
            more = Module32NextW(all.0, &mut entry).is_ok();
        }
        false
    };
    for process in processes(|process, _, n| n.eq_ignore_ascii_case(name) && has_it(process)) {
        unsafe {
            if let Ok(process) = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, process).map(Owned) {
                _ = TerminateProcess(process.0, 0);
                WaitForSingleObject(process.0, 2000);
            }
        }
    }
}
/// What a process has started and what is still there, even if it is not there itself any more.
pub fn started_by(process: u32) -> Vec<u32> {
    processes(|_, parent, _| parent == process)
}
/// Asks the windows of Furl that belong to one of the processes to close, as if somebody had clicked on the cross.
pub fn ask_to_close(processes: &[u32]) {
    unsafe extern "system" fn ask(window: HWND, processes: LPARAM) -> BOOL {
        let processes = &*(processes.0 as *const &[u32]);
        let (mut process, mut name) = (0, [0; 64]);
        GetWindowThreadProcessId(window, Some(&mut process));
        let length = GetClassNameW(window, &mut name) as usize;
        if processes.contains(&process) && name[..length] == *CLASS.as_wide() {
            _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        true.into()
    }
    _ = unsafe { EnumWindows(Some(ask), LPARAM(&raw const processes as isize)) };
}
