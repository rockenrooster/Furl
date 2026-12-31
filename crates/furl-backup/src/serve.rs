//! What a PC may ask for that the server knows. All of it is about the PC's own folder, and every PC has another one.
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use furl_engine::EXTENSION;
use furl_engine::archive::index::path_is_plain;
use furl_engine::archive::io::{File, disk_name};
use furl_engine::archive::ledger::PAGE;
use furl_engine::base::Res;
use furl_engine::base::pool::attempt;

use crate::wire::{Ask, HEAD, Hello, MOST_DATA, MOST_NAME, Message, Said};
use crate::{Kept, no};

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

/// The archive that a connection has to do with. There is one at most.
enum Open {
    Nothing,
    /// Somebody only reads it.
    Reading(File),
    Adding(Kept),
}
struct Session<'a> {
    folder: &'a Path,
    open: Open,
}
impl Session<'_> {
    fn path_of(&self, name: &[u8]) -> Res<PathBuf> {
        let name = str::from_utf8(name).ok().filter(|name| is_a_name(name));
        let name = name.ok_or_else(|| no("A backup can't have this name on the backup server."))?;
        Ok(self.folder.join(format!("{name}{EXTENSION}")))
    }
    /// Names and sizes of all archives, in order.
    fn list(&self) -> Res<Vec<(String, u64)>> {
        let mut all = Vec::new();
        // whoever sees no archives must not believe that there are none if nobody could look
        let there =
            fs::read_dir(self.folder).map_err(|_| no("The backup server can't look into the folder of this PC."))?;
        for path in there.flatten().map(|x| x.path()) {
            let name = path.file_name().and_then(|x| x.to_str()).and_then(|x| x.strip_suffix(EXTENSION));
            if let (Some(name), Ok(facts)) = (name.filter(|x| is_a_name(x)), fs::metadata(&path)) {
                all.push((name.to_string(), facts.len()));
            }
        }
        all.sort();
        all.truncate(MOST_BACKUPS);
        Ok(all)
    }
    /// Does what it is asked to, and adds to the answer what there is to say.
    fn answer(&mut self, ask: Ask, body: &[u8], answer: &mut Message) -> Res {
        let makes_no_sense = || no("The backup server didn't understand this request.");
        match ask {
            Ask::Pair => return Err(no("The backup server knows this PC already.")),
            Ask::List => {
                for (name, size) in self.list()? {
                    answer.add(&size.to_le_bytes());
                    answer.add(&[name.len() as u8]);
                    answer.add(name.as_bytes());
                }
            }
            Ask::Open => {
                self.open = Open::Nothing;
                let file = File::open(&self.path_of(body)?)?;
                answer.add(&file.size()?.to_le_bytes());
                self.open = Open::Reading(file);
            }
            Ask::Begin => {
                // or somebody who begins the same archive once more would be in his own way
                self.open = Open::Nothing;
                let path = self.path_of(body)?;
                if !path.exists() && self.list()?.len() >= MOST_BACKUPS {
                    return Err(no("This PC has too many different backups on the backup server."));
                }
                let kept = Kept::begin(&path)?;
                answer.add(&kept.end().to_le_bytes());
                self.open = Open::Adding(kept);
            }
            Ask::Read => {
                let file = match &self.open {
                    Open::Nothing => return Err(no("No backup is open on the backup server.")),
                    Open::Reading(file) => file,
                    Open::Adding(kept) => kept.file(),
                };
                let (place, size) = body.split_first_chunk().ok_or_else(makes_no_sense)?;
                let size = u32::from_le_bytes(size.try_into().map_err(|_| makes_no_sense())?) as usize;
                if size > MOST_DATA {
                    return Err(makes_no_sense());
                }
                let n = file.read_at(u64::from_le_bytes(*place), answer.stretch(size))?;
                answer.cut(n);
            }
            Ask::Add => {
                let (place, data) = body.split_first_chunk().ok_or_else(makes_no_sense)?;
                self.kept()?.add(u64::from_le_bytes(*place), data)?;
            }
            Ask::Commit => {
                let page: &[u8; PAGE] = body.try_into().map_err(|_| makes_no_sense())?;
                let end = self.kept()?.commit(page)?;
                answer.add(&end.to_le_bytes());
            }
        }
        Ok(())
    }
    fn kept(&mut self) -> Res<&mut Kept> {
        match &mut self.open {
            Open::Adding(kept) => Ok(kept),
            _ => Err(no("Nobody has asked the backup server to add to a backup.")),
        }
    }
}

/// Answers a PC until it ends the connection, or until that breaks. `folder`: where the backups of this PC are, and nothing of any other.
pub fn serve(line: &mut (impl Read + Write), folder: &Path) -> io::Result<()> {
    let pc = Hello::receive(line)?;
    Hello::send(line)?;
    if Hello::obstacle(&pc, &Hello::OWN).is_some() {
        return Ok(()); // the PC knows by now, and tells people
    }
    let mut session = Session { folder, open: Open::Nothing };
    let (mut asked, mut answer) = (Message::default(), Message::default());
    loop {
        // whoever says something that makes no sense, or too much of it, is not listened to any more
        let kind = asked.receive(line, |kind| Ask::of(kind).map(Ask::most))?;
        let ask = Ask::of(kind).expect("nothing else is received");
        answer.begin(Said::Done as u8, MOST_DATA)?;
        let done = attempt(|| session.answer(ask, asked.body(), &mut answer));
        if let Err(fault) = done {
            if matches!(ask, Ask::Add | Ask::Commit) {
                // Nobody knows what is on the disk by now. Whoever wants to go on begins anew, behind what counts.
                session.open = Open::Nothing;
            }
            let (said, words) = Said::of(&fault.into_error(folder));
            answer.begin(said as u8, words.len())?;
            answer.add(words.as_bytes());
        }
        answer.send(line)?;
    }
}
const _: () = assert!(MOST_BACKUPS * (8 + 1 + MOST_NAME) <= MOST_DATA && MOST_NAME <= u8::MAX as usize && HEAD == 5);
