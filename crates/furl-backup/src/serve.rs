//! What a PC may ask for that the server knows. All of it is about the PC's own folder, and every PC has another one.
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use furl_engine::archive::index::path_is_plain;
use furl_engine::archive::io::{disk_name, key_of};
use furl_engine::archive::ledger::PAGE;
use furl_engine::base::pool::attempt;
use furl_engine::base::{Fault, Res};
use furl_engine::{EXTENSION, Errc, Error, stay_awake};

use crate::kept::{Opened, size_of};
use crate::pairing::PROOF;
use crate::wire::{Ask, HEAD, Hello, MOST_DATA, MOST_NAME, Message, Said};
use crate::{Fingerprint, Kept, News, Pc, Visit, no};

/// So many archives can a PC have, or it could fill the folder with empty ones. All of their names fit into one message.
pub const MOST_BACKUPS: usize = 1000;

/// Whether a backup can have this name, or a PC. On the server it is the name of a file or a folder, so nothing in it may lead anywhere else, or mean something else to Windows.
pub fn is_a_name(name: &str) -> bool {
    name.len() <= MOST_NAME
        && path_is_plain(name)
        && !name.contains('/')
        && !name.chars().any(char::is_control)
        && disk_name(name) == Path::new(name)
}

/// All archives of a PC and their sizes, in order. The PC can open each of them by its name, and nothing else.
pub(crate) fn archives_in(folder: &Path) -> Res<Vec<(PathBuf, u64)>> {
    // whoever sees no archives must not believe that there are none if nobody could look
    let failed = |_| no("The backup server can't look into the folder of this PC.");
    let mut all = Vec::new();
    for entry in fs::read_dir(folder).map_err(failed)? {
        let path = entry.map_err(failed)?.path();
        if name_of(&path).is_some() {
            all.extend(size_of(&path).map(|size| (path, size)));
        }
    }
    all.sort();
    Ok(all)
}
/// What the PC calls it. None if that is no archive, or if no PC could ask for it. Whoever opens "Notes" on Windows gets "Notes.FURL" as well, so that has to be one here, too.
fn name_of(archive: &Path) -> Option<&str> {
    let name = archive.file_name()?.to_str()?;
    let (name, ending) = name.split_at_checked(name.len().checked_sub(EXTENSION.len())?)?;
    (key_of(ending) == EXTENSION && is_a_name(name)).then_some(name)
}

/// The archive that a connection has to do with. There is one at most.
enum Open {
    Nothing,
    /// Somebody only reads it.
    Reading(Opened, Awake),
    Adding(Kept, Awake),
}
/// This PC stays awake as long as this is there. Nobody sits in front of it, and a connection alone doesn't count as use for Windows: it would go to sleep in the middle of a restore that takes hours, after the other PC has lost everything on its drive.
///
/// It belongs to the thread of the connection, so it is over when that ends, however that comes.
struct Awake;
impl Awake {
    fn new() -> Self {
        stay_awake(true);
        Self
    }
}
impl Drop for Awake {
    fn drop(&mut self) {
        stay_awake(false);
    }
}
struct Session<'a> {
    visit: &'a Visit,
    pc: &'a Pc,
    own: &'a Fingerprint,
    open: Open,
}
impl Session<'_> {
    /// The file is closed before others hear that nobody has it open any more.
    fn close(&mut self) {
        self.open = Open::Nothing;
        self.visit.leaves();
    }
    /// Closes what was open before: whoever begins the same archive once more would be in his own way.
    fn go_to(&mut self, name: &[u8]) -> Res<PathBuf> {
        self.close();
        let name = str::from_utf8(name).ok().filter(|name| is_a_name(name));
        let name = name.ok_or_else(|| no("A backup can't have this name on the backup server."))?;
        let path = self.pc.folder.join(format!("{name}{EXTENSION}"));
        self.visit.goes_to(&path)?;
        Ok(path)
    }
    /// How much this PC may still add. Other connections of it may be adding as well, but not for long: each begins with what is there then.
    fn room(&self) -> Res<u64> {
        let limit = self.visit.server().limit_of(&self.pc.fingerprint);
        if limit == u64::MAX {
            return Ok(limit);
        }
        // what this connection adds is still on its way to the disk, so its own file says too little, and at which moment nobody knows
        let own = if let Open::Adding(kept, _) = &self.open { Some(kept) } else { None };
        let size = |path: &Path, size: u64| own.filter(|x| x.file().path() == path).map_or(size, Kept::size);
        let used = archives_in(&self.pc.folder)?.iter().fold(0u64, |sum, (path, n)| sum.saturating_add(size(path, *n)));
        Ok(limit.saturating_sub(used))
    }
    /// Does what it is asked to, and adds to the answer what there is to say.
    fn answer(&mut self, ask: Ask, body: &[u8], answer: &mut Message) -> Res {
        if self.pc.only_reads && !matches!(ask, Ask::List | Ask::Open | Ask::Read) {
            return Err(no("This PC can only read the backups here."));
        }
        match ask {
            Ask::Visit => return Err(no("The backup server knows this PC already.")),
            // it has forgotten the server, or never heard its answer the first time
            Ask::Pair => answer.add(&pair(self.visit, &self.pc.fingerprint, self.own, body)?),
            Ask::List => {
                for (path, size) in archives_in(&self.pc.folder)?.iter().take(MOST_BACKUPS) {
                    if let Some(name) = name_of(path) {
                        answer.add(&size.to_le_bytes());
                        answer.add(&[name.len() as u8]);
                        answer.add(name.as_bytes());
                    }
                }
            }
            Ask::Open => {
                let file = Opened::new(&self.go_to(body)?)?;
                answer.add(&file.size().to_le_bytes());
                self.open = Open::Reading(file, Awake::new());
                self.visit.only_reads();
            }
            Ask::Begin => {
                let path = self.go_to(body)?;
                let kept = Kept::begin(&path).inspect_err(|e| self.tell_if_stuck(&path, e))?;
                answer.add(&kept.end().to_le_bytes());
                self.open = Open::Adding(kept, Awake::new());
            }
            Ask::New => {
                let path = self.go_to(body)?;
                if archives_in(&self.pc.folder)?.len() >= MOST_BACKUPS {
                    return Err(no("This PC has too many different backups on the backup server."));
                }
                let kept = Kept::new(&path)?;
                answer.add(&kept.end().to_le_bytes());
                self.open = Open::Adding(kept, Awake::new());
            }
            Ask::Read => {
                let (place, size) = place_and_size(body)?;
                let n = match &self.open {
                    Open::Nothing => return Err(no("No backup is open on the backup server.")),
                    Open::Reading(file, _) => file.read_at(place, answer.stretch(size))?,
                    Open::Adding(kept, _) => kept.read_at(place, answer.stretch(size))?,
                };
                answer.cut(n);
            }
            Ask::Add => {
                let (place, data) = body.split_first_chunk().ok_or_else(makes_no_sense)?;
                if data.len() as u64 > self.room()? {
                    self.visit.server().tell(News::Full { folder: self.pc.folder.clone() });
                    let why = "This PC has used all the space that it may have on the backup server. The server's owner can change that.";
                    return Err(Error::new(Errc::DiskFull, why, "").into());
                }
                self.kept()?.add(u64::from_le_bytes(*place), data)?;
            }
            Ask::About => {
                let about = self.visit.server().about().ok_or_else(|| no("The backup server can't say that now."))?;
                let k = about.keep;
                answer.add(&about.free.min(self.room()?).to_le_bytes());
                [k.last, k.days, k.weeks, k.months, k.years].iter().for_each(|x| answer.add(&x.to_le_bytes()));
            }
            Ask::Commit => {
                let page: &[u8; PAGE] = body.try_into().map_err(|_| makes_no_sense())?;
                let kept = self.kept()?;
                let archive = kept.file().path().to_path_buf();
                let end = kept.commit(page).inspect_err(|e| self.tell_if_refused(archive, e))?;
                answer.add(&end.to_le_bytes());
            }
        }
        Ok(())
    }
    fn kept(&mut self) -> Res<&mut Kept> {
        match &mut self.open {
            Open::Adding(kept, _) => Ok(kept),
            _ => Err(no("Nobody has asked the backup server to add to a backup.")),
        }
    }
    fn tell_if_stuck(&self, archive: &Path, why: &Fault) {
        if why.is_damage() {
            self.visit.server().tell(News::Stuck { archive: archive.into() });
        }
    }
    fn tell_if_refused(&self, archive: PathBuf, why: &Fault) {
        if let Fault::Error(e) = why
            && e.code == Errc::InvalidArgument
        {
            self.visit.server().tell(News::Refused { archive, why: e.detail.clone() });
        }
    }
}

/// What somebody wants to read, and never more than fits into an answer.
pub(crate) fn place_and_size(body: &[u8]) -> Res<(u64, usize)> {
    let (place, size) = body.split_first_chunk().ok_or_else(makes_no_sense)?;
    let size = u32::from_le_bytes(size.try_into().map_err(|_| makes_no_sense())?) as usize;
    if size > MOST_DATA { Err(makes_no_sense()) } else { Ok((u64::from_le_bytes(*place), size)) }
}
fn makes_no_sense() -> Fault {
    no("The backup server didn't understand this request.")
}
/// Somebody has typed the code. `body`: his proof, and what the server should call his PC. Returns what the server says to prove that it knows the code as well.
fn pair(visit: &Visit, pc: &Fingerprint, own: &Fingerprint, body: &[u8]) -> Res<[u8; PROOF]> {
    let (said, name) = body.split_at_checked(PROOF).ok_or_else(makes_no_sense)?;
    visit.server().pair(pc, own, said, str::from_utf8(name).unwrap_or_default())
}

/// Who the PC is, and whether the two understand each other. If not, the PC knows that as well by now, and tells people.
pub(crate) fn greet(line: &mut (impl Read + Write)) -> io::Result<(Hello, bool)> {
    let pc = Hello::receive(line)?;
    Hello::send(line)?;
    Ok((pc, Hello::obstacle(&pc, &Hello::OWN).is_none()))
}
/// Makes a no of whatever the answer was going to be.
pub(crate) fn refuse(answer: &mut Message, why: Error) -> io::Result<()> {
    let (said, words) = Said::of(&why);
    answer.begin(said as u8, words.len())?;
    answer.add(words.as_bytes());
    Ok(())
}
/// Somebody whom the server does not know can say one thing: the code. Then the connection ends, whatever came of it. `pc`, `own`: both certificates, as this side sees them. `is_certain`: the server has looked, and nobody has this one.
pub fn meet(
    line: &mut (impl Read + Write), visit: &Visit, pc: &Fingerprint, own: &Fingerprint, is_certain: bool,
) -> io::Result<()> {
    if !greet(line)?.1 {
        return Ok(());
    }
    let (mut asked, mut answer) = (Message::default(), Message::default());
    // he gets an answer to everything that is short, and nobody keeps memory for the rest
    let kind = asked.receive(line, |kind| Ask::of(kind).map(Ask::most).filter(|most| *most <= PROOF + MOST_NAME))?;
    answer.begin(Said::Done as u8, PROOF)?;
    let done = match Ask::of(kind) {
        _ if !is_certain => Err(no("The backup server can't read which PCs it knows. Check its disk.")),
        Some(Ask::Pair) => attempt(|| pair(visit, pc, own, asked.body())).map(|proof| answer.add(&proof)),
        Some(Ask::Visit) => attempt(|| visit.server().let_read(pc, own, asked.body())).map(|proof| answer.add(&proof)),
        _ => Err(no("The backup server doesn't know this PC. Connect it again with a new code.")),
    };
    if let Err(why) = done {
        refuse(&mut answer, why.into_error(Path::new("")))?;
    }
    answer.send(line)
}
/// Answers a PC that the server knows until it ends the connection, or until that breaks. In its folder are its backups, and nothing of any other. `own`: the certificate of this server.
pub fn serve(line: &mut (impl Read + Write), visit: &Visit, pc: &Pc, own: &Fingerprint) -> io::Result<()> {
    let (hello, is_understood) = greet(line)?;
    if !pc.only_reads {
        visit.server().has_met(hello.program);
    }
    if !is_understood {
        return Ok(());
    }
    let mut session = Session { visit, pc, own, open: Open::Nothing };
    let (mut asked, mut answer) = (Message::default(), Message::default());
    loop {
        // whoever says something that makes no sense, or too much of it, is not listened to any more
        let kind = asked.receive(line, |kind| Ask::of(kind).map(Ask::most))?;
        let ask = Ask::of(kind).expect("nothing else is received");
        answer.begin(Said::Done as u8, MOST_DATA)?;
        let done = attempt(|| session.answer(ask, asked.body(), &mut answer));
        if let Err(why) = done {
            if matches!(ask, Ask::Add | Ask::Commit) {
                // Nobody knows what is on the disk by now. Whoever wants to go on begins anew, behind what counts.
                session.close();
            }
            refuse(&mut answer, why.into_error(&pc.folder))?;
        }
        answer.send(line)?;
    }
}
const _: () = assert!(MOST_BACKUPS * (8 + 1 + MOST_NAME) <= MOST_DATA && MOST_NAME <= u8::MAX as usize && HEAD == 5);

#[cfg(all(test, windows))]
mod tests {
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::Duration;

    use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};

    use super::*;
    use crate::Server;

    /// A PC at the other end that says one thing after the other, and looks each time whether this thread keeps the PC awake. Only the thread itself can say that.
    struct Line {
        asks: Receiver<Vec<u8>>,
        rest: Vec<u8>,
        seen: Sender<bool>,
    }
    fn is_awake() -> bool {
        let before = unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        unsafe { SetThreadExecutionState(before | ES_CONTINUOUS) };
        before & ES_SYSTEM_REQUIRED != 0
    }
    impl Read for Line {
        fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
            if self.rest.is_empty() {
                // it has done what it was asked to, and waits for more
                _ = self.seen.send(is_awake());
                self.rest = self.asks.recv().unwrap_or_default();
            }
            let n = self.rest.len().min(to.len());
            to[..n].copy_from_slice(&self.rest.drain(..n).collect::<Vec<_>>());
            Ok(n)
        }
    }
    impl Write for Line {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// The PC with the backups stays awake while somebody reads one or adds to it, and not because somebody is merely connected.
    #[test]
    fn who_keeps_this_pc_awake() {
        let root = std::env::temp_dir().join(format!("furl-awake-{}", std::process::id()));
        let folder = root.join("Laptop");
        fs::create_dir_all(&folder).unwrap();
        let (say, asks) = channel();
        let (seen, sees) = channel();
        let (server, its) = (Server::new(&root), folder.clone());
        let thread = std::thread::spawn(move || {
            let pc = Pc { fingerprint: [1; 32], folder: its, only_reads: false };
            let visit = server.enter(|| {}).unwrap();
            let mut line = Line { asks, rest: Vec::new(), seen };
            _ = serve(&mut line, &visit, &pc, &[2; 32]);
            is_awake()
        });
        let wait = || sees.recv_timeout(Duration::from_secs(30)).expect("it has done that");
        let ask = |kind: Ask, name: &str| {
            say.send([&[kind as u8][..], &(name.len() as u32).to_le_bytes(), name.as_bytes()].concat()).unwrap();
            wait()
        };
        assert!(!wait());
        let mut hello = Vec::new();
        Hello::send(&mut hello).unwrap();
        say.send(hello).unwrap();
        assert!(!wait() && !ask(Ask::List, ""), "he is only connected");
        assert!(ask(Ask::New, "Daily"), "he adds to a backup");
        assert!(ask(Ask::List, "") && ask(Ask::About, ""), "and goes on with that");
        assert!(!ask(Ask::Open, "no such backup"), "the first one is closed by now, and there is no other");
        assert!(ask(Ask::Open, "Daily"), "he reads it");
        drop(say); // he hangs up
        assert!(!thread.join().unwrap(), "nobody is there any more");
        fs::remove_dir_all(root).unwrap();
    }
}
