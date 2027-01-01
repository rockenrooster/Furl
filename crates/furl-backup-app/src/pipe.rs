//! The way between the window and the service: a named pipe that only people who are signed in on this PC can open. One request for each connection.
//!
//! **The service believes nothing that the window says about itself.** Windows tells it whose program is at the other end, and only administrators who have said yes to Windows may change something. Otherwise
//! every program that runs in somebody's name could take the backups away, and the service could be told to read or write what that person must not.
//!
//! The window doesn't believe everything either: another program could have made a pipe of this name before the service did, and say that all is well. So the window asks Windows whose pipe it is, and never
//! lends its rights to whoever answers (`SECURITY_IDENTIFICATION`).
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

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
/// So long does a window wait if all ends are in use.
const FOR_A_TURN: Duration = Duration::from_secs(10);
/// For an answer of the service that keeps the backups of other PCs. It looks into all their folders for that.
const LONGEST_ANSWER: Duration = Duration::from_secs(60);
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
        x.profile.owner = 0;
    }
    if let Some(keeps) = &mut view.keeps {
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
    fn act(&self, command: Command, who: &str) -> Answer;
    /// Whether he has set up this backup.
    fn is_his(&self, _id: u32, _who: &str) -> bool {
        false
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
/// Ends `listen`.
pub fn stop_listening(name: &str, stop: &AtomicBool) {
    stop.store(true, Ordering::Release);
    // It may wait for somebody. If all ends are in use it may have looked at `stop` just before, and begins to wait a moment later. So this knocks until it gets in, or nobody is there any more.
    while enter(name).is_err_and(|e| e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)) {}
}
fn welcome(there: OwnedHandle, desk: &impl Desk) -> io::Result<()> {
    let mut there = File::from(there);
    let asked = in_time(PATIENCE, || receive(&mut there, MOST_ASKED))?;
    let (is_administrator, who) = who_is_there(&there)?;
    let answer = match (asked.get("look"), said::command(&asked["act"])) {
        (Some(_), _) if is_administrator => said::view_to_json(&desk.look(true)),
        (Some(_), _) => said::view_to_json(&for_everybody(desk.look(false), &who)),
        (None, Some(Command::Stop { id })) if !is_administrator && !desk.is_his(id, &who) => {
            let why = "Only administrators and the person who set up this backup can stop it.";
            said::answer_to_json(&Answer::No(why.into()))
        }
        (None, Some(command))
            if needs_rights(&command) && !is_administrator && !matches!(command, Command::Stop { .. }) =>
        {
            said::answer_to_json(&Answer::No("Only administrators can change backups.".into()))
        }
        (None, Some(command)) => {
            let word = said::word_for(&command);
            let answer = desk.act(command, &who);
            let no = if let Answer::No(why) = &answer { format!(", and can't, {why}") } else { String::new() };
            log::note(&format!("is asked to {word}{no}"));
            said::answer_to_json(&answer)
        }
        (None, None) => return Err(ErrorKind::InvalidData.into()),
    };
    in_time(PATIENCE, || send(&mut there, &answer).and_then(|()| there.sync_all())) // until he has read it
}
/// Ends what this thread reads or writes if that takes too long.
fn in_time<T>(patience: Duration, act: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let me = unsafe {
        let (mut me, process) = (null_mut(), windows_sys::Win32::System::Threading::GetCurrentProcess());
        if DuplicateHandle(process, GetCurrentThread(), process, &mut me, 0, 0, DUPLICATE_SAME_ACCESS) == 0 {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(me)
    };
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

/// Waits a while for its turn if many others are there.
fn enter(name: &str) -> io::Result<File> {
    let until = Instant::now() + FOR_A_TURN;
    let mut how = OpenOptions::new();
    how.access_mode(RIGHTS).security_qos_flags(SECURITY_IDENTIFICATION);
    loop {
        match how.open(name) {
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
        Self { name: NAME.into(), owner: Some(Owner::Administrators), patience: None }
    }
    /// From that one to the service that keeps the backups of other PCs. `account`: whose pipe that has to be. All that comes from the network goes there, so if somebody has taken it over, or it hangs, the backups of this PC go on.
    pub fn to_server(account: Vec<u8>) -> Self {
        Self { name: SERVER.into(), owner: Some(Owner::One(account)), patience: Some(LONGEST_ANSWER) }
    }
    fn ask(&self, what: &Value) -> io::Result<Value> {
        let mut there = enter(&self.name)?;
        if let Some(owner) = &self.owner
            && !is_of(&there, owner)?
        {
            return Err(ErrorKind::PermissionDenied.into());
        }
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
        said::view(&self.ask(&json!({ "look": true })).ok()?)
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

    use super::*;
    use crate::said::tests::{commands, full};

    #[derive(Default)]
    struct Pretended(Mutex<Vec<Command>>);
    impl Desk for Pretended {
        fn look(&self, may_change: bool) -> View {
            View { may_change, ..full() }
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
        Pipe { name: name.into(), owner: None, patience: None }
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
            let all = commands();
            // he has set up number 1, see `is_his`
            let is_allowed = |x: &Command| may_change || !needs_rights(x) || matches!(x, Command::Stop { id: 1 });
            for command in &all {
                let is_allowed = is_allowed(command);
                let answer = pipe.act(command.clone());
                assert_eq!(answer == Answer::Done, is_allowed, "{command:?}: {answer:?}");
            }
            let done: Vec<Command> = all.into_iter().filter(is_allowed).collect();
            assert_eq!(*desk.0.lock().unwrap(), done, "what somebody may not do gets no further");
            // many at the same time, more than there are ends
            std::thread::scope(|scope| {
                let all: Vec<_> = (0..40).map(|_| scope.spawn(|| pipe.look().is_some())).collect();
                assert!(all.into_iter().all(|x| x.join().unwrap()));
            });
        });
        assert!(to(r"\\.\pipe\furl-test-nobody").look().is_none());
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
