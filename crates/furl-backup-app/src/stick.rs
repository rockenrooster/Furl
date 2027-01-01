//! The program on the USB stick, in Windows' recovery environment: it runs as the system, nobody is signed in, and nothing outlives a restart.
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use furl_backup::{AT_FIRST, Persistence};
use furl_engine::{
    DriveInfo, Errc, Error, Progress, ProgressFn, RestoreInfo, RestoreOptions, StopToken, drives, restore,
};
use windows_sys::Win32::Storage::FileSystem::{GetLogicalDrives, GetVolumeInformationW};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::make::look_through;
use crate::reach::{Opened, Typed, away_of, volume_of};
use crate::rescue::{
    Ask, Away, Disk, Failure, Found, Helper, Own, Plan, Visit, Wish, disks_in, is_the_stick, look_in, of_backups,
};
use crate::{bitlocker, find, notes, shares, window};

/// How the stick starts this program.
pub const STICK: &str = "--stick";
/// In place of the name of a drive, which nobody can read then.
const LOCKED: &str = "locked with BitLocker";
/// So long do servers have to answer.
const LISTEN: Duration = Duration::from_secs(3);

/// The window itself, and after it the error with which the one before has ended.
pub const WINDOW: &str = "--stick-window";
/// How everything goes is written down on the stick, if it can be written to, for whoever looks for the reason if something goes wrong. It has no names in it, see `notes`.
const LOG: &str = "Furl Backup stick.log";

/// When this process ends, the recovery environment restarts the PC without a word, also in the middle of a restore. So it only looks after the window, which is a process of its own, and nothing that goes wrong in there ends this one.
pub fn run() -> ! {
    // Starts the network, as the recovery environment does for its own programs. That takes some seconds, and nobody has to wait for it who has a drive with backups.
    _ = std::thread::Builder::new().name("furl network".into()).spawn(|| tell("wpeinit.exe", &[]));
    _ = std::thread::Builder::new().name("furl notes".into()).spawn(|| {
        note(&notes::pc());
        notes::drives().iter().for_each(|x| note(x));
    });
    let (mut error, mut in_vain) = (None, 0);
    while in_vain < 3 {
        let begun = Instant::now();
        let ended = window_after(error.as_deref()).and_then(|mut window| window.wait());
        error = Some(match ended {
            // somebody has closed it, and has read before that the PC restarts then
            Ok(status) if status.success() => restart(),
            Ok(status) => format!("{:X}", status.code().unwrap_or(-1)),
            Err(e) => e.raw_os_error().unwrap_or(-1).to_string(),
        });
        note(&format!("the window has ended with error {}", error.as_deref().unwrap_or_default()));
        // one that can't even be shown is not tried for ever
        in_vain = if begun.elapsed() < Duration::from_secs(20) { in_vain + 1 } else { 0 };
    }
    // what stands behind this program in winpeshl.ini says that it didn't work, see `make`
    std::process::exit(1)
}
fn window_after(error: Option<&str>) -> std::io::Result<Child> {
    Command::new(std::env::current_exe()?).arg(WINDOW).args(error).spawn()
}
pub fn show(error: Option<String>) -> ! {
    std::panic::set_hook(Box::new(|info| note(&info.to_string())));
    window::open_rescue(Arc::new(Stick { error, ..Default::default() }))
}
fn restart() -> ! {
    tell("wpeutil.exe", &["reboot"]);
    // it takes a moment, and if it doesn't work, the recovery environment does it as soon as nothing runs any more
    std::thread::sleep(Duration::from_secs(30));
    std::process::exit(0)
}
/// It is on the stick when this comes back: whatever comes next may be the last thing that happens.
pub fn note(what: &str) {
    let Some(root) = roots().into_iter().find(|root| is_the_stick(root)) else { return };
    let log = std::fs::File::options().create(true).append(true).open(root.join(LOG));
    _ = log.and_then(|mut log| {
        let now = crate::office::time();
        let [year, month, day, hour, minute] = furl_engine::local_date(now).unwrap_or_default();
        let second = now / 10_000_000 % 60;
        let version = furl_engine::VERSION;
        writeln!(log, "{year}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} {version} {what}")?;
        log.sync_all()
    });
}
/// Starts a program of Windows that nobody sees, and waits for it.
fn tell(program: &str, words: &[&str]) -> bool {
    Command::new(program).args(words).creation_flags(CREATE_NO_WINDOW).output().is_ok_and(|x| x.status.success())
}
fn lock<T>(x: &Mutex<T>) -> MutexGuard<'_, T> {
    x.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct Stick {
    /// With which the window before this one has ended.
    error: Option<String>,
    /// The server that somebody has typed a code for. It stays until there is another one, so that nobody needs a new code after something has gone wrong.
    visit: Mutex<Option<Arc<Visit>>>,
    typed: Mutex<Vec<Typed>>,
    /// A backup that is a file is gone for a moment: where that was, and whether somebody waits for it.
    place: Mutex<Option<Away>>,
    is_waiting: Arc<AtomicBool>,
}
impl Stick {
    /// When the backup was gone during a restore, and for how long.
    fn note_gaps(&self, is_over: &AtomicBool) {
        let mut gone = None;
        while !is_over.load(Relaxed) {
            match (self.is_trying_again(), gone) {
                (Some(what), None) => {
                    note(&format!("the backup on {} is gone", notes::place(what)));
                    gone = Some(Instant::now());
                }
                (None, Some(since)) => {
                    note(&format!("the backup is there again after {:.1} s", since.elapsed().as_secs_f64()));
                    gone = None;
                }
                _ => {}
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    /// So that this archive can be read, for as long as the result is there.
    fn open(&self, archive: &Path, stop: &StopToken) -> furl_engine::Result<Opened> {
        let visit = lock(&self.visit).clone().filter(|x| x.has(archive));
        if let Some(visit) = visit {
            return visit.open(archive, stop);
        }
        *lock(&self.place) = Some(away_of(archive));
        let how = Persistence { is_trying: self.is_waiting.clone(), ..Persistence::new(stop) };
        Opened::lasting(archive, lock(&self.typed).clone(), how)
    }
}
impl Stick {
    fn search_folder(&self, folder: &str, user: &str, password: &str) -> Result<Found, String> {
        let path = Path::new(folder);
        if folder.starts_with(r"\\") && !(user.is_empty() && password.is_empty()) {
            shares::visit(path, user, password)?;
            lock(&self.typed).push(Typed::Share(path.into(), user.into(), password.into()));
        }
        if let Some(pc) = shares::is_closed(path) {
            return Err(format!("{pc} needs a user name and a password."));
        }
        if let Err(e) = std::fs::read_dir(path) {
            return Err(format!("Windows can't open this folder: {e}"));
        }
        let mut found = look_in(path, &StopToken::new());
        put(&mut found, folder);
        Ok(found)
    }
    fn search_server(&self, address: &str, code: &str, unknown: &dyn Fn(), stop: &StopToken) -> Result<Found, String> {
        let mut visit = Visit::within(AT_FIRST, address, code, unknown, stop)?;
        put(&mut visit.found, host_in(address));
        let found = visit.found.clone();
        *lock(&self.visit) = Some(Arc::new(visit));
        Ok(found)
    }
}
fn noted(place: &str, began: Instant, found: &Result<Found, String>, typed: &[&str]) {
    let said = match found {
        Ok(found) => format!("{} backups, {} that can't be read", found.backups.len(), found.unreadable.len()),
        Err(why) => notes::without_names(why, typed),
    };
    note(&format!("searching {place} took {:.1} s: {said}", began.elapsed().as_secs_f64()));
}
/// "E:\" and so on, without the drive that the recovery environment itself lies on, which is only in memory.
fn roots() -> Vec<PathBuf> {
    let there = unsafe { GetLogicalDrives() };
    let own = std::env::var("SystemDrive").unwrap_or_default();
    let all = (0..26).filter(|i| there >> i & 1 != 0).map(|i| format!("{}:", (b'A' + i) as char));
    all.filter(|x| !x.eq_ignore_ascii_case(&own)).map(|x| PathBuf::from(x + "\\")).collect()
}
/// "E: (Backups)"
fn called(root: &Path) -> String {
    let letter = root.to_string_lossy().trim_end_matches('\\').to_string();
    let wide: Vec<u16> = root.to_string_lossy().encode_utf16().chain([0]).collect();
    let (mut label, none) = ([0u16; 261], std::ptr::null_mut());
    let to = label.as_mut_ptr();
    let asked = unsafe { GetVolumeInformationW(wide.as_ptr(), to, 260, none, none, none, std::ptr::null_mut(), 0) };
    let label = String::from_utf16_lossy(&label[..label.iter().position(|c| *c == 0).unwrap_or(0)]);
    if asked == 0 || label.is_empty() { letter } else { format!("{letter} ({label})") }
}
/// Without the port. An address of the newer kind has colons of its own: "fe80::1", or "[fe80::1]:47820" with a port.
fn host_in(address: &str) -> &str {
    if let Some((host, _)) = address.strip_prefix('[').and_then(|x| x.split_once(']')) {
        return host;
    }
    match address.split_once(':') {
        Some((host, port)) if !port.contains(':') => host,
        _ => address,
    }
}
fn put(found: &mut Found, place: &str) {
    found.backups.iter_mut().for_each(|x| x.place = place.into());
    found.not_all.iter_mut().for_each(|x| *x = place.into());
}
impl Helper for Stick {
    fn what_happened(&self) -> Option<String> {
        self.error.as_ref().map(|error| {
            format!("Furl Backup ended unexpectedly (error {error}). If a restore was running, the drive that you restored to is incomplete, and the PC won't start from it. Your backup is unharmed. You can start again below.")
        })
    }
    fn on_drives(&self, stop: &StopToken) -> Found {
        let (mut all, began) = (Found::default(), Instant::now());
        for root in roots().into_iter().filter(|root| !is_the_stick(root)) {
            if bitlocker::is_locked(&root) {
                all.locked.push(root.to_string_lossy().trim_end_matches('\\').into());
                continue;
            }
            let mut found = look_in(&root, stop);
            put(&mut found, &called(&root));
            all.backups.append(&mut found.backups);
            all.unreadable.append(&mut found.unreadable);
            all.not_all.append(&mut found.not_all);
        }
        note(&format!(
            "searched all drives in {:.1} s: {} backups, {} that can't be read, {} locked drives, {} not searched in full",
            began.elapsed().as_secs_f64(),
            all.backups.len(),
            all.unreadable.len(),
            all.locked.len(),
            all.not_all.len()
        ));
        // somebody has typed a code for these, and they are as good as before
        if let Some(visit) = &*lock(&self.visit) {
            all.backups.extend_from_slice(&visit.found.backups);
            all.unreadable.extend_from_slice(&visit.found.unreadable);
        }
        all.sort();
        all
    }
    fn unlock(&self, drive: &str, secret: &str) -> Result<(), String> {
        let done = bitlocker::unlock(drive, secret);
        note(&format!("unlocking a drive: {}", done.as_ref().map_or_else(|why| &why[..], |()| "done")));
        done?;
        lock(&self.typed).extend(volume_of(drive).map(|volume| Typed::Drive(volume, secret.into())));
        Ok(())
    }
    fn servers(&self) -> Vec<(String, String)> {
        find::servers(LISTEN)
    }
    fn in_folder(&self, folder: &str, user: &str, password: &str) -> Result<Found, String> {
        let (began, found) = (Instant::now(), self.search_folder(folder, user, password));
        let typed = [folder, user, password, &notes::pc_in(Path::new(folder))];
        noted("a shared folder", began, &found, &typed);
        found
    }
    fn on_server(&self, address: &str, code: &str, unknown: &dyn Fn(), stop: &StopToken) -> Result<Found, String> {
        let (began, found) = (Instant::now(), self.search_server(address, code, unknown, stop));
        noted("a backup server", began, &found, &[address, host_in(address), code]);
        found
    }
    fn disks(&self, archive: &Path, version: u32) -> Result<Vec<Disk>, String> {
        let stop = StopToken::new();
        let there = self.open(archive, &stop).map_err(|e| Failure::from(e).why)?;
        disks_in(&there.path, version, &stop).map_err(|e| Failure::from(e).why)
    }
    fn drives(&self, archive: &Path) -> Result<Vec<DriveInfo>, String> {
        let there = self.open(archive, &StopToken::new()).map_err(|e| Failure::from(e).why)?;
        let mut all = drives(&there.path).map_err(|e| Failure::from(e).why)?;
        all.iter_mut().filter_map(|d| d.refused.as_mut()).for_each(|why| *why = of_backups(why));
        for (path, label) in all.iter_mut().flat_map(|d| &mut d.volumes) {
            if !path.is_empty() && bitlocker::is_locked(Path::new(path)) {
                *label = LOCKED.into();
            }
        }
        // nobody wants to restore a PC onto the stick
        all.retain(|d| !d.volumes.iter().any(|(path, _)| !path.is_empty() && is_the_stick(Path::new(path))));
        Ok(all)
    }
    fn restore(
        &self, wish: &Wish, ask: Ask<'_>, progress: ProgressFn<'_>, stop: &StopToken,
    ) -> Result<RestoreInfo, Failure> {
        let there = self.open(&wish.archive, stop)?;
        // First only how it would be: the engine keeps a question for as long as it likes, and this one has to be answered by somebody who sits in front of the window.
        let seen: Arc<Mutex<Option<RestoreInfo>>> = Arc::default();
        let its = seen.clone();
        let look = Arc::new(move |plan: &RestoreInfo| {
            *lock(&its) = Some(plan.clone());
            false
        });
        let options = RestoreOptions { version: Some(wish.version), confirm: look, ..Default::default() };
        let said = restore(&there.path.join(&wish.disk.file), &wish.drive, &options, None, stop);
        // somebody may think about it for an hour, and no server has to wait for that
        drop(there);
        let Some(plan) = lock(&seen).take() else {
            note(&format!("no restore: {}", said.as_ref().map_or_else(notes::error, |_| "nobody was asked".into())));
            return Err(said.err().map_or_else(|| "Nobody was asked.".into(), Failure::from));
        };
        // Only now, and only this drive: the list of backups has nothing in it that isn't of a whole PC, and nobody has to have waited for it.
        let (on_it, unsure) = plan
            .drive
            .as_ref()
            .map_or_else(Default::default, |drive| look_through(drive, &Own::default(), &|| stop.stopped()));
        if !ask(&Plan { info: plan.clone(), backups: on_it.others, unsure }) {
            return Err("Cancelled.".into());
        }
        let there = self.open(&wish.archive, stop).map_err(Failure::before_writing)?;
        // Only if it is still exactly what somebody has agreed to. Before the engine has asked that, it doesn't touch the drive.
        let (agreed, is_same) = (plan.clone(), Arc::new(Mutex::new(None)));
        let its = is_same.clone();
        let confirm = Arc::new(move |now: &RestoreInfo| {
            *lock(&its).insert((&now.drive, &now.partitions) == (&agreed.drive, &agreed.partitions))
        });
        let options = RestoreOptions { confirm, ..options };
        let (steps, began, is_over) = (notes::Steps::default(), Instant::now(), AtomicBool::new(false));
        let from = match lock(&self.visit).as_ref().filter(|x| x.has(&wish.archive)) {
            Some(_) => Away::Server,
            None => lock(&self.place).unwrap_or(Away::Drive),
        };
        note(&notes::chosen(from, &plan));
        let report = |p: &Progress| {
            steps.news(p, &note);
            progress(p);
        };
        let done = std::thread::scope(|scope| {
            _ = std::thread::Builder::new().spawn_scoped(scope, || self.note_gaps(&is_over));
            let done = restore(&there.path.join(&wish.disk.file), &wish.drive, &options, Some(&report), stop);
            is_over.store(true, Relaxed);
            done
        });
        steps.end(&note);
        let said = done.as_ref().map_or_else(notes::error, |_| "restored".into());
        note(&format!("the restore ends after {} s: {said}", began.elapsed().as_secs()));
        done.map_err(|e| {
            const CHANGED: &str = "The drives of this PC aren't the same any more, so try again.";
            match *lock(&is_same) {
                None => Failure::before_writing(e),
                Some(false) => Failure::before_writing(Error::new(Errc::Io, CHANGED, "")),
                Some(true) => e.into(),
            }
        })
    }
    fn is_trying_again(&self) -> Option<Away> {
        let server = lock(&self.visit).as_ref().is_some_and(|x| x.is_trying_again()).then_some(Away::Server);
        server.or_else(|| lock(&self.place).filter(|_| self.is_waiting.load(Relaxed)))
    }
    fn restart(&self) {
        // the process that looks after this one does it
        std::process::exit(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        let all = ["attic", "attic:47820", "10.0.0.2:47820", "fe80::1", "[fe80::1]:47820", "[fe80::1]"].map(host_in);
        assert_eq!(all, ["attic", "attic", "10.0.0.2", "fe80::1", "fe80::1", "fe80::1"]);
    }
}
