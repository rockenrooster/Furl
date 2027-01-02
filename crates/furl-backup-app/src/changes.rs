//! Whether the next backup of a whole PC may read only what has changed on its drives since the last one.
//!
//! What has changed the engine gets from NTFS (`furl_engine::image_since`). That is only worth something if Windows was shut down properly every time since then: after a power cut, a change can be on the drive without any trace. Nobody can prove that, so here are
//! several things that all have to hold, and if one doesn't, or can't be found out, everything is read. A backup that misses a change is worse than a slow one.
//!
//! - When the service starts it writes down that it runs, and only a shutdown of Windows takes that back (`Starts`). After a crash or a power cut it's still there at the next start of Windows. An update or an ordinary stop of the service changes nothing, as Windows goes on.
//! - Windows counts its starts. Only the one right after that shutdown counts.
//! - The system log has nothing about a shutdown that went wrong, and nothing of it is missing (`events`).
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::store::{read, write};
use crate::when::DAY;

/// Nothing is left out as long as this is off: every backup reads everything, and compares that with what would have been left out. What would have been missed is in the log, with the files.
///
/// It's off since a changed megabyte was missed on a real drive (1 January 2027). Only switch it on when the cause is known, and nothing was missed in many rounds with a check after each of them.
pub const IS_TRUSTED: bool = false;
/// Everything is read once in a while, and compared with what would have been read.
const CHECK_AGAIN: u64 = 30 * DAY;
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
            Self::Check => "as a check, once a month",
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
    /// Changes were missed once, so from then on everything is read. Nothing but this line is in the file then.
    pub is_distrusted: bool,
}
impl Header {
    pub fn to_json(&self) -> Value {
        let event = self.event.as_ref().map(|x| json!([x.number, x.time]));
        json!({ "place": self.place, "epoch": self.epoch, "event": event, "full": self.full, "trustsFastStartup": self.trusts_fast_startup, "distrusted": self.is_distrusted })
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
    if known.full > x.time || x.time - known.full >= CHECK_AGAIN { Err(Why::Check) } else { Ok(()) }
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
}
impl Starts {
    /// The service begins. `number`: that of this start of Windows. `new`: a name that nothing has had so far.
    pub fn begin(folder: &Path, number: Option<u32>, new: String) -> Self {
        let path = folder.join("starts.json");
        let before = read(&path).ok().flatten().and_then(|text| serde_json::from_str::<Value>(&text).ok());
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
        let is_noted =
            write(&path, &format!("{}\n", json!({ "epoch": epoch, "running": number, "ended": null }))).is_ok();
        Self { path, epoch: is_noted.then_some(epoch) }
    }
    pub fn epoch(&self) -> Option<&str> {
        self.epoch.as_deref()
    }
    /// Windows is shutting down, and no backup is going on any more.
    pub fn end(&self, number: Option<u32>) {
        if let (Some(epoch), Some(number)) = (&self.epoch, number) {
            // without it everything is read, and that's all
            _ = write(&self.path, &format!("{}\n", json!({ "epoch": epoch, "ended": number })));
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
    #[test]
    fn starts_and_files() {
        let folder = std::env::temp_dir().join(format!("furl-backup-changes-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let begin = |number, new: &str| Starts::begin(&folder, number, new.into());
        let first = begin(Some(1), "a");
        assert_eq!(first.epoch(), Some("a"));
        first.end(Some(1));
        let second = begin(Some(2), "b");
        assert_eq!(second.epoch(), Some("a"), "shut down properly");
        // a power cut
        assert_eq!(begin(Some(3), "c").epoch(), Some("c"));
        // an update or an ordinary stop, while Windows goes on
        assert_eq!(begin(Some(3), "d").epoch(), Some("c"));
        second.end(None);
        assert_eq!(begin(Some(4), "e").epoch(), Some("e"), "nobody knows which start that was");
        fs::write(folder.join("starts.json"), "{").unwrap();
        assert_eq!(begin(Some(5), "f").epoch(), Some("f"));
        assert!(Starts::begin(&folder.join("none"), Some(6), "g".into()).epoch().is_none());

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
