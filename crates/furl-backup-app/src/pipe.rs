//! The way between the window and the service: a named pipe that only people who are signed in on this PC can open. One request for each connection.
//!
//! **The service believes nothing that the window says about itself.** Windows tells it whose program is at the other end, and only administrators who have said yes to Windows may change something. Otherwise
//! every program that runs in somebody's name could take the backups away, and the service could be told to read or write what that person must not.
//!
//! The window doesn't believe everything either: another program could have made a pipe of this name before the service did, and say that all is well. So the window asks Windows whose pipe it is, and never
//! lends its rights to whoever answers (`SECURITY_IDENTIFICATION`).
//!
//! There is one more thing that a window can ask for: to read a backup on a server (`to_read`). Then the connection stays, and the window says on it what it would say to the server (`furl_backup::pass`). It is nobody's business but that of the service which archive that is, and with which key.
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use furl_backup::{Far, Link, pass};
use furl_engine::archive::io::asked_by;
use furl_engine::{Errc, Error, StopToken};
use serde_json::{Value, json};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
    SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::IO::CancelSynchronousIo;
use windows_sys::Win32::System::Pipes::*;
use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};
use windows_sys::core::w;

use crate::log;
use crate::model::{Answer, Backend, Command, View, Warning};
use crate::readers::{IDLE, Reading};
use crate::said;

pub const NAME: &str = r"\\.\pipe\FurlBackup";
/// The same for the service that keeps the backups of other PCs.
pub const SERVER: &str = r"\\.\pipe\FurlBackupServer";
/// To read and write, and nothing else: with `GENERIC_WRITE` everybody could also make another end of this pipe and answer in place of the service.
const RIGHTS: u32 = 0x0012_019b;
/// People who are signed in here, and everything for the system, administrators and whoever has made it. Everybody else, and every other PC, is left out.
const WHO: *const u16 = w!("D:P(A;;0x12019b;;;IU)(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)");
/// A view of some thousand files that could not be read. A command is much shorter, but a profile can have many folders.
const MOST_ANSWER: usize = 16 << 20;
const MOST_ASKED: usize = 1 << 20;
/// Whoever says nothing for so long has to come again.
const PATIENCE: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });
/// So long does the service try to reach a server for somebody who reads, whatever he says.
const SHORTEST: Duration = Duration::from_secs(1);
const LONGEST: Duration = Duration::from_secs(30);
/// So long does a window wait if all ends are in use.
const FOR_A_TURN: Duration = Duration::from_secs(10);
/// For an answer of the service that keeps the backups of other PCs. It looks into all their folders for that.
const LONGEST_ANSWER: Duration = Duration::from_secs(60);
/// What the icon says when it looks.
const ICON: &str = "icon";
/// So many can be connected at a time.
const MOST: u32 = 16;

/// Whether only administrators may do that. Everybody may look, and make a backup that is there already. Whoever has set one up may also stop it. Nobody else: a program could stop all of them again and again.
pub fn needs_rights(command: &Command) -> bool {
    !matches!(command, Command::BackUpNow { .. })
}

// ---- in the service

/// What somebody without the rights of an administrator gets to see. With the code he could connect a PC of his, and the names of files can be those of other people. With the number of a backup he could make an archive that looks like
/// that of the backup, and the service would add everybody's files to it.
fn for_everybody(mut view: View, who: &str) -> View {
    for x in &mut view.backups {
        x.may_stop = x.profile.reader == who;
        x.skipped.clear();
        x.links.clear();
        x.test.iter_mut().filter_map(|x| x.flaw.as_mut()).for_each(|x| x.files.clear());
        (x.profile.owner, x.profile.job) = (0, 0);
    }
    if let Some(keeps) = &mut view.keeps {
        if let Some(why) = keeps.deletion.as_mut().and_then(|x| x.failed.as_mut()) {
            *why = "Administrators can see what's wrong.".into();
        }
        (keeps.code, keeps.code_for) = (None, None);
        for pc in &mut keeps.pcs {
            // that names a file
            if let Some(Warning::Damaged { why, .. }) = &mut pc.warning {
                *why = "Administrators can see what's wrong.".into();
            }
        }
    }
    view
}
/// Does what it is asked to. `may_change`: for the view. `who`: whoever asks (SID). What is not allowed doesn't get here.
pub trait Desk: Send + Sync + 'static {
    fn look(&self, may_change: bool) -> View;
    /// The same for the icon beside the clock. It asks all day long, whether anybody is there or not.
    fn look_for_icon(&self, may_change: bool) -> View {
        self.look(may_change)
    }
    fn act(&self, command: Command, who: &str) -> Answer;
    /// Whether he has set up this backup.
    fn is_his(&self, _id: u32, _who: &str) -> bool {
        false
    }
    /// A backup on a server, for somebody who may read it. `Errc::NotFound` if it may help to ask once more. `patience`: to reach the server.
    fn to_read(&self, _id: u32, _who: &str, _patience: Duration) -> furl_engine::Result<(Far, Reading)> {
        Err(Errc::Unsupported.into())
    }
}

/// An end of the pipe that nobody has opened so far. `is_first`: an error if there is one of this name already, which is none of ours then.
fn make(name: &str, is_first: bool) -> io::Result<OwnedHandle> {
    let mut rights = null_mut();
    if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(WHO, SDDL_REVISION_1, &mut rights, null_mut()) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    let who = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: rights,
        bInheritHandle: 0,
    };
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let open = PIPE_ACCESS_DUPLEX | if is_first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
    let kind = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
    let made = unsafe { CreateNamedPipeW(name.as_ptr(), open, kind, MOST, 1 << 16, 1 << 16, 0, &who) };
    let failed = io::Error::last_os_error();
    unsafe { LocalFree(rights) };
    if made == INVALID_HANDLE_VALUE { Err(failed) } else { Ok(unsafe { OwnedHandle::from_raw_handle(made) }) }
}
/// Lets windows in, each in a thread of its own, until `stop_listening`. An error if there can't be a pipe.
pub fn listen(name: &str, desk: &Arc<impl Desk>, stop: &AtomicBool) -> io::Result<()> {
    let mut next = make(name, true)?;
    loop {
        // somebody can have come before anybody waited for him
        let has_come = unsafe { ConnectNamedPipe(next.as_raw_handle(), null_mut()) } != 0
            || io::Error::last_os_error().raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32);
        // There is always one end that waits, or somebody else could make one of this name. If all are in use, or there is no memory, that is over soon.
        let there = loop {
            if stop.load(Ordering::Acquire) {
                return Ok(());
            }
            match make(name, false) {
                Ok(more) => break std::mem::replace(&mut next, more),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        };
        if has_come {
            let desk = desk.clone();
            // without memory for a thread he has to come again
            _ = std::thread::Builder::new().name("furl window".into()).spawn(move || welcome(there, &*desk));
        }
    }
}
/// Ends `listen`. Whoever is connected gets a while to take his answer, but not longer: somebody can read a backup for hours, and the service has to end all the same.
pub fn stop_listening(name: &str, stop: &AtomicBool) {
    stop.store(true, Ordering::Release);
    let until = Instant::now() + PATIENCE;
    // It may wait for somebody. If all ends are in use it may have looked at `stop` just before, and begins to wait a moment later. So this knocks until it gets in, or nobody is there any more.
    while open(name).is_err_and(|e| e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn welcome(there: OwnedHandle, desk: &impl Desk) -> io::Result<()> {
    let mut there = File::from(there);
    let asked = in_time(PATIENCE, || receive(&mut there, MOST_ASKED))?;
    let (is_administrator, who) = who_is_there(&there)?;
    if let Some(id) = asked.get("read") {
        let id = id.as_u64().and_then(|id| u32::try_from(id).ok()).ok_or(ErrorKind::InvalidData)?;
        let patience = Duration::from_secs(asked["seconds"].as_u64().unwrap_or_default()).clamp(SHORTEST, LONGEST);
        return let_read(there, desk, id, patience, is_administrator, &who);
    }
    let answer = match (asked.get("look"), said::command(&asked["act"])) {
        (Some(from), _) => {
            let view = if from == ICON { desk.look_for_icon(is_administrator) } else { desk.look(is_administrator) };
            said::view_to_json(&if is_administrator { view } else { for_everybody(view, &who) })
        }
        (None, Some(command @ (Command::Stop { id } | Command::History { id } | Command::BackUpAndKeep { id })))
            if !is_administrator && !desk.is_his(id, &who) =>
        {
            let why = match command {
                Command::Stop { .. } => "Only administrators and the person who set up this backup can stop it.",
                Command::BackUpAndKeep { .. } => {
                    "Only administrators and the person who set up this backup can keep a version."
                }
                // the names of files can be in there
                _ => "Only administrators and the person who set up this backup can see its history.",
            };
            said::answer_to_json(&Answer::No(why.into()))
        }
        (None, Some(command))
            if needs_rights(&command)
                && !is_administrator
                && !matches!(
                    command,
                    Command::Stop { .. } | Command::History { .. } | Command::BackUpAndKeep { .. }
                ) =>
        {
            said::answer_to_json(&Answer::No("Only administrators can change backups.".into()))
        }
        (None, Some(command)) => {
            // otherwise anybody could fill the drive with versions that never go
            let command = match command {
                Command::BackUpNow { id } if is_administrator || desk.is_his(id, &who) => Command::BackUpAndKeep { id },
                command => command,
            };
            let word = said::word_for(&command);
            let answer = desk.act(command, &who);
            let no = if let Answer::No(why) = &answer { format!(", and can't, {why}") } else { String::new() };
            // whoever only looks changes nothing
            if !["show the history", "list the versions"].contains(&&word[..]) {
                let text = format!("is asked to {word}{no}");
                if is_administrator { log::note(&text) } else { log::note_rarely(&word, &text) }
            }
            said::answer_to_json(&answer)
        }
        (None, None) => return Err(ErrorKind::InvalidData.into()),
    };
    in_time(PATIENCE, || send(&mut there, &answer).and_then(|()| there.sync_all())) // until he has read it
}
/// Lets somebody read a backup on a server, until he hangs up, asks for nothing for a while, or has to go.
fn let_read(
    mut there: File, desk: &impl Desk, id: u32, patience: Duration, is_administrator: bool, who: &str,
) -> io::Result<()> {
    let found = if is_administrator || desk.is_his(id, who) {
        desk.to_read(id, who, patience)
    } else {
        let why = "Only administrators and the person who set up this backup can open it.";
        Err(Error::new(Errc::AccessDenied, why, ""))
    };
    let answer = match &found {
        Ok(_) => json!("done"),
        Err(e) => json!({ "no": e.to_string(), "again": e.code == Errc::NotFound }),
    };
    match &found {
        // whoever has no rights can ask for any number, and the log remembers what it has said about each
        Err(e) if e.code == Errc::AccessDenied => {
            log::note_change("refused", &format!("somebody can't open a backup to read it, {e}"));
        }
        // a window asks again and again
        Err(e) => log::note_change(&format!("read {id}"), &format!("backup {id} can't be opened to be read, {e}")),
        Ok(_) => {}
    }
    in_time(PATIENCE, || send(&mut there, &answer))?;
    // without an answer there is nothing to read, and this waits until he has heard why
    let Ok((far, reading)) = found else { return in_time(PATIENCE, || there.sync_all()) };
    let limits = Limits { has_to_go: reading.stop(), until: Instant::now() + PATIENCE };
    let mut line = Line { there, watch: Watch::new()?, limits: Some(limits), is_waiting: false };
    let done = pass(&mut line, &far, |bytes| reading.asks(bytes));
    // nobody may hear that he is gone before the server knows
    drop(far);
    drop(reading);
    done
}
/// A pipe for as long as somebody reads through it, at either end.
struct Line {
    there: File,
    watch: Watch,
    /// In the service. At the other end only the job that reads says when it is over.
    limits: Option<Limits>,
    /// Nobody has said anything since the last answer.
    is_waiting: bool,
}
struct Limits {
    has_to_go: StopToken,
    /// Until then the window has to have said all that it wants to say now, or to have taken an answer.
    until: Instant,
}
impl Line {
    fn give(&mut self, time: Duration) {
        self.limits.iter_mut().for_each(|x| x.until = Instant::now() + time);
    }
    fn during<T>(&self, act: impl FnOnce(&File) -> io::Result<T>) -> io::Result<T> {
        let is_over: IsOver = match &self.limits {
            Some(Limits { has_to_go, until }) => {
                let (has_to_go, until) = (has_to_go.clone(), *until);
                Box::new(move || has_to_go.cancelled() || Instant::now() >= until)
            }
            None => {
                let job = asked_by();
                Box::new(move || job.cancelled())
            }
        };
        self.watch.during(is_over, || act(&self.there))
    }
}
impl Read for Line {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        if self.is_waiting {
            self.give(IDLE);
        }
        let n = self.during(|mut there| there.read(to))?;
        if std::mem::take(&mut self.is_waiting) {
            self.give(PATIENCE); // for the rest of it
        }
        Ok(n)
    }
}
impl Write for Line {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if !self.is_waiting {
            self.give(PATIENCE);
        }
        self.is_waiting = true;
        self.during(|mut there| there.write(data))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
type IsOver = Box<dyn Fn() -> bool + Send>;
/// A thread that waits for something just now, and whether anybody still wants that.
type Waits = (OwnedHandle, IsOver);
/// Ends what threads read or write on a line, one at a time, when nobody wants it any more. Nobody else can do that: Windows lets them wait for ever.
struct Watch {
    now: Arc<Mutex<Option<Waits>>>,
    is_over: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl Watch {
    /// So soon does somebody notice.
    const PACE: Duration = Duration::from_millis(50);

    fn new() -> io::Result<Self> {
        let (now, is_over) = (Arc::<Mutex<Option<Waits>>>::default(), Arc::<AtomicBool>::default());
        let (its, ends) = (now.clone(), is_over.clone());
        let watch = move || {
            while !ends.load(Ordering::Acquire) {
                // as long as this has the lock, it is still the same that the thread waits for
                if let Some((thread, is_over)) = &*lock(&its)
                    && is_over()
                {
                    unsafe { CancelSynchronousIo(thread.as_raw_handle()) };
                }
                std::thread::park_timeout(Self::PACE);
            }
        };
        let thread = std::thread::Builder::new().name("furl watch".into()).spawn(watch)?;
        Ok(Self { now, is_over, thread: Some(thread) })
    }
    fn during<T>(&self, is_over: IsOver, act: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        if is_over() {
            return Err(ErrorKind::TimedOut.into());
        }
        *lock(&self.now) = Some((this_thread()?, is_over));
        let done = act();
        *lock(&self.now) = None;
        done
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        self.is_over.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            _ = thread.join();
        }
    }
}
fn lock<T>(x: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    x.lock().unwrap_or_else(PoisonError::into_inner)
}
/// For others, who want to end what it waits for.
fn this_thread() -> io::Result<OwnedHandle> {
    unsafe {
        let (mut me, process) = (null_mut(), windows_sys::Win32::System::Threading::GetCurrentProcess());
        if DuplicateHandle(process, GetCurrentThread(), process, &mut me, 0, 0, DUPLICATE_SAME_ACCESS) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedHandle::from_raw_handle(me))
    }
}
/// Ends what this thread reads or writes if that takes too long.
fn in_time<T>(patience: Duration, act: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let me = this_thread()?;
    let (done, until) = (AtomicBool::new(false), Instant::now() + patience);
    std::thread::scope(|scope| {
        let watch = scope.spawn(|| {
            while !done.load(Ordering::Acquire) {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    // again and again, as it may come just before the next one begins
                    unsafe { CancelSynchronousIo(me.as_raw_handle()) };
                }
                std::thread::park_timeout(if left.is_zero() { Duration::from_millis(20) } else { left });
            }
        });
        let result = act();
        done.store(true, Ordering::Release);
        watch.thread().unpark();
        result
    })
}
/// Whether the program at the other end has the rights of an administrator now, and in whose name it runs (SID). The rights of somebody who could have them if he was asked don't count.
fn who_is_there(there: &File) -> io::Result<(bool, String)> {
    let failed = || Err(io::Error::last_os_error());
    unsafe {
        if ImpersonateNamedPipeClient(there.as_raw_handle()) == 0 {
            return failed();
        }
        let mut token = null_mut();
        let opened = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token);
        let why = io::Error::last_os_error();
        if RevertToSelf() == 0 {
            std::process::abort(); // this thread would go on with the rights of somebody else
        }
        if opened == 0 {
            return Err(why);
        }
        let token = OwnedHandle::from_raw_handle(token);
        let (mut administrators, mut size) = ([0u32; 17], 68); // no SID is longer
        if CreateWellKnownSid(WinBuiltinAdministratorsSid, null_mut(), administrators.as_mut_ptr().cast(), &mut size)
            == 0
        {
            return failed();
        }
        let mut is_one = 0;
        if CheckTokenMembership(token.as_raw_handle(), administrators.as_mut_ptr().cast(), &mut is_one) == 0 {
            return failed();
        }
        // room for the longest SID behind it
        let (mut user, mut size) = ([0u64; 16], 0);
        let room = size_of_val(&user) as u32;
        if GetTokenInformation(token.as_raw_handle(), TokenUser, user.as_mut_ptr().cast(), room, &mut size) == 0 {
            return failed();
        }
        let (sid, mut text) = ((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid, null_mut());
        if ConvertSidToStringSidW(sid, &mut text) == 0 {
            return failed();
        }
        let length = (0..).take_while(|i| *text.add(*i) != 0).count();
        let who = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
        LocalFree(text.cast());
        Ok((is_one != 0, who))
    }
}

// ---- on the way

fn send(to: &mut impl Write, what: &Value) -> io::Result<()> {
    let text = what.to_string();
    let size = u32::try_from(text.len()).map_err(|_| ErrorKind::InvalidData)?;
    to.write_all(&[&size.to_le_bytes(), text.as_bytes()].concat())
}
fn receive(from: &mut impl Read, most: usize) -> io::Result<Value> {
    let mut size = [0; 4];
    from.read_exact(&mut size)?;
    let size = u32::from_le_bytes(size) as usize;
    if size > most {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut text = vec![0; size];
    from.read_exact(&mut text)?;
    Ok(serde_json::from_slice(&text)?)
}

// ---- in the window

fn open(name: &str) -> io::Result<File> {
    OpenOptions::new().access_mode(RIGHTS).security_qos_flags(SECURITY_IDENTIFICATION).open(name)
}
/// Waits a while for its turn if many others are there.
fn enter(name: &str) -> io::Result<File> {
    let until = Instant::now() + FOR_A_TURN;
    loop {
        match open(name) {
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(20));
            }
            done => return done,
        }
    }
}
/// The service at the other end of a pipe.
pub struct Pipe {
    name: String,
    /// Who must have made it. Nobody in tests, as there it is whoever runs them.
    owner: Option<Owner>,
    /// None: the window can wait, as some things take minutes and it doesn't stand still meanwhile.
    patience: Option<Duration>,
    is_icon: bool,
}
enum Owner {
    /// The system or an administrator.
    Administrators,
    /// This account alone (SID).
    One(Vec<u8>),
}
impl Pipe {
    /// To the service of this PC.
    pub fn to_service() -> Self {
        Self { name: NAME.into(), owner: Some(Owner::Administrators), patience: None, is_icon: false }
    }
    /// The same for the icon beside the clock, where nobody would notice that it waits for ever.
    pub fn for_icon() -> Self {
        Self { patience: Some(LONGEST_ANSWER), is_icon: true, ..Self::to_service() }
    }
    /// From that one to the service that keeps the backups of other PCs. `account`: whose pipe that has to be. All that comes from the network goes there, so if somebody has taken it over, or it hangs, the backups of this PC go on.
    pub fn to_server(account: Vec<u8>) -> Self {
        let (owner, patience) = (Some(Owner::One(account)), Some(LONGEST_ANSWER));
        Self { name: SERVER.into(), owner, patience, is_icon: false }
    }
    /// For tests: one that anybody may have made.
    pub fn of_anybody(name: &str) -> Self {
        Self { name: name.into(), owner: None, patience: None, is_icon: false }
    }
    fn enter(&self) -> io::Result<File> {
        let there = enter(&self.name)?;
        match &self.owner {
            Some(owner) if !is_of(&there, owner)? => Err(ErrorKind::PermissionDenied.into()),
            _ => Ok(there),
        }
    }
    /// A backup on a server, by its number, as if this was a connection to the server. Whatever the job waits for that reads just now ends if it is cancelled. `Errc::NotFound` if it may help to try that again.
    ///
    /// `patience`: for the service to reach the server.
    pub fn to_read(&self, id: u32, patience: Duration) -> furl_engine::Result<Link> {
        // an update restarts the service
        let silent = |_| Error::new(Errc::NotFound, "The Furl Backup service doesn't answer.", "");
        let there = self.enter().map_err(silent)?;
        let mut line = Line { there, watch: Watch::new().map_err(silent)?, limits: None, is_waiting: false };
        let answer = send(&mut line, &json!({ "read": id, "seconds": patience.as_secs() }))
            .and_then(|()| receive(&mut line, MOST_ASKED));
        let answer = answer.map_err(silent)?;
        if answer == "done" {
            return Link::new(line);
        }
        let code = if answer["again"] == false { Errc::Unsupported } else { Errc::NotFound };
        Err(Error::new(code, answer["no"].as_str().unwrap_or_default(), ""))
    }
    fn ask(&self, what: &Value) -> io::Result<Value> {
        let mut there = self.enter()?;
        let mut talk = || send(&mut there, what).and_then(|()| receive(&mut there, MOST_ANSWER));
        match self.patience {
            Some(patience) => in_time(patience, talk),
            None => talk(),
        }
    }
}
/// Whether the pipe belongs to somebody. Nobody can make one that belongs to others.
fn is_of(there: &File, who: &Owner) -> io::Result<bool> {
    let (mut owner, mut all) = (null_mut(), null_mut());
    unsafe {
        let (none, what) = (null_mut(), OWNER_SECURITY_INFORMATION);
        let error = GetSecurityInfo(
            there.as_raw_handle(),
            SE_KERNEL_OBJECT,
            what,
            &mut owner,
            none,
            null_mut(),
            none.cast(),
            &mut all,
        );
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        let is = match who {
            Owner::Administrators => {
                [WinBuiltinAdministratorsSid, WinLocalSystemSid].iter().any(|x| IsWellKnownSid(owner, *x) != 0)
            }
            Owner::One(sid) => EqualSid(owner, sid.as_ptr().cast_mut().cast()) != 0,
        };
        LocalFree(all);
        Ok(is)
    }
}
/// For `tools/backup-test.ps1`: says what comes in to the service, and passes on what that answers. Whoever uses it can't do more than in the window.
pub fn ask_for_others(from: impl Read, mut to: impl Write) -> io::Result<()> {
    let what = serde_json::from_reader(from)?;
    writeln!(to, "{}", Pipe::to_service().ask(&what)?)
}
impl Backend for Pipe {
    fn look(&self) -> Option<View> {
        let from = if self.is_icon { json!(ICON) } else { json!(true) };
        said::view(&self.ask(&json!({ "look": from })).ok()?)
    }
    fn act(&self, command: Command) -> Answer {
        let answer = self.ask(&json!({ "act": said::command_to_json(&command) }));
        let answer = answer.ok().and_then(|v| said::answer(&v));
        answer.unwrap_or_else(|| Answer::No("The Furl Backup service doesn't answer. Please restart your PC.".into()))
    }
}

const _: () = assert!(RIGHTS & FILE_CREATE_PIPE_INSTANCE == 0);

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use furl_engine::MadeUp;

    use super::*;
    use crate::readers::Readers;
    use crate::said::tests::{commands, full};

    /// A file in the folder of a server, as somebody gets it who is connected to that.
    fn far(root: &std::path::Path) -> Far {
        crate::window::pretended::daily_of(root).unwrap()
    }
    /// That one as somebody reads it through the pipe.
    fn through(name: &str) -> furl_engine::Result<Far> {
        to(name).to_read(1, LONGEST)?.open("")
    }
    struct Room(std::path::PathBuf, Vec<u8>);
    impl Room {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("furl-pipe-{name}-{}", std::process::id()));
            std::fs::create_dir_all(root.join("Laptop")).unwrap();
            let bytes: Vec<u8> = (0..3_000_000u32).map(|x| (x.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
            std::fs::write(root.join("Laptop/Daily.furl"), &bytes).unwrap();
            Self(root, bytes)
        }
    }
    impl Drop for Room {
        fn drop(&mut self) {
            _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[derive(Default)]
    struct Pretended(Mutex<Vec<Command>>, Mutex<Option<std::path::PathBuf>>, Arc<Readers>);
    impl Desk for Pretended {
        fn to_read(&self, id: u32, who: &str, _: Duration) -> furl_engine::Result<(Far, Reading)> {
            let root = lock(&self.1).clone().ok_or_else(|| Error::new(Errc::NotFound, "Not now.", ""))?;
            Ok((far(&root), self.2.enter(id, who, "Daily").ok_or_else(|| Error::new(Errc::NotFound, "Too many.", ""))?))
        }
        fn look(&self, may_change: bool) -> View {
            View { may_change, ..full() }
        }
        fn look_for_icon(&self, may_change: bool) -> View {
            View { may_change, pc: "for the icon".into(), ..full() }
        }
        fn act(&self, command: Command, who: &str) -> Answer {
            assert!(who.starts_with("S-1-5-"), "{who}");
            self.0.lock().unwrap().push(command);
            Answer::Done
        }
        fn is_his(&self, id: u32, who: &str) -> bool {
            assert!(who.starts_with("S-1-5-"), "{who}");
            id == 1
        }
    }
    fn to(name: &str) -> Pipe {
        Pipe::of_anybody(name)
    }
    fn with_pipe(name: &str, act: impl FnOnce(&str, &Pretended)) {
        let name = format!(r"\\.\pipe\furl-test-{name}-{}", std::process::id());
        let (desk, stop) = (Arc::new(Pretended::default()), AtomicBool::new(false));
        std::thread::scope(|scope| {
            let service = scope.spawn(|| listen(&name, &desk, &stop));
            while enter(&name).is_err() {
                assert!(!service.is_finished(), "{:?}", service.join());
                std::thread::sleep(Duration::from_millis(5));
            }
            // also if something in there fails, or nobody would ever see why
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| act(&name, &desk)));
            stop_listening(&name, &stop);
            done.unwrap_or_else(|why| std::panic::resume_unwind(why));
            service.join().unwrap().unwrap();
        });
    }

    #[test]
    fn asked_and_answered() {
        with_pipe("answers", |name, desk| {
            let pipe = to(name);
            let view = pipe.look().unwrap();
            // whoever runs the tests may be an administrator, as on GitHub
            let may_change = view.may_change;
            let all = View { may_change, ..full() };
            assert_eq!(view, if may_change { all } else { for_everybody(all, "S-1-5-7") });
            let icon = Pipe { is_icon: true, ..to(name) }.look().unwrap();
            assert!(icon.pc == "for the icon" && view.pc != icon.pc && view.backups == icon.backups);
            let all = commands();
            // he has set up number 1, see `is_his`
            let is_allowed = |x: &Command| {
                may_change
                    || !needs_rights(x)
                    || matches!(
                        x,
                        Command::Stop { id: 1 } | Command::History { id: 1 } | Command::BackUpAndKeep { id: 1 }
                    )
            };
            for command in &all {
                let is_allowed = is_allowed(command);
                let answer = pipe.act(command.clone());
                assert_eq!(answer == Answer::Done, is_allowed, "{command:?}: {answer:?}");
            }
            let kept = |x| match x {
                Command::BackUpNow { id } if may_change || id == 1 => Command::BackUpAndKeep { id },
                x => x,
            };
            let done: Vec<Command> = all.into_iter().filter(is_allowed).map(kept).collect();
            assert_eq!(*desk.0.lock().unwrap(), done, "what somebody may not do gets no further");
            // many at the same time, more than there are ends
            std::thread::scope(|scope| {
                let all: Vec<_> = (0..40).map(|_| scope.spawn(|| pipe.look().is_some())).collect();
                assert!(all.into_iter().all(|x| x.join().unwrap()));
            });
        });
        assert!(to(r"\\.\pipe\furl-test-nobody").look().is_none());
    }
    /// What lies on the server comes through the service, and nothing else can be asked for.
    #[test]
    fn a_backup_to_read() {
        let room = Room::new("read");
        with_pipe("read", |name, desk| {
            let why = |id: u32| to(name).to_read(id, LONGEST).err().map(|e| (e.code, e.detail));
            assert_eq!(why(1), Some((Errc::NotFound, "Not now.".into())));
            let may_change = to(name).look().unwrap().may_change;
            let others = why(2).unwrap();
            assert!(may_change || others.0 == Errc::Unsupported && others.1.contains("can open it"), "{others:?}");
            *lock(&desk.1) = Some(room.0.clone());

            let far = through(name).unwrap();
            let mut to_here = vec![0; room.1.len() + 10];
            assert!(far.size() == room.1.len() as u64 && desk.2.read_now() == [1]);
            assert!(far.read_at(0, &mut to_here).unwrap() == room.1.len() && to_here[..room.1.len()] == room.1);
            assert_eq!(far.read_at(5, &mut to_here[..7]).unwrap(), 7);
            assert!(to_here[..7] == room.1[5..12] && far.read_at(1 << 40, &mut to_here[..7]).unwrap() == 0);
            drop(far);

            // he says what only somebody may say who has the key
            let before = std::fs::read(room.0.join("Laptop/Daily.furl")).unwrap();
            for other in ["list", "begin", "new", "about"] {
                let mut link = to(name).to_read(1, LONGEST).unwrap();
                let e = match other {
                    "list" => link.list().err(),
                    "begin" => link.begin("Daily").err(),
                    "new" => link.begin_new("Other").err(),
                    _ => link.about().err(),
                };
                assert!(furl_backup::is_lost(&e.unwrap()), "{other}");
            }
            assert!(through(name).unwrap().write_at(room.1.len() as u64, b"more").is_err());
            assert!(std::fs::read(room.0.join("Laptop/Daily.furl")).unwrap() == before);
            assert_eq!(std::fs::read_dir(room.0.join("Laptop")).unwrap().count(), 1);
            // all of that is over, and nobody is left
            let began = Instant::now();
            while !desk.2.read_now().is_empty() {
                assert!(began.elapsed() < Duration::from_secs(20));
                std::thread::sleep(Duration::from_millis(5));
            }
        });
    }
    /// A window that hangs, and one that has to go. Whoever only has it open doesn't even notice.
    #[test]
    fn who_reads_for_too_long() {
        let room = Room::new("long");
        with_pipe("long", |name, desk| {
            *lock(&desk.1) = Some(room.0.clone());
            let is_gone = || {
                let began = Instant::now();
                while desk.2.is_there(1) {
                    assert!(began.elapsed() < Duration::from_secs(20), "he is still there");
                    std::thread::sleep(Duration::from_millis(5));
                }
            };
            // he asks for nothing
            let far = through(name).unwrap();
            is_gone();
            assert!(far.read_at(0, &mut [0; 9]).is_err());
            // and with `Lasting` that is no trouble
            let (other, tries) = (name.to_string(), Arc::new(std::sync::atomic::AtomicU32::new(0)));
            let its = tries.clone();
            let dial = move |patience: Duration| {
                its.fetch_add(1, Ordering::Relaxed);
                to(&other).to_read(1, patience)
            };
            let how = furl_backup::Persistence::new(&furl_engine::StopToken::new());
            let lasting = furl_backup::Lasting::open(Box::new(dial), None, "", how).unwrap();
            is_gone();
            let mut some = [0; 9];
            // the beginning is known already
            assert!(lasting.read_at(50_000, &mut some).unwrap() == 9 && some == room.1[50_000..50_009]);
            assert!(tries.load(Ordering::Relaxed) > 1);
            drop(lasting);
            is_gone();

            // he asks for more and more, and never takes an answer
            let mut there = enter(name).unwrap();
            send(&mut there, &json!({ "read": 1 })).unwrap();
            assert_eq!(receive(&mut there, 100).unwrap(), "done");
            furl_backup::Hello::send(&mut there).unwrap();
            for _ in 0..4 {
                let mut ask = vec![furl_backup::Ask::Read as u8, 12, 0, 0, 0];
                ask.extend(0u64.to_le_bytes());
                ask.extend((1u32 << 20).to_le_bytes());
                there.write_all(&ask).unwrap();
            }
            is_gone();
            drop(there);

            // somebody takes the backup off the list, and he hasn't even finished what he reads
            let far = through(name).unwrap();
            std::thread::scope(|scope| {
                let reads = scope.spawn(|| while far.read_at(0, &mut [0; 9]).is_ok() {});
                std::thread::sleep(IDLE / 10);
                desk.2.send_away(1);
                assert!(!desk.2.is_there(1), "he is still there");
                reads.join().unwrap();
            });
        });
    }
    /// A program without any rights takes all ends, and reads a backup through one of them for as long as it likes. The service ends all the same when it has to, or nobody could install an update.
    #[test]
    fn nobody_keeps_the_service_from_ending() {
        let room = Room::new("ends");
        let name = format!(r"\\.\pipe\furl-test-ends-{}", std::process::id());
        let (desk, stop, is_over) = (Arc::new(Pretended::default()), AtomicBool::new(false), AtomicBool::new(false));
        *lock(&desk.1) = Some(room.0.clone());
        std::thread::scope(|scope| {
            let service = scope.spawn(|| listen(&name, &desk, &stop));
            while open(&name).is_err() {
                std::thread::sleep(Duration::from_millis(5));
            }
            let far = through(&name).unwrap();
            let ends = &is_over;
            let reads = scope.spawn(move || {
                // so that this ends as well if it fails
                let until = Instant::now() + 20 * PATIENCE;
                while !ends.load(Ordering::Relaxed) && Instant::now() < until && far.read_at(0, &mut [0; 9]).is_ok() {}
            });
            let mut others = Vec::new();
            let is_full = |e: io::Error| e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32);
            while others.len() < MOST as usize - 1 {
                match open(&name) {
                    Ok(other) => others.push(other),
                    // there is a new end in a moment
                    Err(e) => assert!(is_full(e)),
                }
            }
            let began = Instant::now();
            stop_listening(&name, &stop);
            let took = began.elapsed();
            assert!(!reads.is_finished(), "he still reads");
            is_over.store(true, Ordering::Relaxed);
            service.join().unwrap().unwrap();
            assert!(took < 5 * PATIENCE, "{took:?}");
        });
    }
    /// The service doesn't say anything, and somebody doesn't want to wait any longer.
    #[test]
    fn nobody_waits_for_a_silent_service() {
        let name = format!(r"\\.\pipe\furl-test-silent-{}", std::process::id());
        let _silent = make(&name, true).unwrap();
        let (stop, began) = (furl_engine::StopToken::new(), Instant::now());
        std::thread::scope(|scope| {
            let waits =
                scope.spawn(|| furl_engine::archive::io::ask_for(&stop, || to(&name).to_read(1, LONGEST).is_err()));
            std::thread::sleep(Duration::from_millis(200));
            stop.stop();
            assert!(waits.join().unwrap() && began.elapsed() < Duration::from_secs(10));
        });
    }
    /// Somebody who says nothing, or nonsense, or goes away is in nobody's way.
    #[test]
    fn others_who_come() {
        with_pipe("others", |name, _| {
            let silent: Vec<File> = (0..10).map(|_| enter(name).unwrap()).collect();
            for said in [
                &b""[..],
                b"\0",
                b"\xff\xff\xff\xff",
                b"\x02\0\0\0{}",
                b"\x04\0\0\0null",
                b"\x05\0\0\0\xff\xff\xff\xff\xff",
            ] {
                let mut there = enter(name).unwrap();
                there.write_all(said).unwrap();
                assert!(to(name).look().is_some(), "{said:?}");
            }
            // the silent ones are sent away
            let began = Instant::now();
            for mut there in silent {
                assert_eq!(there.read(&mut [0; 1]).map_err(|_| 0).unwrap_or(0), 0);
            }
            assert!(began.elapsed() < 5 * PATIENCE);
        });
    }
    /// He asks, but never reads the answer, and all ends are in use by people like that. They are sent away, and the service can still end.
    #[test]
    fn nobody_reads_the_answer() {
        with_pipe("unread", |name, _| {
            let ask = |_| {
                let mut there = enter(name).ok()?;
                send(&mut there, &json!({ "look": true })).ok()?;
                Some(there)
            };
            let all: Vec<File> = (0..2 * MOST).filter_map(ask).collect();
            assert!(all.len() >= MOST as usize - 1, "{}", all.len());
            assert!(to(name).look().is_some());
        });
    }
    /// Starting a backup is for everybody. Whatever is added to the commands later isn't, unless somebody has thought about it.
    #[test]
    fn what_needs_rights() {
        for command in crate::said::tests::commands() {
            assert_eq!(needs_rights(&command), !matches!(command, Command::BackUpNow { .. }), "{command:?}");
        }
    }
    #[test]
    fn what_everybody_sees() {
        let (all, less) = (full(), for_everybody(full(), "S-1-5-7"));
        assert!(all.backups.iter().all(|x| x.may_stop) && less.backups.iter().all(|x| !x.may_stop));
        let mut his = full();
        his.backups[0].profile.reader = "S-1-5-7".into();
        assert!(for_everybody(his.clone(), "S-1-5-7").backups[0].may_stop);
        assert!(!for_everybody(his, "S-1-5-70").backups[0].may_stop);
        let text = said::view_to_json(&less).to_string();
        assert!(
            !text.contains("K7QF") && !text.contains("Garage") && !text.contains("ä.txt") && !text.contains('ö'),
            "{text}"
        );
        assert!(all.backups.iter().all(|x| x.profile.owner != 0) && less.backups.iter().all(|x| x.profile.owner == 0));
        assert_eq!(less.backups.len(), all.backups.len());
        assert_eq!(less.backups[0].unread, all.backups[0].unread, "how many there were is no secret");
        assert_eq!(less.backups[0].unfollowed, all.backups[0].unfollowed);
        let whys = |view: &View| -> Vec<String> {
            let pcs = view.keeps.iter().flat_map(|x| &x.pcs);
            let why = |x: &Warning| if let Warning::Damaged { why, .. } = x { Some(why.clone()) } else { None };
            pcs.filter_map(|x| why(x.warning.as_ref()?)).collect()
        };
        assert_eq!((whys(&all), whys(&less)), (vec!["c".into()], vec!["Administrators can see what's wrong.".into()]));
        assert!(needs_rights(&Command::Invite) && needs_rights(&Command::FindServers));
    }
    /// A pipe that somebody without rights has made is not the service, whatever it says.
    #[test]
    fn a_pretended_service() {
        with_pipe("pretended", |name, _| {
            let may_change = to(name).look().unwrap().may_change;
            // the pipes of an administrator belong to all of them
            let of = |owner| Pipe { owner: Some(owner), ..to(name) };
            assert_eq!(of(Owner::Administrators).look().is_some(), may_change);
            // nor is it one of everybody (S-1-1-0)
            let everybody = vec![1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
            assert!(of(Owner::One(everybody)).look().is_none());
        });
    }
    /// The service that keeps the backups of other PCs hears what comes from the network. Whatever becomes of it, this PC goes on with its own.
    #[test]
    fn one_that_never_answers() {
        let name = format!(r"\\.\pipe\furl-test-never-{}", std::process::id());
        let _silent = make(&name, true).unwrap();
        let began = Instant::now();
        assert!(Pipe { patience: Some(Duration::from_millis(200)), ..to(&name) }.look().is_none());
        assert!(began.elapsed() < Duration::from_secs(20));
    }
    /// Another program was there first and calls its pipe like that: the service says so and doesn't join it.
    #[test]
    fn a_pipe_of_somebody_else() {
        let name = format!(r"\\.\pipe\furl-test-taken-{}", std::process::id());
        let _his = make(&name, true).unwrap();
        assert!(listen(&name, &Arc::new(Pretended::default()), &AtomicBool::new(false)).is_err());
    }
}
