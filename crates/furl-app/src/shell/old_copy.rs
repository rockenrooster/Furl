//! Versions 1.0 and 1.1 were installed for one user, in AppData. Now Furl is installed for everybody, in Program Files, and
//! what is there of an old one has to go, or there would be two of them, each with its own entries in the right-click menu.
//!
//! The installer asks for that (`--leave-old-copy`) and gets to know what the old copy had switched on. If the old copy is
//! at work just then it stays, and the new one tries again whenever it starts.
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
};
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::HKEY_CURRENT_USER;
use windows::Win32::UI::Shell::*;
use windows::core::{GUID, HSTRING, Interface};

use super::explorer::{ExplorerWish, state_of_old};
use super::platform::{own_path, registry_text};
use super::processes::{ask_to_close, running, same_place, started_by};
use crate::core::settings::Settings;

// What the installer gets to know, see "[Code]" in installer\Furl.iss.
const OLD_COPY: i32 = 1;
const OPENS_OWN: i32 = 2;
const IN_MENU: i32 = 4;
const FOR_OTHERS: i32 = 8;
const ON_PATH: i32 = 16;
const ON_DESKTOP: i32 = 32;

pub fn as_number(wish: ExplorerWish) -> i32 {
    [(wish.open, OPENS_OWN), (wish.menu, IN_MENU), (wish.others, FOR_OTHERS)].iter().filter(|x| x.0).map(|x| x.1).sum()
}

pub struct OldCopy {
    /// Where Windows lists it.
    entry: HSTRING,
    folder: PathBuf,
    uninstaller: PathBuf,
}
impl OldCopy {
    /// `entry`: relative to what belongs to the user. `name`: of the folder, should Windows not list it any more.
    pub fn find(entry: &str, name: &str) -> Option<Self> {
        let entry = HSTRING::from(entry);
        let listed = registry_text(HKEY_CURRENT_USER, &entry, "InstallLocation").map(PathBuf::from);
        let usual = || Some(known_folder(&FOLDERID_LocalAppData)?.join("Programs").join(name));
        let folder = listed.or_else(usual)?;
        let uninstaller = folder.join("unins000.exe");
        let is_ours = own_path().parent().is_some_and(|own| same_place(own, &folder));
        (!is_ours && uninstaller.is_file()).then_some(Self { entry, folder, uninstaller })
    }
    fn program(&self) -> PathBuf {
        self.folder.join("FurlApp.exe")
    }
    /// `environment`: where PATH is.
    fn state(&self, settings: &Settings, environment: &str) -> i32 {
        let path = registry_text(HKEY_CURRENT_USER, &HSTRING::from(environment), "Path").unwrap_or_default();
        let on_path = path.split(';').any(|part| same_place(Path::new(part), &self.folder));
        let on_desktop = known_folder(&FOLDERID_Desktop).is_some_and(|d| !links_to(&self.program(), &d, false).is_empty());
        OLD_COPY
            | as_number(state_of_old(&settings.old_records))
            | if on_path { ON_PATH } else { 0 }
            | if on_desktop { ON_DESKTOP } else { 0 }
    }
    /// Uninstalls it. False if it is still there, because somebody works with it or something went wrong.
    pub fn leave(&self) -> bool {
        let program = self.program();
        // it closes by itself when it has started an update
        if !until(2, || running(&program).is_empty()) {
            ask_to_close(&running(&program));
        }
        let ended = until(10, || running(&program).is_empty());
        if !ended || !running(&self.folder.join("furl.exe")).is_empty() {
            return false;
        }
        let attrs = unsafe { GetFileAttributesW(&HSTRING::from(self.uninstaller.as_path())) };
        if attrs == INVALID_FILE_ATTRIBUTES
            || attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
            || !self.uninstaller.parent().is_some_and(|p| same_place(p, &self.folder))
        {
            return false;
        }
        let quietly = ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"];
        let Ok(mut uninstaller) = Command::new(&self.uninstaller).args(quietly).spawn() else { return false };
        // It hands its work to a copy of itself, which goes on for a while after it has ended.
        let (process, _) = (uninstaller.id(), uninstaller.wait());
        let listed = || registry_text(HKEY_CURRENT_USER, &self.entry, "InstallLocation").is_some();
        if !until(30, || started_by(process).is_empty()) || listed() || program.exists() {
            return false;
        }
        // Pinned to the taskbar it would lead to nowhere.
        if let Some(pins) = known_folder(&FOLDERID_UserPinned) {
            for (link, file) in links_to(&program, &pins.join("TaskBar"), true) {
                _ = lead_here(&link, &file);
            }
        }
        true
    }
}
/// For the installer, which has just put this program into its place: moves away from an old copy and tells what there was.
pub fn leave_for_installer(entry: &str, name: &str, settings: &Settings, environment: &str) -> i32 {
    OldCopy::find(entry, name).map_or(0, |old| {
        let state = old.state(settings, environment);
        old.leave();
        state
    })
}
/// When the program starts.
pub fn leave_quietly(entry: &str) {
    if let Some(old) = OldCopy::find(entry, "Furl") {
        std::thread::spawn(move || unsafe {
            _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            old.leave();
            CoUninitialize();
        });
    }
}

fn until(seconds: u64, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() > Duration::from_secs(seconds) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}
fn known_folder(which: &GUID) -> Option<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(which, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0.cast()));
        text.map(Into::into)
    }
}
/// The shortcuts in a folder that start a program.
fn links_to(program: &Path, folder: &Path, write: bool) -> Vec<(IShellLinkW, IPersistFile)> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path());
    let links = files.filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")));
    let mode = if write { STGM_READWRITE } else { STGM_READ };
    let load = |path: PathBuf| unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        file.Load(&HSTRING::from(path.as_path()), mode).ok()?;
        let mut target = [0; 1024];
        link.GetPath(&mut target, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32).ok()?;
        same_place(&text_of(&target), program).then_some((link, file))
    };
    links.filter_map(load).collect()
}
fn text_of(s: &[u16]) -> PathBuf {
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end]).into()
}
/// Lets a shortcut start this program.
fn lead_here(link: &IShellLinkW, file: &IPersistFile) -> windows::core::Result<()> {
    let program = own_path();
    let folder = program.parent().unwrap_or(&program);
    unsafe {
        link.SetPath(&HSTRING::from(program.as_path()))?;
        link.SetWorkingDirectory(&HSTRING::from(folder))?;
        let (mut icon, mut index) = ([0; 1024], 0);
        if link.GetIconLocation(&mut icon, &mut index).is_ok() && icon[0] != 0 {
            link.SetIconLocation(&HSTRING::from(program.as_path()), index)?;
        }
        file.Save(None, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shortcut to an old copy is found by where it leads, and leads to this program afterwards.
    #[test]
    fn shortcuts() {
        let folder = std::env::temp_dir().join(format!("furl-links-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let old = folder.join("FurlApp.exe");
        std::fs::write(&old, "").unwrap();
        unsafe {
            _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            for (name, target) in [("a.lnk", &old), ("b.lnk", &folder.join("Other.exe"))] {
                let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
                link.SetPath(&HSTRING::from(target.as_path())).unwrap();
                link.SetIconLocation(&HSTRING::from(target.as_path()), 0).unwrap();
                let file: IPersistFile = link.cast().unwrap();
                file.Save(&HSTRING::from(folder.join(name).as_path()), true).unwrap();
            }
        }
        let found = links_to(&old, &folder, true);
        assert_eq!(found.len(), 1);
        std::fs::remove_file(&old).unwrap();
        lead_here(&found[0].0, &found[0].1).unwrap();
        drop(found);
        assert_eq!((links_to(&old, &folder, false).len(), links_to(&own_path(), &folder, false).len()), (0, 1));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn nothing_to_leave() {
        let (key, name) = ("Software\\Furl Test\\not there", "Furl which is not there");
        assert!(OldCopy::find(key, name).is_none());
        assert_eq!(leave_for_installer(key, name, &Settings::default(), "Environment"), 0);
        let wish = ExplorerWish { open: true, menu: false, others: true };
        assert_eq!(as_number(wish), OPENS_OWN | FOR_OTHERS);
    }
}
