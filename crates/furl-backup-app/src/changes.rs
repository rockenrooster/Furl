//! Whether the next backup of a whole PC may read only what has changed on its drives since the last one.
//!
//! What has changed the engine gets from NTFS (`furl_engine::image_since`). That is only worth something if Windows was shut down properly every time since then: after a power cut, a change can be on the drive without any trace. Nobody can prove that, so here are
//! several things that all have to hold, and if one doesn't, or can't be found out, everything is read. A backup that misses a change is worse than a slow one.
//!
//! - When the service starts it writes down that it runs, and only a shutdown of Windows takes that back (`Starts`). After a crash or a power cut it's still there at the next start of Windows. An update or an ordinary stop of the service changes nothing, as Windows goes on.
//! - Windows counts its starts. Only the one right after that shutdown counts.
//! - When Windows is shut down, the service also writes down where the journals of the drives are (`Noted`). After the next start, the engine knows by that which files nobody has open any more, also if the journal itself doesn't go back that far.
//! - The system log has nothing about a shutdown that went wrong, and nothing of it is missing (`events`).
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use furl_engine::Position;
use serde_json::{Value, json};

use crate::store::{read, write};
use crate::when::DAY;

/// Nothing is left out as long as this is off: every backup reads everything, and compares that with what would have been left out. What would have been missed is in the log, with the files.
///
/// It's off since a changed megabyte was missed on a real drive (1 January 2027). Only switch it on when the cause is known, and nothing was missed in many rounds with a check after each of them.
pub const IS_TRUSTED: bool = false;
/// Everything is read once in a while, and compared with what would have been read.
const CHECK_AGAIN: u64 = 30 * DAY;
/// The first time much sooner. Other programs on a PC may write to the drive in ways that leave no trace, and nobody should rely on such backups for long.
const CHECK_FIRST: u64 = 3 * DAY;
/// Much more than what a drive of 30 TB has.
const MOST: u64 = 256 << 20;

/// Why everything is read, for the log.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Why {
    SwitchedOff,
    FirstOne,
    MissedBefore,
    OtherPlace,
    NotShutDownProperly,
    NoLog,
    FastStartup,
    Check,
    NotTrusted,
}
impl Why {
    pub fn text(self) -> &'static str {
        match self {
            Self::SwitchedOff => "as the backup is set to read everything",
            Self::FirstOne => "as nothing is known about the last backup",
            Self::MissedBefore => "as changes were missed once",
            Self::OtherPlace => "as the last backup went to another place",
            Self::NotShutDownProperly => "as Windows may not have been shut down properly since the last backup",
            Self::NoLog => "as the system log doesn't say enough about the time since the last backup",
            Self::FastStartup => "to check whether changes are noticed after Fast Startup or hibernation",
            Self::Check => "as a regular check",
            Self::NotTrusted => "to try out whether all changes are noticed",
        }
    }
}
/// What stands in front of the bytes of the engine, in the same file.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Header {
    /// As `Target::place` has it.
    pub place: String,
    /// See `Starts`.
    pub epoch: String,
    /// The newest entry in the system log when that backup began.
    pub event: Option<Event>,
    /// When everything was read the last time.
    pub full: u64,
    /// After a shutdown with Fast Startup, or out of hibernation, Windows goes on where it was, and the service with it. So the traces should be as good as without it. But each PC has to show that first: the next backup reads
    /// everything and compares, and if nothing was missed, this is set.
    pub trusts_fast_startup: bool,
    /// Everything was compared once on this PC, and nothing had been missed.
    pub is_checked: bool,
    /// Changes were missed once, so from then on everything is read. Nothing but this line is in the file then.
    pub is_distrusted: bool,
}
impl Header {
    pub fn to_json(&self) -> Value {
        let event = self.event.as_ref().map(|x| json!([x.number, x.time]));
        json!({ "place": self.place, "epoch": self.epoch, "event": event, "full": self.full, "trustsFastStartup": self.trusts_fast_startup, "checked": self.is_checked, "distrusted": self.is_distrusted })
    }
    pub fn from_json(v: &Value) -> Option<Self> {
        let event = match v.get("event")? {
            Value::Null => None,
            x => Some(Event { number: x.get(0)?.as_u64()?, time: x.get(1)?.as_str()?.into() }),
        };
        Some(Self {
            place: v["place"].as_str()?.into(),
            epoch: v["epoch"].as_str()?.into(),
            event,
            full: v["full"].as_u64()?,
            trusts_fast_startup: v["trustsFastStartup"].as_bool()?,
            is_checked: v["checked"] == true,
            is_distrusted: v["distrusted"].as_bool()?,
        })
    }
}
/// An entry in the system log. The time makes sure that it's the same one if somebody has emptied the log.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Event {
    pub number: u64,
    pub time: String,
}
/// What the system log says about the time since some entry.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Since {
    Good,
    /// Windows wasn't shut down properly.
    Bad,
    FastStartup,
    /// It can't be read, or that entry isn't there any more.
    Unknown,
}
/// Everything that the decision depends on.
#[derive(Clone, Debug)]
pub struct Evidence<'a> {
    pub is_wanted: bool,
    pub place: &'a str,
    pub known: Option<&'a Header>,
    /// None if nobody can say anything about the starts of Windows.
    pub epoch: Option<&'a str>,
    pub since: Since,
    pub time: u64,
}
/// `Ok`: only what has changed.
pub fn decide(x: &Evidence) -> Result<(), Why> {
    let known = x.known.filter(|k| !k.epoch.is_empty() || k.is_distrusted).ok_or(Why::FirstOne);
    if known.is_ok_and(|k| k.is_distrusted) {
        return Err(Why::MissedBefore);
    }
    if !x.is_wanted {
        return Err(Why::SwitchedOff);
    }
    let known = known?;
    if known.place != x.place {
        return Err(Why::OtherPlace);
    }
    if x.epoch != Some(&known.epoch) {
        return Err(Why::NotShutDownProperly);
    }
    match x.since {
        Since::Good => {}
        Since::FastStartup if known.trusts_fast_startup => {}
        Since::FastStartup => return Err(Why::FastStartup),
        Since::Bad => return Err(Why::NotShutDownProperly),
        Since::Unknown => return Err(Why::NoLog),
    }
    // also if the clock was wrong then
    let often = if known.is_checked { CHECK_AGAIN } else { CHECK_FIRST };
    if known.full > x.time || x.time - known.full >= often { Err(Why::Check) } else { Ok(()) }
}
/// What is written down when Windows is shut down. After the next start, nobody has a file open any more that he had open then.
#[derive(Clone, PartialEq, Debug)]
pub struct Noted {
    /// The newest entry in the system log. If anything went wrong after that, not all of the journals may have come to the disk.
    pub event: Event,
    pub positions: Vec<Position>,
}
impl Noted {
    fn to_json(&self) -> Value {
        let positions: Vec<_> = self.positions.iter().map(|x| [x.serial, x.journal, x.next]).collect();
        json!({ "event": [json!(self.event.number), json!(self.event.time)], "positions": positions })
    }
    fn from_json(v: &Value) -> Option<Self> {
        let event = v.get("event")?;
        Some(Self {
            event: Event { number: event.get(0)?.as_u64()?, time: event.get(1)?.as_str()?.into() },
            positions: v.get("positions")?.as_array()?.iter().map(position).collect::<Option<_>>()?,
        })
    }
}
pub(crate) fn position(v: &Value) -> Option<Position> {
    let number = |i: usize| v.get(i)?.as_u64();
    Some(Position { serial: number(0)?, journal: number(1)?, next: number(2)? })
}
/// Whether this start of Windows comes right after a shutdown that was noted, by their numbers.
fn is_next(ended: Option<u32>, now: Option<u32>) -> bool {
    ended.zip(now).is_some_and(|(ended, now)| ended.checked_add(1) == Some(now))
}

/// The starts of Windows since the service has looked after them. As long as each came right after a proper shutdown, they have the same name: the epoch. After anything else, or if nobody can say, there is a new one, and nothing from before counts any more.
pub struct Starts {
    path: PathBuf,
    /// None if it couldn't be written down that the service runs. Then nobody would notice a power cut.
    epoch: Option<String>,
    /// See `events::session`.
    session: Option<u64>,
    /// From an earlier session. Whatever lies in front of these positions is from before this start of Windows.
    earlier: Option<Noted>,
}
impl Starts {
    /// The service begins. `number`: that of this start of Windows. `session`: see `events::session`. `new`: a name that nothing has had so far.
    pub fn begin(folder: &Path, number: Option<u32>, session: Option<u64>, new: String) -> Self {
        let path = folder.join("starts.json");
        let before = read(&path).ok().flatten().and_then(|text| serde_json::from_str::<Value>(&text).ok());
        let earlier = before.as_ref().and_then(|v| {
            let (then, before) = (v["session"].as_u64()?, || Noted::from_json(&v["earlier"]));
            // what was written down in this session says nothing about it
            if then == session? { before() } else { Noted::from_json(&v["noted"]).or_else(before) }
        });
        let epoch = before.and_then(|v| {
            let ended = v["ended"].as_u64().and_then(|n| u32::try_from(n).ok());
            // the service was only updated or started again, and Windows has run all the time
            let is_same = number.is_some() && v["running"].as_u64() == number.map(u64::from);
            (is_same || is_next(ended, number))
                .then(|| v["epoch"].as_str().filter(|x| !x.is_empty()).map(String::from))
                .flatten()
        });
        let epoch = epoch.unwrap_or(new);
        // on the disk before anything else happens
        let now = json!({
            "epoch": epoch, "running": number, "ended": null, "session": session, "earlier": earlier.as_ref().map(Noted::to_json),
        });
        let is_noted = write(&path, &format!("{now}\n")).is_ok();
        Self { path, epoch: is_noted.then_some(epoch), session, earlier }
    }
    /// `now`: where the journals are as the service begins. A drive that has less than what was written down was put back as it was once, and will have other entries in that place.
    pub fn compare(&mut self, now: &[Position]) {
        let is_it = |x: &Position, p: &Position| (x.serial, x.journal) == (p.serial, p.journal);
        if let Some(noted) = &mut self.earlier {
            // one that isn't there just now the engine looks at when it's there
            noted.positions.retain(|p| now.iter().find(|x| is_it(x, p)).is_none_or(|x| p.next <= x.next));
        }
    }
    /// What the engine may rely on, see `furl_engine::image_since`. `is_over`: see `events::is_over`. The session says the same in another way, and both have to agree: if files from then were still open, a backup would miss what is written to them.
    pub fn earlier(&self, is_over: impl Fn(&Event) -> bool) -> Vec<Position> {
        self.earlier.as_ref().filter(|x| is_over(&x.event)).map_or(Vec::new(), |x| x.positions.clone())
    }
    pub fn session(&self) -> Option<u64> {
        self.session
    }
    pub fn epoch(&self) -> Option<&str> {
        self.epoch.as_deref()
    }
    /// Windows is shutting down, and no backup is going on any more.
    pub fn end(&self, number: Option<u32>, noted: Option<Noted>) {
        if let (Some(epoch), Some(number)) = (&self.epoch, number) {
            let json = |x: Option<&Noted>| x.map(Noted::to_json);
            let now = json!({
                "epoch": epoch, "ended": number, "session": self.session, "noted": json(noted.as_ref()), "earlier": json(self.earlier.as_ref()),
            });
            // without it everything is read, and that's all
            _ = write(&self.path, &format!("{now}\n"));
        }
    }
}

/// What is known about the last version of each backup, one file for each, in the folder with the settings.
pub fn file_of(folder: &Path, id: u32) -> PathBuf {
    folder.join(format!("changes-{id}.bin"))
}
/// The header, and what the engine has said, if that is there as a whole.
pub fn load(file: &Path) -> Option<(Header, Vec<u8>)> {
    if fs::metadata(file).ok()?.len() > MOST {
        return None;
    }
    let mut data = fs::read(file).ok()?;
    let end = data.iter().position(|x| *x == b'\n')?;
    let header = Header::from_json(&serde_json::from_slice(&data[..end]).ok()?)?;
    data.drain(..=end);
    Some((header, data))
}
/// In place of the one before, as a whole. If that doesn't work nothing stays, as the old one would be about another version.
pub fn save(file: &Path, header: &Header, bytes: &[u8]) {
    let save = || -> io::Result<()> {
        use std::io::Write;
        if bytes.is_empty() && !header.is_distrusted || bytes.len() as u64 > MOST / 2 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let new = file.with_extension("new");
        let mut to = fs::File::create(&new)?;
        writeln!(to, "{}", header.to_json())?;
        to.write_all(bytes)?;
        to.sync_all()?;
        drop(to);
        fs::rename(&new, file)
    };
    if save().is_err() {
        _ = fs::remove_file(file);
    }
}
/// The backup goes to another place now, or isn't made any more.
pub fn forget(file: &Path, is_removed: bool) {
    match load(file) {
        // that was about the drives, and not about the place
        Some((header, _)) if header.is_distrusted && !is_removed => {}
        _ => _ = fs::remove_file(file),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_has_to_hold() {
        let known = Header {
            place: "e".into(),
            epoch: "a".into(),
            event: Some(Event { number: 7, time: "t".into() }),
            full: 100 * DAY,
            trusts_fast_startup: false,
            is_checked: true,
            is_distrusted: false,
        };
        let good = Evidence {
            is_wanted: true,
            place: "e",
            known: Some(&known),
            epoch: Some("a"),
            since: Since::Good,
            time: 101 * DAY,
        };
        assert_eq!(decide(&good), Ok(()));
        assert_eq!(decide(&Evidence { time: known.full + CHECK_AGAIN - 1, ..good.clone() }), Ok(()));
        let first = Header { is_checked: false, ..known.clone() };
        let after = |time| decide(&Evidence { known: Some(&first), time: first.full + time, ..good.clone() });
        assert_eq!([CHECK_FIRST - 1, CHECK_FIRST].map(after), [Ok(()), Err(Why::Check)]);
        let trusting = Header { trusts_fast_startup: true, ..known.clone() };
        let after_fast_startup = Evidence { since: Since::FastStartup, known: Some(&trusting), ..good.clone() };
        assert_eq!(decide(&after_fast_startup), Ok(()), "it was checked on this PC");
        let distrusted = Header { is_distrusted: true, ..known.clone() };
        let unnamed = Header { epoch: String::new(), ..known.clone() };
        for (x, why) in [
            (Evidence { is_wanted: false, ..good.clone() }, Why::SwitchedOff),
            (Evidence { known: None, ..good.clone() }, Why::FirstOne),
            (Evidence { known: Some(&unnamed), epoch: Some(""), ..good.clone() }, Why::FirstOne),
            (Evidence { known: Some(&distrusted), ..good.clone() }, Why::MissedBefore),
            (Evidence { place: "f", ..good.clone() }, Why::OtherPlace),
            (Evidence { epoch: None, ..good.clone() }, Why::NotShutDownProperly),
            (Evidence { epoch: Some("b"), ..good.clone() }, Why::NotShutDownProperly),
            (Evidence { since: Since::Bad, ..good.clone() }, Why::NotShutDownProperly),
            (Evidence { since: Since::FastStartup, ..good.clone() }, Why::FastStartup),
            (Evidence { since: Since::Unknown, ..good.clone() }, Why::NoLog),
            (Evidence { time: known.full + CHECK_AGAIN, ..good.clone() }, Why::Check),
            (Evidence { time: known.full - 1, ..good.clone() }, Why::Check),
        ] {
            assert_eq!(decide(&x), Err(why), "{x:?}");
        }
        for (ended, now, expected) in [
            (Some(7), Some(8), true),
            (Some(7), Some(7), false),
            (Some(7), Some(9), false),
            (Some(8), Some(7), false),
            (None, Some(8), false),
            (Some(7), None, false),
            (None, None, false),
            (Some(u32::MAX), Some(0), false),
        ] {
            assert_eq!(is_next(ended, now), expected, "{ended:?} {now:?}");
        }
    }
    /// What was written down at a shutdown counts from the next start on, and for as long as nothing has gone wrong.
    #[test]
    fn positions_from_before() {
        let folder = std::env::temp_dir().join(format!("furl-backup-positions-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let begin = |number, session| Starts::begin(&folder, Some(number), Some(session), "a".into());
        let at = |next| Position { serial: u64::MAX, journal: 5, next };
        let noted = |n: u64| Some(Noted { event: Event { number: n, time: "t".into() }, positions: vec![at(n)] });
        let now = |x: &Starts| x.earlier(|_| true);

        let first = begin(1, 100);
        assert!(now(&first).is_empty());
        first.end(Some(1), noted(10));
        // Fast Startup: Windows goes on, and what was open still is
        assert!(now(&begin(1, 100)).is_empty());
        begin(1, 100).end(Some(1), noted(20));
        let mut second = begin(2, 200);
        assert_eq!(now(&second), [at(20)]);
        // an update, or the service was started again
        assert_eq!(now(&begin(2, 200)), [at(20)]);
        // the log says whether that shutdown came to its end, and whether Windows has begun anew
        assert!(second.earlier(|event| event.number != 20).is_empty());
        // the power goes off, and nobody has written down anything about that time
        assert_eq!(now(&begin(3, 300)), [at(20)], "from before that, and the log has to agree");
        begin(3, 300).end(Some(3), None);
        assert_eq!(now(&begin(4, 400)), [at(20)]);
        begin(4, 400).end(Some(4), noted(40));
        // nobody knows which start that is
        assert!(now(&Starts::begin(&folder, Some(5), None, "a".into())).is_empty());

        // another journal says nothing, and one that has gone back does
        second.compare(&[Position { journal: 6, next: 1, ..at(0) }, at(20)]);
        assert_eq!(now(&second), [at(20)]);
        second.compare(&[at(19)]);
        assert!(now(&second).is_empty());
        // the first ones wrote no such thing
        fs::write(folder.join("starts.json"), "{\"epoch\":\"x\",\"ended\":6}").unwrap();
        let after = begin(7, 700);
        assert!(after.epoch() == Some("x") && now(&after).is_empty());
        fs::remove_dir_all(&folder).unwrap();
    }
    #[test]
    fn starts_and_files() {
        let folder = std::env::temp_dir().join(format!("furl-backup-changes-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let begin = |number, new: &str| Starts::begin(&folder, number, None, new.into());
        let first = begin(Some(1), "a");
        assert_eq!(first.epoch(), Some("a"));
        first.end(Some(1), None);
        let second = begin(Some(2), "b");
        assert_eq!(second.epoch(), Some("a"), "shut down properly");
        // a power cut
        assert_eq!(begin(Some(3), "c").epoch(), Some("c"));
        // an update or an ordinary stop, while Windows goes on
        assert_eq!(begin(Some(3), "d").epoch(), Some("c"));
        second.end(None, None);
        assert_eq!(begin(Some(4), "e").epoch(), Some("e"), "nobody knows which start that was");
        fs::write(folder.join("starts.json"), "{").unwrap();
        assert_eq!(begin(Some(5), "f").epoch(), Some("f"));
        assert!(Starts::begin(&folder.join("none"), Some(6), None, "g".into()).epoch().is_none());

        let (file, header) = (file_of(&folder, 3), Header { epoch: "a".into(), full: 5, ..Header::default() });
        save(&file, &header, b"x\ny");
        assert_eq!(load(&file), Some((header.clone(), b"x\ny".to_vec())));
        save(&file, &header, b"");
        assert!(!file.exists(), "nothing is known any more");
        let distrusted = Header { is_distrusted: true, ..header };
        save(&file, &distrusted, b"");
        forget(&file, false);
        assert_eq!(load(&file), Some((distrusted, Vec::new())), "another place changes nothing about the drives");
        forget(&file, true);
        assert!(!file.exists());
        for bad in [&b""[..], b"{}\nx", b"no line"] {
            fs::write(&file, bad).unwrap();
            assert!(load(&file).is_none());
        }
        fs::remove_dir_all(&folder).unwrap();
    }
}
