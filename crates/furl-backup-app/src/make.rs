//! Makes the USB stick that starts a PC which has lost its drive, or an ISO file with the same on it.
//!
//! Everything on it comes from this PC: its recovery environment (`Winre.wim`), the files that it starts with every day, which is why Secure Boot accepts the stick, and the drivers of its network and its drives.
//! Nothing of Microsoft is passed on by us, and nothing changes on this PC: all of it happens to a copy.
//!
//! No test makes one. That only happens in a virtual PC: `tools/stick-test.ps1`.
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use furl_engine::archive::index::LATEST_VERSION;
use furl_engine::archive::io::drives::{Drive, Taken};
use furl_engine::archive::io::{places_of, volumes};
use furl_engine::{DriveInfo, Errc, StopToken, drives};
use serde_json::json;
use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;
use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, NORMAL_PRIORITY_CLASS};

use crate::locked::{is_safe_file, knows_rights};
use crate::model::{Seen, StickStep as Step, StickTo as To, UsbDrive};
use crate::rescue::{ABOUT, MOST_BEFORE_ERASING, Missed, OnIt, Own};
use crate::{bitlocker, drivers, iso};

/// FAT can't be larger with what Windows makes of it, and the stick needs less than two.
const LARGEST: u64 = 32 << 30;
pub const SMALLEST: u64 = 2 << 30;

/// Whoever makes one hears where it is, from 0 to 1 in each step.
pub type Report<'a> = &'a (dyn Fn(Step, f64) + Sync);
type Done<T = ()> = Result<T, String>;

const STOPPED: &str = "Cancelled.";
fn go_on(stop: &StopToken) -> Done {
    if stop.stopped() { Err(STOPPED.into()) } else { Ok(()) }
}
/// Says what did not work, for people who may want to look for it.
fn at(what: impl std::fmt::Display) -> impl FnOnce(io::Error) -> String {
    move |e| format!("{what}: {e}")
}

// ---- which drives there are

/// What must not be erased.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Stays {
    /// Where backups go, as far as these folders are there just now.
    pub folders: Vec<PathBuf>,
    /// And by what this PC's backups are known if they aren't: the drive may have another letter today, or none.
    pub own: Own,
}
/// So long somebody waits for a drive that is being looked through.
const LOOKS: Duration = Duration::from_secs(20);

/// USB drives that are large enough, and what is on them. The engine says which of them have to stay as they are, as it does for a restore: those that Windows runs from, or a storage pool, or on which one of the folders lies, and also those of which Windows
/// doesn't say that. If it can't say it of any, nobody gets one. Then each of them is searched for backups.
pub fn usb_drives(stays: &Stays) -> Done<Vec<Seen>> {
    let first = drives(&windows_folder()).map_err(|e| e.to_string())?;
    let mut others = Vec::new();
    for folder in &stays.folders {
        match drives(folder) {
            Ok(all) => others.push(all),
            // Its drive isn't connected. If it is, with another letter, the search finds what is on it.
            Err(e) if e.code == Errc::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(put_together(&first, &others, &may_be_one, &|drive| look_through(drive, &stays.own, &|| false)))
}
/// `first`: the drives, and whether Windows needs them. `others`: the same, asked for each folder that has to stay. `look`: what is on a drive, and why that isn't certain.
fn put_together(
    first: &[DriveInfo], others: &[Vec<DriveInfo>], may_be_one: &dyn Fn(&DriveInfo) -> bool,
    look: &dyn Fn(&DriveInfo) -> (OnIt, Option<String>),
) -> Vec<Seen> {
    let mut all = Vec::new();
    for drive in first.iter().filter(|x| may_be_one(x) && x.size >= SMALLEST) {
        let mut why = drive.refused.as_deref();
        // somebody may have pulled it out meanwhile, and another one has its number now
        let is_same = |x: &&DriveInfo| {
            DriveInfo { refused: None, ..(*x).clone() } == DriveInfo { refused: None, ..drive.clone() }
        };
        let again: Option<Vec<&DriveInfo>> = others.iter().map(|all| all.iter().find(is_same)).collect();
        let Some(again) = again else { continue };
        why = again.iter().fold(why, |why, x| why.or(x.refused.as_deref()));
        let Some(mut usb) = about(drive, why.map(in_our_words)) else { continue };
        // nobody has to wait for one that stays anyway
        let (on_it, unsure) = if why.is_none() { look(drive) } else { Default::default() };
        if on_it.has_own {
            usb.refused = Some("There are backups of this PC on this drive.".into());
        }
        all.push(Seen { drive: usb, backups: on_it.others, unsure });
    }
    all
}
/// Searches all that Windows shows of a drive for backups, also what has no letter. And why nobody knows whether there are more, if that is so. `stop`: nobody waits for it any more.
pub fn look_through(drive: &DriveInfo, own: &Own, stop: &dyn Fn() -> bool) -> (OnIt, Option<String>) {
    let number = number_of(drive);
    let is_its = |name: &String| places_of(name).is_ok_and(|all| all.iter().any(|p| Some(p.disk) == number));
    let roots: Vec<PathBuf> = volumes().unwrap_or_default().into_iter().filter(is_its).map(PathBuf::from).collect();
    look_at(&roots, drive.is_blank, &bitlocker::is_locked, own, stop)
}
fn look_at(
    roots: &[PathBuf], is_blank: bool, is_locked: &dyn Fn(&Path) -> bool, own: &Own, stop: &dyn Fn() -> bool,
) -> (OnIt, Option<String>) {
    let (mut on_it, mut why) = (OnIt::default(), None);
    if roots.is_empty() && !is_blank {
        why = Some(UNREADABLE);
    }
    let until = Instant::now() + LOOKS;
    for root in roots {
        if is_locked(root) {
            why = Some("It's locked with BitLocker, so Furl can't tell whether there are backups on it.");
        } else if fs::read_dir(root).is_err() {
            why = why.or(Some(UNREADABLE));
        } else {
            own.look_on(root, MOST_BEFORE_ERASING, &|| stop() || Instant::now() >= until, &mut on_it);
        }
    }
    why = why.or(on_it.missed.map(|missed| match missed {
        Missed::TooMuch => {
            "There's so much on it that Furl hasn't looked at all of it. There may be backups further down."
        }
        Missed::Unreadable => UNREADABLE,
    }));
    (on_it, why.map(Into::into))
}
const UNREADABLE: &str = "Windows can't read everything on it, so Furl can't tell whether there are backups on it.";
/// Whether somebody has agreed to all that would go. `told`: what he has seen.
fn is_as_told(now: &Seen, told: &Seen) -> bool {
    now.drive == told.drive
        && now.drive.refused.is_none()
        && now.backups.iter().all(|x| told.backups.contains(x))
        && (now.unsure.is_none() || told.unsure.is_some())
}
/// Whether the drive with this number is still that one. Quick, for the last moment.
fn is_still_there(usb: &UsbDrive) -> bool {
    Drive::with_number(usb.number)
        .is_ok_and(|x| (x.model, x.serial, x.size) == (usb.model.clone(), usb.serial.clone(), usb.size))
}
fn number_of(x: &DriveInfo) -> Option<u32> {
    x.path.to_str()?.rsplit_once("PhysicalDrive")?.1.parse().ok()
}
fn about(x: &DriveInfo, refused: Option<String>) -> Option<UsbDrive> {
    let number = number_of(x)?;
    let volumes = x.volumes.iter().map(|(path, label)| shown(path, label)).collect();
    Some(UsbDrive {
        number,
        model: x.model.clone(),
        serial: x.serial.clone(),
        size: x.size,
        volumes,
        is_blank: x.is_blank,
        refused,
    })
}
/// The engine speaks of an image, and here it is about where backups go.
fn in_our_words(why: &str) -> String {
    match why {
        "The image is on this drive." => "Your backups go to this drive.".into(),
        _ if why.starts_with("Furl can't tell whether the image is on this drive.") => {
            "Furl can't tell whether your backups go to this drive. Delete the partitions on it first, or use another one.".into()
        }
        why => why.into(),
    }
}
/// A virtual PC has no USB drives, so there the tests use others. Programs that people get only know these.
fn may_be_one(drive: &DriveInfo) -> bool {
    drive.is_usb || cfg!(feature = "dev") && std::env::var_os("FURL_STICK_ON_ANY_DRIVE").is_some()
}
/// "E: (Photos)", or "" for one without a letter and a name.
fn shown(path: &str, label: &str) -> String {
    match (path.trim_end_matches('\\'), label) {
        ("", label) => label.into(),
        (path, "") => path.into(),
        (path, label) => format!("{path} ({label})"),
    }
}

// ---- making it

/// What the service does for the window, in a folder of its own.
pub fn for_service(to: &To, stays: &Stays, report: Report, stop: &StopToken) -> Done {
    let program = std::env::current_exe().map_err(at("Furl Backup"))?;
    make(to, stays, &room()?, &program, report, stop)
}
fn room() -> Done<PathBuf> {
    Ok(crate::windows::settings_folder().map_err(|e| e.to_string())?.join("Stick"))
}
/// What is left if the PC went off while one was made, nearly 2 GB. Once after the service has begun.
pub fn clean_up() {
    if let Ok(room) = room().as_deref()
        && room.exists()
    {
        let _alone = alone();
        _ = clear(room);
    }
}
/// One at a time.
fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}
/// `room`: a folder that only the system and administrators can write to. Whatever is left in there from the last time goes.
pub fn make(to: &To, stays: &Stays, room: &Path, program: &Path, report: Report, stop: &StopToken) -> Done {
    let _alone = alone();
    clear(room)?;
    fs::create_dir_all(room).map_err(at(room.display()))?;
    let done = make_in(to, stays, room, program, report, stop);
    // if that doesn't work, the next one does it
    _ = clear(room);
    done
}
/// Also closes the recovery environment if the PC went off while it was open.
pub fn clear(room: &Path) -> Done {
    let open = room.join("open");
    // after an ordinary end it is there as well, and empty
    if fs::read_dir(&open).is_ok_and(|mut all| all.next().is_some()) {
        _ = dism(&["/Unmount-Image", &format!("/MountDir:{}", open.display()), "/Discard"]);
    }
    match fs::remove_dir_all(room) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(at(room.display())(e)),
        _ => Ok(()),
    }
}
fn make_in(to: &To, stays: &Stays, room: &Path, program: &Path, report: Report, stop: &StopToken) -> Done {
    report(Step::Preparing, 0.0);
    let windows = windows_folder();
    let files = room.join("files");
    let wim = files.join("sources").join("boot.wim");
    for folder in ["sources", "boot", r"EFI\Boot", r"EFI\Microsoft\Boot"] {
        fs::create_dir_all(files.join(folder)).map_err(at(folder))?;
    }
    let winre = recovery(&windows)?;
    let copied = |share| report(Step::Preparing, 0.2 * share);
    copy(&winre, &wim, &copied, stop)?;
    prepare(&wim, &room.join("open"), &windows, program, report, stop)?;
    report(Step::Preparing, 0.95);
    boot_files(&files, &windows)?;
    for (store, loader) in [(r"boot\BCD", "winload.exe"), (r"EFI\Microsoft\Boot\BCD", "winload.efi")] {
        boot_entry(&files.join(store), loader)?;
    }
    let about = json!({ "made": crate::office::time(), "reads": LATEST_VERSION, "furl": furl_engine::VERSION });
    fs::write(files.join(ABOUT), format!("{about:#}\n")).map_err(at(ABOUT))?;
    go_on(stop)?;
    match to {
        To::Iso(path) => {
            let path = Path::new(path);
            // the old one stays until the new one is there
            let new = room.join("new.iso");
            iso::write(&files, &new, &windows, &|share| report(Step::Writing, share), stop)?;
            put(&new, path, &|share| report(Step::Comparing, share), stop)
        }
        To::Usb(told) => onto(told, stays, &files, report, stop),
    }
}

/// The recovery environment of this PC. Whoever could put another one in its place would have a stick that does what he wants, with all rights, and Secure Boot doesn't look at this file. So Windows says which one it uses, and nothing else that is called like that
/// counts: on a second partition anybody may make a folder of this name, and an older Windows may have left one.
fn recovery(windows: &Path) -> Done<PathBuf> {
    let none = || {
        "This PC has no recovery environment of Windows, and the stick is made from it. Make the stick on another PC with Furl Backup.".to_string()
    };
    let in_use = tell("reagentc.exe", &["/info"]).ok().and_then(|said| place_in(&said)).map(|x| x.join("Winre.wim"));
    if let Some(file) = in_use.filter(|x| x.is_file()) {
        return Ok(file);
    }
    // it lies there as long as it's switched off
    let own = windows.join(r"System32\Recovery\Winre.wim");
    if !own.is_file() {
        return Err(none());
    }
    match is_safe_file(&own) {
        Ok(true) => Ok(own),
        Ok(false) => Err(format!(
            "People without administrator rights can change {}, so Furl Backup can't use it for the stick.",
            own.display()
        )),
        Err(e) => Err(at(own.display())(e)),
    }
}
/// The folder that `reagentc /info` names. All the rest of it is in the language of this Windows, but there is only one path that begins like that. None if the recovery environment is switched off.
fn place_in(said: &str) -> Option<PathBuf> {
    const BEGINS: &str = r"\\?\GLOBALROOT\device\harddisk";
    let is_it = |line: &str| {
        let at = line.to_ascii_lowercase().find(&BEGINS.to_ascii_lowercase())?;
        Some(PathBuf::from(line[at..].trim_end()))
    };
    said.lines().find_map(is_it)
}
/// Opens the copy, puts ours in there, and closes it again.
fn prepare(wim: &Path, open: &Path, windows: &Path, program: &Path, report: Report, stop: &StopToken) -> Done {
    let normal = fs::metadata(wim).map_err(at(wim.display()))?.permissions();
    if normal.readonly() {
        return Err(format!("{} can't be changed.", wim.display()));
    }
    fs::create_dir_all(open).map_err(at(open.display()))?;
    let (file, folder) = (format!("/ImageFile:{}", wim.display()), format!("/MountDir:{}", open.display()));
    dism(&["/Mount-Image", &file, "/Index:1", &folder])?;
    report(Step::Preparing, 0.45);
    let done = go_on(stop).and_then(|()| fill(open, windows, program, report, stop));
    if let Err(why) = done {
        _ = dism(&["/Unmount-Image", &folder, "/Discard"]);
        return Err(why);
    }
    dism(&["/Unmount-Image", &folder, "/Commit"])?;
    Ok(())
}
/// The fonts of Furl's window that the recovery environment doesn't have, and how its registry calls them.
const FONTS: [(&str, &str); 6] = [
    ("segoeui.ttf", "Segoe UI (TrueType)"),
    ("segoeuib.ttf", "Segoe UI Bold (TrueType)"),
    ("seguisb.ttf", "Segoe UI Semibold (TrueType)"),
    ("SegUIVar.ttf", "Segoe UI Variable (TrueType)"),
    ("SegoeIcons.ttf", "Segoe Fluent Icons (TrueType)"),
    ("segmdl2.ttf", "Segoe MDL2 Assets (TrueType)"),
];
/// What starts instead of Microsoft's own menu, one after the other. Furl Backup restarts the PC itself, so the second one only gets its turn if that couldn't start, or couldn't show its window. After that the PC restarts.
const STARTS: &str = "[LaunchApps]\r\n%SYSTEMDRIVE%\\Furl\\FurlBackup.exe, --stick\r\n%SYSTEMDRIVE%\\Windows\\System32\\cmd.exe, /c %SYSTEMDRIVE%\\Furl\\sorry.cmd\r\n";
/// Only letters that every code page has.
const SORRY: &str = "@echo off\r\ncls\r\necho.\r\necho   Furl Backup couldn't show its window on this PC.\r\necho.\r\necho   If a restore was running, the drive that you restored to is incomplete, and the\r\necho   PC won't start from it. Your backup is unharmed, and you can start again.\r\necho.\r\necho   Restart the PC from this stick, or make a new one with Furl Backup on another PC.\r\necho.\r\npause\r\n";
fn fill(open: &Path, windows: &Path, program: &Path, report: Report, stop: &StopToken) -> Done {
    let ours = open.join("Furl");
    fs::create_dir_all(&ours).map_err(at("Furl"))?;
    fs::copy(program, ours.join("FurlBackup.exe")).map_err(at(program.display()))?;
    // for a processor without AVX2, and for other kinds of archives
    for library in ["FurlNoAVX2.dll", "7z.dll"] {
        let from = program.with_file_name(library);
        if from.is_file() {
            fs::copy(&from, ours.join(library)).map_err(at(library))?;
        }
    }
    let (from, to) = (windows.join("Fonts"), open.join(r"Windows\Fonts"));
    let hive = open.join(r"Windows\System32\config\SOFTWARE");
    tell("reg.exe", &["load", HIVE, &hive.to_string_lossy()])?;
    let mut done = Ok(());
    for (file, name) in FONTS {
        // those that it has belong to the system, and can't be written over
        if !to.join(file).exists() && from.join(file).is_file() {
            let key = format!(r"{HIVE}\Microsoft\Windows NT\CurrentVersion\Fonts");
            let copied = fs::copy(from.join(file), to.join(file)).map_err(at(file));
            done = copied.and_then(|_| tell("reg.exe", &["add", &key, "/v", name, "/d", file, "/f"]).map(drop));
            if done.is_err() {
                break;
            }
        }
    }
    // it can't be closed as long as the registry of the image is open
    tell("reg.exe", &["unload", HIVE])?;
    done?;
    let image = format!("/Image:{}", open.display());
    // It lives in the one of Microsoft otherwise, and people look at dates there to find the right version. The clock of most PCs says the local time as well.
    if let Some(zone) = drivers::text_in(r"SYSTEM\CurrentControlSet\Control\TimeZoneInformation", "TimeZoneKeyName") {
        _ = dism(&[&image, &format!("/Set-TimeZone:{zone}")]);
    }
    let all = drivers::needed(open);
    for (i, driver) in all.iter().enumerate() {
        go_on(stop)?;
        // one that doesn't go along is no reason for no stick
        _ = dism(&[&image, "/Add-Driver", &format!("/Driver:{}", driver.display())]);
        report(Step::Preparing, 0.5 + 0.2 * (i + 1) as f64 / all.len() as f64);
    }
    report(Step::Preparing, 0.7);
    fs::write(ours.join("sorry.cmd"), SORRY).map_err(at("sorry.cmd"))?;
    fs::write(open.join(r"Windows\System32\winpeshl.ini"), STARTS).map_err(at("winpeshl.ini"))
}
const HIVE: &str = r"HKLM\FurlBackupStick";

/// What a PC starts from before there is a Windows, for EFI and for a BIOS.
fn boot_files(files: &Path, windows: &Path) -> Done {
    let boot = windows.join("Boot");
    let (efi, pcat) = (files.join(r"EFI\Microsoft\Boot"), files.join("boot"));
    fs::copy(boot.join(r"DVD\EFI\boot.sdi"), pcat.join("boot.sdi")).map_err(at("boot.sdi"))?;
    fs::copy(boot.join(r"PCAT\bootmgr"), files.join("bootmgr")).map_err(at("bootmgr"))?;
    // those that this PC starts with every day. Without an EFI partition those that Windows would put there.
    let on_it = started_from().map(|volume| volume.join(r"EFI\Microsoft\Boot"));
    let from = on_it.filter(|x| x.join("bootmgfw.efi").is_file()).unwrap_or_else(|| boot.join("EFI"));
    copy_folder(&from, &efi, &|name| !name.to_ascii_uppercase().starts_with("BCD"))?;
    let name = if cfg!(target_arch = "aarch64") { "bootaa64.efi" } else { "bootx64.efi" };
    fs::copy(from.join("bootmgfw.efi"), files.join(r"EFI\Boot").join(name)).map_err(at("bootmgfw.efi"))?;
    // what a disc starts with looks for it there, see `iso`
    fs::copy(from.join("bootmgr.efi"), files.join("bootmgr.efi")).map_err(at("bootmgr.efi"))?;
    for to in [efi.join("Fonts"), pcat.join("fonts")] {
        if !to.exists() {
            copy_folder(&boot.join("Fonts"), &to, &|_| true)?;
        }
    }
    Ok(())
}
/// The EFI partition that this PC has started from, as Windows has written it down. None on a PC with a BIOS: there it is an ordinary one, on which others may make folders as well.
fn started_from() -> Option<PathBuf> {
    // "\Device\HarddiskVolume1"
    let device = drivers::text_in(r"SYSTEM\Setup", "SystemPartition")?;
    let is_it = |name: &String| device_of(name).is_some_and(|x| x.eq_ignore_ascii_case(&device));
    let volume = PathBuf::from(volumes().ok()?.into_iter().find(is_it)?);
    // FAT, on which only administrators get in as it has no letter
    (!knows_rights(&volume).unwrap_or(true)).then_some(volume)
}
/// What Windows calls a volume inside. `name`: "\\?\Volume{...}\"
fn device_of(name: &str) -> Option<String> {
    let bare = name.trim_start_matches(r"\\?\").trim_end_matches('\\');
    let (bare, mut device) = (bare.encode_utf16().chain([0]).collect::<Vec<u16>>(), [0u16; 300]);
    let n = unsafe { QueryDosDeviceW(bare.as_ptr(), device.as_mut_ptr(), device.len() as u32) };
    let end = device.iter().position(|c| *c == 0).filter(|_| n != 0)?;
    Some(String::from_utf16_lossy(&device[..end]))
}
fn copy_folder(from: &Path, to: &Path, wanted: &dyn Fn(&str) -> bool) -> Done {
    fs::create_dir_all(to).map_err(at(to.display()))?;
    for entry in fs::read_dir(from).map_err(at(from.display()))? {
        let entry = entry.map_err(at(from.display()))?;
        let (name, kind) = (entry.file_name(), entry.file_type().map_err(at(from.display()))?);
        if !wanted(&name.to_string_lossy()) {
            continue;
        }
        if kind.is_dir() {
            copy_folder(&entry.path(), &to.join(&name), wanted)?;
        } else if kind.is_file() {
            // without the attributes: nothing here has to be hidden or to stay as it is
            let bytes = fs::read(entry.path()).map_err(at(entry.path().display()))?;
            fs::write(to.join(&name), bytes).map_err(at(to.display()))?;
        }
    }
    Ok(())
}
/// What the boot manager starts: the recovery environment, out of memory.
fn boot_entry(store: &Path, loader: &str) -> Done {
    let store = store.to_string_lossy();
    tell("bcdedit.exe", &["/createstore", &store])?;
    let set = |words: &[&str]| tell("bcdedit.exe", &[&["/store", &store], words].concat());
    set(&["/create", "{ramdiskoptions}", "/d", "Furl Backup"])?;
    set(&["/set", "{ramdiskoptions}", "ramdisksdidevice", "boot"])?;
    set(&["/set", "{ramdiskoptions}", "ramdisksdipath", r"\boot\boot.sdi"])?;
    // a number of our own, so that nobody has to look for it in what bcdedit says in all languages
    const ENTRY: &str = "{6f1c5a0e-42d7-4b6c-9a51-f0e1b2c3d4e5}";
    set(&["/create", ENTRY, "/d", "Furl Backup", "/application", "osloader"])?;
    let (ram, path) =
        (r"ramdisk=[boot]\sources\boot.wim,{ramdiskoptions}", format!(r"\windows\system32\boot\{loader}"));
    let all = [("device", ram), ("osdevice", ram), ("path", &path), ("systemroot", r"\windows"), ("winpe", "yes")];
    for (name, value) in all.into_iter().chain([("detecthal", "yes")]) {
        set(&["/set", ENTRY, name, value])?;
    }
    set(&["/create", "{bootmgr}", "/d", "Furl Backup"])?;
    set(&["/set", "{bootmgr}", "device", "boot"])?;
    set(&["/set", "{bootmgr}", "default", ENTRY])?;
    set(&["/displayorder", ENTRY])?;
    set(&["/timeout", "0"])?;
    Ok(())
}

// ---- onto the drive

/// From here on everything on the drive is gone. So it is looked at once more, right before. `told`: what somebody has read before he agreed, and nothing else than that may go.
fn onto(told: &Seen, stays: &Stays, files: &Path, report: Report, stop: &StopToken) -> Done {
    const CHANGED: &str =
        "This USB drive isn't there any more, or something on it has changed. Nothing was deleted. Choose it again.";
    let usb = &told.drive;
    let (disk, size) = (format!("select disk {}", usb.number), partition_size(usb.size));
    let orders = [&disk, "clean", "convert mbr", &size, "active", "format quick fs=fat32 label=\"FURL\""].join("\r\n");
    let script = files.with_file_name("orders.txt");
    fs::write(&script, orders + "\r\n").map_err(at("orders.txt"))?;
    // whatever was sent: only one that is offered right now, with the same things on it
    if !usb_drives(stays)?.iter().any(|now| is_as_told(now, told)) {
        return Err(CHANGED.into());
    }
    go_on(stop)?;
    report(Step::Writing, 0.0);
    // that took a while, and for diskpart a drive is only a number
    if !is_still_there(usb) {
        return Err(CHANGED.into());
    }
    tell("diskpart.exe", &["/s", &script.to_string_lossy()])?;
    if !is_still_there(usb) {
        return Err("The USB drive was unplugged while Furl Backup was writing to it. Plug it in and try again.".into());
    }
    let root =
        root_on(usb.number).ok_or("Windows doesn't show the new partition on the USB drive. Try another one.")?;
    let all = all_files(files)?;
    let total = all.iter().map(|x| x.1).sum::<u64>().max(1) as f64;
    for (step, is_writing) in [(Step::Writing, true), (Step::Comparing, false)] {
        let mut before = 0;
        for (name, size) in &all {
            let (from, to) = (files.join(name), root.join(name));
            let share = |x: f64| report(step, (before as f64 + x * *size as f64) / total);
            if is_writing {
                fs::create_dir_all(to.parent().unwrap_or(&root)).map_err(at(name.display()))?;
                copy(&from, &to, &share, stop)?;
            } else {
                compare(&from, &to, &share, stop)?;
            }
            before += size;
        }
        if is_writing {
            // Windows still has all of it in memory. What counts is what comes back from the stick.
            drop(Taken::take(usb.number).map_err(|e| e.to_string())?);
        }
    }
    Ok(())
}
fn partition_size(drive: u64) -> String {
    match drive > LARGEST {
        true => format!("create partition primary size={}", LARGEST >> 20),
        false => "create partition primary".into(),
    }
}
/// The only volume there, as soon as Windows has seen it. It doesn't need a letter.
fn root_on(number: u32) -> Option<PathBuf> {
    for _ in 0..50 {
        let all = volumes().unwrap_or_default();
        let is_its = |name: &String| places_of(name).is_ok_and(|p| p.iter().any(|p| p.disk == number));
        if let Some(name) = all.into_iter().find(is_its) {
            return Some(name.into());
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    None
}
/// Names below the folder, and sizes, always in the same order.
fn all_files(folder: &Path) -> Done<Vec<(PathBuf, u64)>> {
    let (mut all, mut open) = (Vec::new(), vec![PathBuf::new()]);
    while let Some(inside) = open.pop() {
        for entry in fs::read_dir(folder.join(&inside)).map_err(at(inside.display()))? {
            let entry = entry.map_err(at(inside.display()))?;
            let (name, about) = (inside.join(entry.file_name()), entry.metadata().map_err(at(inside.display()))?);
            if about.is_dir() { open.push(name) } else { all.push((name, about.len())) }
        }
    }
    all.sort();
    Ok(all)
}

// ---- files and programs

const PIECE: usize = 4 << 20;
/// A copy that is either there as a whole or not at all. What has the name already stays until then.
fn put(from: &Path, to: &Path, share: &dyn Fn(f64), stop: &StopToken) -> Done {
    let mut name = to.as_os_str().to_os_string();
    name.push(".part");
    let part = PathBuf::from(name);
    let done = copy(from, &part, &|x| share(x / 2.0), stop)
        .and_then(|()| compare(from, &part, &|x| share(0.5 + x / 2.0), stop))
        .and_then(|()| fs::rename(&part, to).map_err(at(to.display())));
    if done.is_err() {
        _ = fs::remove_file(&part);
    }
    done
}
/// It is on the disk when this comes back.
fn copy(from: &Path, to: &Path, share: &dyn Fn(f64), stop: &StopToken) -> Done {
    let mut source = File::open(from).map_err(at(from.display()))?;
    let size = source.metadata().map_err(at(from.display()))?.len();
    let mut target = File::create(to).map_err(at(to.display()))?;
    let (mut piece, mut done) = (vec![0; PIECE], 0);
    loop {
        go_on(stop)?;
        let n = source.read(&mut piece).map_err(at(from.display()))?;
        if n == 0 {
            break;
        }
        target.write_all(&piece[..n]).map_err(at(to.display()))?;
        done += n as u64;
        share(done as f64 / size.max(1) as f64);
    }
    target.sync_all().map_err(at(to.display()))
}
fn compare(a: &Path, b: &Path, share: &dyn Fn(f64), stop: &StopToken) -> Done {
    let differs = || format!("{} isn't what was written. Try another USB drive.", b.display());
    let [mut x, mut y] = [File::open(a).map_err(at(a.display()))?, File::open(b).map_err(at(b.display()))?];
    let size = x.metadata().map_err(at(a.display()))?.len();
    if y.metadata().map_err(at(b.display()))?.len() != size {
        return Err(differs());
    }
    let (mut one, mut two, mut done) = (vec![0; PIECE], vec![0; PIECE], 0);
    while done < size {
        go_on(stop)?;
        let n = (size - done).min(PIECE as u64) as usize;
        x.read_exact(&mut one[..n]).map_err(at(a.display()))?;
        y.read_exact(&mut two[..n]).map_err(at(b.display()))?;
        if one[..n] != two[..n] {
            return Err(differs());
        }
        done += n as u64;
        share(done as f64 / size as f64);
    }
    Ok(())
}
fn windows_folder() -> PathBuf {
    std::env::var_os("SystemRoot").map_or_else(|| r"C:\Windows".into(), PathBuf::from)
}
fn dism(words: &[&str]) -> Done<String> {
    tell("dism.exe", &[&["/English"], words].concat())
}
/// Starts a program of Windows that nobody sees, and waits for it. Somebody is waiting for the stick, so it doesn't run with the lowest priority that the service has.
fn tell(program: &str, words: &[&str]) -> Done<String> {
    let path = windows_folder().join("System32").join(program);
    let mut command = Command::new(path);
    command.args(words).stdin(Stdio::null()).creation_flags(CREATE_NO_WINDOW | NORMAL_PRIORITY_CLASS);
    let said = command.output().map_err(at(program))?;
    let text = String::from_utf8_lossy(&said.stdout).into_owned();
    match said.status.success() {
        true => Ok(text),
        false => {
            let last = text.lines().map(str::trim).rfind(|x| !x.is_empty()).unwrap_or_default().to_string();
            Err(format!(
                "Windows couldn't prepare the USB stick. {program} ended with {}: {last}",
                said.status.code().unwrap_or(-1)
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Room(PathBuf);
    impl Drop for Room {
        fn drop(&mut self) {
            _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn copies_are_compared() {
        let room = Room(std::env::temp_dir().join(format!("furl-make-{}", std::process::id())));
        fs::create_dir_all(room.0.join("a/b")).unwrap();
        let (a, b, stop) = (room.0.join("a/b/one"), room.0.join("two"), StopToken::new());
        let bytes: Vec<u8> = (0..PIECE + 100).map(|i| (i % 251) as u8).collect();
        fs::write(&a, &bytes).unwrap();
        fs::write(room.0.join("a/empty"), "").unwrap();
        let last = std::cell::Cell::new(0.0);
        copy(&a, &b, &|x| last.set(x), &stop).unwrap();
        assert!(last.get() == 1.0 && compare(&a, &b, &|_| {}, &stop).is_ok());
        // one wrong byte, at the very end, and one too few
        let mut wrong = bytes.clone();
        *wrong.last_mut().unwrap() ^= 1;
        for x in [&wrong[..], &bytes[1..]] {
            fs::write(&b, x).unwrap();
            assert!(compare(&a, &b, &|_| {}, &stop).unwrap_err().contains("isn't what was written"));
        }
        let all = all_files(&room.0.join("a")).unwrap();
        assert_eq!(all, [(PathBuf::from(r"b\one"), bytes.len() as u64), ("empty".into(), 0)]);
        copy_folder(&room.0.join("a"), &room.0.join("c"), &|name| name != "empty").unwrap();
        assert!(all_files(&room.0.join("c")).unwrap().len() == 1);
        // what was there before stays until the new one is, and half of one is never left
        put(&a, &b, &|_| {}, &stop).unwrap();
        assert!(fs::read(&b).unwrap() == bytes);
        fs::write(&b, "old").unwrap();
        let halfway = |x: f64| {
            if x > 0.4 {
                stop.stop();
            }
        };
        assert_eq!(put(&a, &b, &halfway, &stop).unwrap_err(), STOPPED);
        assert!(fs::read(&b).unwrap() == b"old" && !room.0.join("two.part").exists());
    }
    #[test]
    fn what_is_said_of_a_drive() {
        let mut drive = DriveInfo {
            path: r"\\.\PhysicalDrive12".into(),
            volumes: vec![(r"E:\".into(), "Photos".into()), (String::new(), String::new())],
            ..Default::default()
        };
        let x = about(&drive, None).unwrap();
        assert!(x.number == 12 && x.volumes == ["E: (Photos)", ""] && its_path(x.number) == drive.path);
        assert!(!x.is_blank && about(&DriveInfo { is_blank: true, ..drive.clone() }, None).unwrap().is_blank);
        drive.path = "C.img".into();
        assert!(about(&drive, None).is_none());
        assert_eq!(in_our_words("This drive is part of a storage pool."), "This drive is part of a storage pool.");
        // what the engine says about an image is said about backups here
        for why in [
            "The image is on this drive.",
            "Furl can't tell whether the image is on this drive. Delete the partitions on the drive first, or copy the image to an ordinary drive.",
        ] {
            assert!(!in_our_words(why).contains("image"), "{why}");
        }
    }
    fn its_path(number: u32) -> PathBuf {
        format!(r"\\.\PhysicalDrive{number}").into()
    }
    /// Before a drive is erased, people hear of everything on it that may be a backup.
    #[test]
    fn what_is_on_a_drive() {
        let room = Room(std::env::temp_dir().join(format!("furl on a drive {}", std::process::id())));
        let (one, two) = (room.0.join("one"), room.0.join("two"));
        for folder in [&one.join(r"Backups\Laptop"), &two] {
            fs::create_dir_all(folder).unwrap();
        }
        let (own, stop) = (Own::default(), StopToken::new());
        let look = |roots: &[PathBuf], is_blank, locked: &Path| {
            let (on_it, why) = look_at(roots, is_blank, &|x| x == locked, &own, &|| stop.stopped());
            assert!(!on_it.has_own);
            (on_it.others, why)
        };
        let nobody = Path::new("");
        assert_eq!(look(&[one.clone(), two.clone()], false, nobody), (vec![], None));
        // files alone, and no image of a PC
        let options =
            furl_engine::CreateOptions { comment: format!("{}{:032x}", crate::run::MARK, 7), ..Default::default() };
        let letter = room.0.join("letter.txt");
        fs::write(&letter, "a letter").unwrap();
        let files = one.join(r"Backups\Laptop\Documents.furl");
        furl_engine::snapshot(&files, &[letter.into()], &options, None, &stop).unwrap();
        // it has a password, or it is damaged
        fs::write(two.join("locked.furl"), &fs::read(&files).unwrap()[..100]).unwrap();
        let names = |all: &[&str]| all.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let both = [one.clone(), two.clone()];
        assert_eq!(look(&both, false, nobody), (names(&["Laptop (Documents)", "locked"]), None));
        // wherever somebody has moved it, and whatever it lies in
        for place in [r"Old\Year\Backups\Laptop", r"Windows\Laptop", r"ProgramData\a\b\c\d\Laptop"] {
            let there = one.join(place).join("Documents.furl");
            fs::create_dir_all(there.parent().unwrap()).unwrap();
            fs::rename(&files, &there).unwrap();
            assert_eq!(look(&both, false, nobody), (names(&["Laptop (Documents)", "locked"]), None), "{place}");
            fs::rename(&there, &files).unwrap();
        }
        // part of it is locked, and that's said beside the rest
        let (found, why) = look(&both, false, &two);
        assert!(found == names(&["Laptop (Documents)"]) && why.unwrap().contains("locked with BitLocker"));
        // Windows shows nothing of it, or can't read it
        assert_eq!(look(&[], true, nobody), (vec![], None));
        for roots in [&[][..], &[room.0.join("gone")]] {
            assert_eq!(look(roots, false, nobody).1.as_deref(), Some(UNREADABLE));
        }
        // whoever has gone back doesn't wait for all of it
        stop.stop();
        assert!(look(&both, false, nobody).1.is_some());
    }
    /// What the engine says for each folder comes together with what was found on the drives themselves.
    #[test]
    fn which_drives_are_offered() {
        let drive = |number: u32, refused: Option<&str>| DriveInfo {
            path: its_path(number),
            model: "Stick".into(),
            serial: format!("S{number}"),
            size: SMALLEST,
            is_usb: true,
            volumes: vec![(format!("{number}:"), String::new())],
            refused: refused.map(Into::into),
            ..Default::default()
        };
        let (on_windows, here) = ("Windows is running from this drive.", "The image is on this drive.");
        let small = DriveInfo { size: SMALLEST - 1, ..drive(7, None) };
        let inside = DriveInfo { is_usb: false, ..drive(8, None) };
        let first = [drive(0, Some(on_windows)), drive(1, None), drive(2, None), drive(3, None), small, inside];
        let first: Vec<DriveInfo> = first.into_iter().chain((4..7).map(|n| drive(n, None))).collect();
        // the first folder is on drive 1, and the second one on drive 2
        let mut others = vec![first.clone(), first.clone()];
        others[0][1].refused = Some(here.into());
        others[1][2].refused = Some(here.into());
        // one has gone meanwhile, and another one has its number
        others[1].retain(|x| x.path != its_path(5));
        others[1].push(DriveInfo { serial: "another".into(), ..drive(5, None) });
        let looked = std::cell::RefCell::new(Vec::new());
        let look = |x: &DriveInfo| {
            looked.borrow_mut().push(x.serial.clone());
            let on_it = |has_own, others: &[&str]| OnIt {
                has_own,
                others: others.iter().map(|x| x.to_string()).collect(),
                missed: None,
            };
            match &x.serial[..] {
                "S3" => (on_it(true, &[]), None),
                "S4" => (on_it(false, &["Laptop (Daily)"]), None),
                "S6" => (on_it(false, &[]), Some("nobody knows".into())),
                _ => Default::default(),
            }
        };
        let all = put_together(&first, &others, &|x| x.is_usb, &look);
        let said = |n: u32| {
            let x = all.iter().find(|x| x.drive.number == n)?;
            Some((x.drive.refused.as_deref(), x.backups.len(), x.unsure.as_deref()))
        };
        assert_eq!(said(0), Some((Some(on_windows), 0, None)));
        for n in [1, 2] {
            assert_eq!(said(n), Some((Some("Your backups go to this drive."), 0, None)), "drive {n}");
        }
        assert_eq!(said(3), Some((Some("There are backups of this PC on this drive."), 0, None)));
        assert_eq!((said(4), said(6)), (Some((None, 1, None)), Some((None, 0, Some("nobody knows")))));
        assert_eq!([said(5), said(7), said(8)], [None; 3], "gone, too small, and no USB drive");
        assert_eq!(*looked.borrow(), ["S3", "S4", "S6"], "nobody waits for those that stay anyway");
        // without any folder there is only what Windows says, and what is on them
        assert_eq!(put_together(&first, &[], &|x| x.is_usb, &look).len(), 7);

        let (plain, with) =
            (all.iter().find(|x| x.drive.number == 6).unwrap(), all.iter().find(|x| x.drive.number == 4).unwrap());
        assert!(is_as_told(plain, plain) && is_as_told(with, with));
        // somebody has read less than there is now, or of another drive
        assert!(!is_as_told(with, &Seen { backups: Vec::new(), ..with.clone() }));
        assert!(!is_as_told(plain, &Seen { unsure: None, ..plain.clone() }) && !is_as_told(plain, with));
        assert!(is_as_told(&Seen { backups: Vec::new(), ..with.clone() }, with), "one is gone");
        let stays = Seen { drive: UsbDrive { refused: Some("x".into()), ..with.drive.clone() }, ..with.clone() };
        assert!(!is_as_told(&stays, &stays));
    }
    /// In each language of Windows it says something else around it.
    #[test]
    fn where_the_recovery_environment_is() {
        let said = |status: &str, at: &str| {
            format!(
                "Windows Recovery Environment (Windows RE) and system reset configuration\r\nInformation:\r\n\r\n    {status}\r\n    {at}\r\n    Boot Configuration Data (BCD) identifier: 6f1c5a0e\r\n    Recovery image location:\r\n    Recovery image index:      0\r\n\r\nREAGENTC.EXE: Operation Successful.\r\n"
            )
        };
        let place = r"\\?\GLOBALROOT\device\harddisk0\partition4\Recovery\WindowsRE";
        for (status, before) in [
            ("Windows RE status:         Enabled", "Windows RE location:       "),
            ("Windows RE-Status:          Enabled", "Windows RE-Speicherort:     "),
            ("Windows RE \u{fffd}\u{fffd}\u{fffd}:   Enabled", "Windows RE \u{fffd}\u{fffd}:     "),
        ] {
            assert_eq!(place_in(&said(status, &format!("{before}{place}"))), Some(place.into()), "{before}");
            assert_eq!(place_in(&said(status, before)), None, "switched off");
        }
        assert_eq!(place_in(r"image: C:\Recovery\WindowsRE"), None);
    }
    #[test]
    fn how_drives_are_called() {
        assert_eq!(shown(r"E:\", "Photos"), "E: (Photos)");
        assert_eq!([shown(r"E:\", ""), shown("", "Photos"), shown("", "")], ["E:", "Photos", ""]);
        // what Windows can't format with FAT is not asked of it
        assert_eq!(partition_size(64 << 30), "create partition primary size=32768");
        assert_eq!(partition_size(16 << 30), "create partition primary");
    }
}
