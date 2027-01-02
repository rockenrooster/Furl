//! What is backed up, where to, and when. All profiles lie in one file that only administrators and the service can write (`service`). No password or key is ever in there.
use std::path::{Component, Path, PathBuf};

use furl_engine::archive::keep::Keep;
use furl_engine::{Rank, key_of};
use serde_json::{Map, Value, json};

use crate::when::Often;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum What {
    /// Whole drives, each with the disk that it is on: a PC can start from that.
    Drives(Vec<PathBuf>),
    /// Files and folders.
    Files(Vec<PathBuf>),
}
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Target {
    /// On a disk of this PC, or one that another PC shares.
    Folder(PathBuf),
    /// A Furl Backup Server, by the fingerprint of its certificate. The name is only for people.
    Server { fingerprint: String, name: String },
}
impl Target {
    /// The same for the same place, however somebody has written it.
    pub fn place(&self) -> String {
        match self {
            Self::Folder(path) => path.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase(),
            Self::Server { fingerprint, .. } => format!("server {fingerprint}"),
        }
    }
}
/// What they are called in the file.
const RANKS: [(Rank, &str); 3] = [(Rank::Lowest, "lowest"), (Rank::Low, "low"), (Rank::Normal, "normal")];

/// Where in a profile something is wrong.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    Name,
    What,
    When,
    Keep,
    Target,
}
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Profile {
    /// Never given to another one on this PC.
    pub id: u32,
    /// No other backup anywhere has this number. Every version says whose it is, so nobody adds to the archive of another backup, or deletes something in there, whatever that is called.
    pub owner: u128,
    /// That of this job. If somebody continues the backup on another PC, the versions from there have another one, and this PC adds nothing any more. 0 for the first ones, which didn't have it.
    pub job: u64,
    /// Somebody has chosen to continue a backup of another job here, and there is no version from here so far.
    pub takes_over: bool,
    pub name: String,
    /// What the archive is called, without its folder and ending. It stays when people give the backup another name.
    pub file: String,
    pub what: What,
    pub target: Target,
    pub often: Often,
    /// None: all versions stay. On a server that is up to the server.
    pub keep: Option<Keep>,
    /// Names like "*.tmp".
    pub exclude: Vec<String>,
    pub cpu: Rank,
    pub disk: Rank,
    /// So many threads at most, 0 for as many as the PC has.
    pub threads: u32,
    /// Of whole drives only what has changed since the last backup, if that is known for certain (`changes`).
    pub only_changed: bool,
    /// Versions that somebody has started by hand stay, whatever `keep` says.
    pub keep_manual: bool,
    /// MB a second to and from a server, 0 for no limit.
    pub most_mb: u32,
    /// Nothing happens by itself until somebody goes on.
    pub paused: bool,
    /// Who has set it up (SID). He can open the backup without more rights than he always has, and nobody else can. Empty if nobody knows.
    pub reader: String,
    /// What this PC was called then. Its archives lie in a folder of this name, and stay there if people give the PC another one.
    pub pc: String,
}
impl Profile {
    /// Every night at nine, with fewer versions the older they are, and out of everybody's way.
    pub fn new(id: u32, owner: u128, name: &str, what: What, target: Target) -> Self {
        Self {
            id,
            owner,
            job: 0,
            takes_over: false,
            name: name.into(),
            file: name.into(),
            what,
            target,
            often: Often::At { hour: 21, minute: 0, on: [true; 7] },
            keep: Some(Keep { days: 7, weeks: 4, months: 12, ..Default::default() }),
            exclude: Vec::new(),
            cpu: Rank::Lowest,
            disk: Rank::Lowest,
            threads: 0,
            only_changed: true,
            keep_manual: true,
            most_mb: 0,
            paused: false,
            reader: String::new(),
            pc: String::new(),
        }
    }
    /// Everything that is read, and the folder for the backup.
    pub fn paths(&self) -> impl Iterator<Item = &Path> {
        let (What::Drives(from) | What::Files(from)) = &self.what;
        let to = if let Target::Folder(to) = &self.target { Some(to) } else { None };
        from.iter().chain(to).map(PathBuf::as_path)
    }
    /// What has to be changed before this can be used.
    pub fn problem(&self) -> Option<&'static str> {
        self.mistake().map(|x| x.1)
    }
    /// The same, and where it is, for whoever shows the parts of a profile to people.
    pub fn mistake(&self) -> Option<(Part, &'static str)> {
        let (sources, are_drives) = match &self.what {
            What::Drives(all) => (all, true),
            What::Files(all) => (all, false),
        };
        if !is_name(&self.name) || !is_name(&self.file) {
            return Some((Part::Name, "Give the backup a name that can also be the name of a file."));
        }
        if sources.is_empty() {
            return Some((Part::What, "Choose what to back up."));
        }
        if !sources.iter().all(|x| is_whole(x)) || are_drives && !sources.iter().all(|x| is_drive(x)) {
            return Some((Part::What, "One of the files, folders or drives has no complete path."));
        }
        match &self.often {
            Often::Hours(0) => {
                return Some((Part::When, "Choose how many hours to wait between two backups."));
            }
            Often::At { on, .. } if !on.contains(&true) => {
                return Some((Part::When, "Choose at least one day of the week."));
            }
            Often::At { hour: 24.., .. } | Often::At { minute: 60.., .. } => {
                return Some((Part::When, "Choose a time of day."));
            }
            _ => {}
        }
        if self.keep.is_some_and(|keep| !goes_by_date(&keep)) {
            return Some((Part::Keep, CHOOSE_A_RULE));
        }
        let why = match &self.target {
            // or somebody would rely on it
            Target::Folder(_) if self.most_mb != 0 => "A speed limit only works with a backup server.",
            Target::Folder(to) if !is_whole(to) => "Choose a folder for the backup.",
            // it would be lost together with the drive, and go into the next backup as well
            Target::Folder(to) if are_drives && sources.iter().any(|x| is_below(to, x)) => {
                "The backup can't be on a drive that it contains. Choose another drive."
            }
            Target::Folder(to) if sources.iter().any(|x| is_below(to, x)) => {
                "The backup can't be in a folder that it contains. Choose another folder."
            }
            Target::Server { fingerprint, .. } if fingerprint.is_empty() => "Choose a server for the backup.",
            _ => return None,
        };
        Some((Part::Target, why))
    }

    pub(crate) fn to_json(&self) -> Value {
        let paths = |all: &[PathBuf]| -> Vec<String> { all.iter().map(|x| x.to_string_lossy().into_owned()).collect() };
        let (kind, sources) = match &self.what {
            What::Drives(all) => ("drives", paths(all)),
            What::Files(all) => ("files", paths(all)),
        };
        let target = target_to_json(&self.target);
        let often = match &self.often {
            Often::Hours(n) => json!({ "hours": n }),
            Often::At { hour, minute, on } => json!({ "hour": hour, "minute": minute, "on": on }),
        };
        let keep = self.keep.as_ref().map(keep_to_json);
        let called = |x: Rank| RANKS.iter().find(|y| y.0 == x).map(|y| y.1);
        json!({
            "id": self.id, "owner": format!("{:032x}", self.owner), "job": format!("{:016x}", self.job), "takesOver": self.takes_over, "name": self.name, "file": self.file, kind: sources, "to": target, "often": often, "keep": keep, "exclude": self.exclude, "cpu": called(self.cpu),
            "disk": called(self.disk), "threads": self.threads, "onlyChanged": self.only_changed, "keepManual": self.keep_manual, "mostMB": self.most_mb, "paused": self.paused, "reader": self.reader, "pc": self.pc,
        })
    }
    /// None if anything is missing, or is not known: a backup that does something else than people have chosen is worse than one that says it can't be read.
    pub(crate) fn from_json(v: &Value) -> Option<Self> {
        const KNOWN: [&str; 21] = [
            "id",
            "owner",
            "job",
            "takesOver",
            "name",
            "file",
            "drives",
            "files",
            "to",
            "often",
            "keep",
            "exclude",
            "cpu",
            "disk",
            "threads",
            "onlyChanged",
            "keepManual",
            "mostMB",
            "paused",
            "reader",
            "pc",
        ];
        let fields = known(v, &KNOWN)?;
        let (what, to, often) = (|name| fields.get(name).map(texts), &v["to"], &v["often"]);
        let paths = |all: Vec<String>| all.into_iter().map(PathBuf::from).collect();
        let what = match (what("drives"), what("files")) {
            (Some(all), None) => What::Drives(paths(all?)),
            (None, Some(all)) => What::Files(paths(all?)),
            _ => return None,
        };
        let target = target_from_json(to)?;
        let often = match known(often, &["hours", "hour", "minute", "on"])?.contains_key("hours") {
            true if often.as_object()?.len() == 1 => Often::Hours(number(&often["hours"])?),
            true => return None,
            false => {
                let on: Option<Vec<bool>> = often["on"].as_array()?.iter().map(Value::as_bool).collect();
                let part = |name: &str| number(&often[name]).and_then(|n| u16::try_from(n).ok());
                Often::At { hour: part("hour")?, minute: part("minute")?, on: on?.try_into().ok()? }
            }
        };
        let keep = match fields.get("keep")? {
            Value::Null => None,
            v => Some(keep_from_json(v)?),
        };
        let urgency = |name: &str| RANKS.iter().find(|x| v[name].as_str() == Some(x.1)).map(|x| x.0);
        Some(Self {
            id: number(&v["id"])?,
            owner: text(&v["owner"]).filter(|x| x.len() == 32).and_then(|x| u128::from_str_radix(&x, 16).ok())?,
            job: fields.get("job").map_or(Some(0), |x| u64::from_str_radix(x.as_str()?, 16).ok())?,
            takes_over: fields.get("takesOver").map_or(Some(false), Value::as_bool)?,
            name: text(&v["name"])?,
            file: text(&v["file"])?,
            what,
            target,
            often,
            keep,
            exclude: texts(&v["exclude"])?,
            cpu: urgency("cpu")?,
            disk: urgency("disk")?,
            // the first ones didn't have it
            threads: fields.get("threads").map_or(Some(0), number)?,
            only_changed: fields.get("onlyChanged").map_or(Some(true), Value::as_bool)?,
            keep_manual: fields.get("keepManual").map_or(Some(true), Value::as_bool)?,
            most_mb: number(&v["mostMB"])?,
            paused: v["paused"].as_bool()?,
            reader: text(&v["reader"])?,
            pc: text(&v["pc"])?,
        })
    }
}

pub(crate) fn target_to_json(x: &Target) -> Value {
    match x {
        Target::Folder(to) => json!({ "folder": to.to_string_lossy() }),
        Target::Server { fingerprint, name } => json!({ "server": fingerprint, "name": name }),
    }
}
pub(crate) fn target_from_json(to: &Value) -> Option<Target> {
    Some(match known(to, &["folder", "server", "name"])?.contains_key("folder") {
        true if to.as_object()?.len() == 1 => Target::Folder(text(&to["folder"])?.into()),
        true => return None,
        false => Target::Server { fingerprint: text(&to["server"])?, name: text(&to["name"])? },
    })
}

/// The one that has its archive at the same place already. People have to choose another name or another folder then. In a folder, each PC has one of its own (`run::archive_of`), so two PCs can have backups of the same name there.
pub fn at_the_same_place<'a>(all: &'a [Profile], new: &Profile) -> Option<&'a Profile> {
    let is_same = |x: &&Profile| {
        let is_there = match (&x.target, &new.target) {
            (Target::Folder(a), Target::Folder(b)) => {
                // nobody has said so far which PC that is
                let is_same_pc = x.pc.is_empty() || new.pc.is_empty() || key_of(&x.pc) == key_of(&new.pc);
                is_same_pc && is_below(a, b) && is_below(b, a)
            }
            (Target::Server { fingerprint: a, .. }, Target::Server { fingerprint: b, .. }) => a == b,
            _ => false,
        };
        x.id != new.id && is_there && key_of(&x.file) == key_of(&new.file)
    };
    all.iter().find(is_same)
}

pub(crate) fn keep_to_json(k: &Keep) -> Value {
    json!([k.last, k.days, k.weeks, k.months, k.years])
}
pub(crate) const CHOOSE_A_RULE: &str = "Choose for how many days, weeks or months to keep old versions.";
/// With a number of versions alone, whoever makes that many new ones gets rid of all good ones, within minutes: somebody who has taken over a PC can do that to a server, and here every program can press "Back up now".
pub(crate) fn goes_by_date(keep: &Keep) -> bool {
    Keep { last: 0, ..*keep } != Keep::default()
}
/// Never one that keeps nothing, or that doesn't go by the date.
pub(crate) fn keep_from_json(v: &Value) -> Option<Keep> {
    let all: Option<Vec<u32>> = v.as_array()?.iter().map(number).collect();
    let [last, days, weeks, months, years] = all?.try_into().ok()?;
    Some(Keep { last, days, weeks, months, years }).filter(goes_by_date)
}

/// Of the file. A newer Furl Backup that writes something others would misunderstand makes it larger.
const VERSION: u32 = 1;
pub fn write(all: &[Profile]) -> String {
    let all: Vec<Value> = all.iter().map(Profile::to_json).collect();
    format!("{:#}\n", json!({ "version": VERSION, "profiles": all }))
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Unreadable {
    /// A newer Furl Backup has written it.
    Newer,
    Damaged,
}
/// All of them, or none. Whoever cannot read the file must not write it either, or the profiles would be gone.
pub fn read(file: &str) -> Result<Vec<Profile>, Unreadable> {
    let v: Value = serde_json::from_str(file).map_err(|_| Unreadable::Damaged)?;
    match number(&v["version"]) {
        Some(VERSION) => {}
        Some(n) if n > VERSION => return Err(Unreadable::Newer),
        _ => return Err(Unreadable::Damaged),
    }
    // whoever writes the file again would drop what he does not know
    known(&v, &["version", "profiles"]).ok_or(Unreadable::Damaged)?;
    let all: Option<Vec<Profile>> =
        v["profiles"].as_array().and_then(|all| all.iter().map(Profile::from_json).collect());
    let all = all.ok_or(Unreadable::Damaged)?;
    let is_new = |(i, x): (usize, &Profile)| all[..i].iter().all(|y| x.id != y.id && x.owner != y.owner);
    if all.iter().enumerate().all(is_new) { Ok(all) } else { Err(Unreadable::Damaged) }
}
fn known<'a>(v: &'a Value, names: &[&str]) -> Option<&'a Map<String, Value>> {
    v.as_object().filter(|all| all.keys().all(|name| names.contains(&&name[..])))
}
fn text(v: &Value) -> Option<String> {
    v.as_str().map(Into::into)
}
fn texts(v: &Value) -> Option<Vec<String>> {
    v.as_array()?.iter().map(text).collect()
}
fn number(v: &Value) -> Option<u32> {
    v.as_u64()?.try_into().ok()
}

/// Whether a file can be called that, on every Windows and also with ".furl" behind it.
pub(crate) fn is_name(name: &str) -> bool {
    const DEVICES: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];
    let stem = name.split('.').next().unwrap_or("").trim_end().to_uppercase();
    let port = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"));
    let is_port =
        port.is_some_and(|n| matches!(n.chars().next(), Some('0'..='9' | '¹' | '²' | '³')) && n.chars().count() == 1);
    !name.trim().is_empty()
        && name.chars().count() <= 100
        && !name.contains(|c: char| c.is_control() || r#"\/:*?"<>|"#.contains(c))
        && !name.starts_with(' ')
        && !name.ends_with(['.', ' '])
        && !DEVICES.contains(&&stem[..])
        && !is_port
}
/// "C:\Users" or "\\PC\folder", without any ".." in it, and with a name that comes out of the file with the profiles as it went in.
pub(crate) fn is_whole(path: &Path) -> bool {
    path.is_absolute() && path.to_str().is_some() && !path.components().any(|x| x == Component::ParentDir)
}
/// Nothing but a drive: "C:\".
fn is_drive(path: &Path) -> bool {
    is_whole(path) && path.parent().is_none()
}
/// Whether this lies in that folder, or is the same one, by their names.
fn is_below(path: &Path, folder: &Path) -> bool {
    let names =
        |x: &Path| -> Vec<String> { x.components().map(|x| key_of(&x.as_os_str().to_string_lossy())).collect() };
    names(path).starts_with(&names(folder))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn some() -> Vec<Profile> {
        let server = Target::Server { fingerprint: "a1b2".into(), name: "Büro \"2\"".into() };
        let mut drives = Profile::new(1, 0xabc, "Whole PC", What::Drives(vec![r"C:\".into()]), server);
        let files = What::Files(vec![r"D:\Work".into(), r"\\PC\Photos\2026".into()]);
        let mut second = Profile::new(7, u128::MAX, "Arbeit.alt", files, Target::Folder(r"E:\Backups".into()));
        (drives.threads, drives.most_mb) = (4, 40);
        (second.often, second.keep, second.paused) = (Often::Hours(6), None, true);
        (second.cpu, second.disk) = (Rank::Low, Rank::Normal);
        second.exclude = vec!["*.tmp".into(), "node_modules".into()];
        vec![drives, second]
    }
    #[test]
    fn written_and_read() {
        for all in [vec![], some()] {
            assert_eq!(read(&write(&all)), Ok(all));
        }
        assert!(some().iter().all(|x| x.problem().is_none()));
        let slow = Profile { most_mb: 40, ..some()[1].clone() };
        assert!(slow.problem().is_some_and(|x| x.contains("speed limit")), "nobody would keep to it there");
        let new = Profile::new(1, 2, "x", What::Files(vec![]), Target::Folder("".into()));
        assert_eq!(
            (new.cpu, new.disk, new.threads, new.most_mb),
            (Rank::Lowest, Rank::Lowest, 0, 0),
            "unless people change it"
        );
    }
    /// Whatever is missing, unknown or of another kind: nobody guesses, and nothing is left out in silence.
    #[test]
    fn whatever_else_is_in_the_file() {
        let good: Value = serde_json::from_str(&write(&some())).unwrap();
        let reads = |v: &Value| read(&v.to_string());
        for i in 0..2 {
            let names: Vec<String> = good["profiles"][i].as_object().unwrap().keys().cloned().collect();
            assert_eq!(names.len(), 20);
            for name in &names {
                let mut v = good.clone();
                v["profiles"][i].as_object_mut().unwrap().remove(name);
                if ["onlyChanged", "keepManual", "job", "takesOver"].contains(&&name[..]) {
                    let x = &reads(&v).unwrap()[i];
                    assert!(
                        x.only_changed && x.keep_manual && x.job == 0 && !x.takes_over,
                        "the first ones didn't have these either"
                    );
                    continue;
                }
                if name == "threads" {
                    // the first ones didn't have it, and nobody may lose his backups for that
                    let all = reads(&v).unwrap();
                    assert!(
                        all[i].threads == 0 && Profile { threads: some()[i].threads, ..all[i].clone() } == some()[i]
                    );
                } else {
                    assert_eq!(reads(&v), Err(Unreadable::Damaged), "without {name}");
                }
                for other in [json!(-1), json!(1.5), json!({}), json!([[]]), json!("?!"), json!(1u64 << 40)] {
                    // any text is a name, and the file does not say which ones are good
                    if ["name", "file", "reader", "pc"].contains(&&name[..]) && other.is_string() {
                        continue;
                    }
                    let mut v = good.clone();
                    v["profiles"][i][name] = other.clone();
                    assert_eq!(reads(&v), Err(Unreadable::Damaged), "{name}: {other}");
                }
            }
        }
        for (at, value) in [
            ("/profiles/0/new", json!(1)),
            ("/profiles/0/files", json!([])),
            ("/profiles/0/keep", json!([0, 0, 0, 0, 0])),
            ("/profiles/0/keep", json!([1, 2, 3, 4])),
            ("/profiles/0/keep", json!([5, 0, 0, 0, 0])),
            ("/profiles/0/to/folder", json!("E:\\")),
            ("/profiles/0/often/hours", json!(3)),
            ("/profiles/0/often/on", json!([true, true])),
            ("/profiles/1/id", json!(1)),
            ("/profiles/1/owner", json!(format!("{:032x}", 0xabc))),
            ("/profiles/1/owner", json!("abc")),
            ("/new", json!(1)),
        ] {
            let mut v = good.clone();
            let (parent, name) = at.rsplit_once('/').unwrap();
            v.pointer_mut(parent).unwrap()[name] = value;
            assert_eq!(reads(&v), Err(Unreadable::Damaged), "{at}");
        }
        let with = |version: Value| {
            let mut v = good.clone();
            v["version"] = version;
            reads(&v).unwrap_err()
        };
        assert_eq!(
            (with(json!(2)), with(json!(0)), with(json!("1"))),
            (Unreadable::Newer, Unreadable::Damaged, Unreadable::Damaged)
        );
        let text = write(&some());
        assert!(
            (0..text.trim_end().len()).filter(|&n| text.is_char_boundary(n)).all(|n| read(&text[..n]).is_err()),
            "cut off"
        );
    }
    #[test]
    fn what_cannot_be_used() {
        let says = |change: &dyn Fn(&mut Profile)| {
            let mut x = some().remove(1);
            change(&mut x);
            x.problem().unwrap_or("")
        };
        assert_eq!(says(&|_| ()), "");
        for name in [
            "",
            " ",
            "a/b",
            "C:",
            "what?",
            "end.",
            "end ",
            " a",
            "con",
            "Aux.old",
            "nul ",
            "com1",
            "LPT².x",
            "a\nb",
            &"x".repeat(101),
        ] {
            assert!(says(&|x| x.name = name.into()).contains("name"), "{name:?}");
        }
        for name in ["Whole PC", "conference", "com", "com10", "Büro 2", "备份", "a.b"] {
            assert_eq!(says(&|x| x.name = name.into()), "", "{name:?}");
        }
        assert!(says(&|x| x.what = What::Files(vec![])).contains("what to back up"));
        for path in ["Work", r"\Work", "D:Work", r"D:\Work\..\Private", ""] {
            assert!(says(&|x| x.what = What::Files(vec![path.into()])).contains("complete path"), "{path:?}");
            assert!(says(&|x| x.target = Target::Folder(path.into())).contains("folder for the backup"), "{path:?}");
        }
        assert!(says(&|x| x.what = What::Drives(vec![r"C:\Users".into()])).contains("complete path"));
        assert!(says(&|x| x.often = Often::Hours(0)).contains("hours"));
        assert!(says(&|x| x.often = Often::At { hour: 1, minute: 1, on: [false; 7] }).contains("day of the week"));
        for (hour, minute) in [(24, 0), (0, 60)] {
            assert!(says(&|x| x.often = Often::At { hour, minute, on: [true; 7] }).contains("time of day"));
        }
        assert!(says(&|x| x.keep = Some(Keep::default())).contains("old versions"));
        assert!(says(&|x| x.keep = Some(Keep { last: 5, ..Default::default() })).contains("days, weeks or months"));
        assert_eq!(says(&|x| x.keep = Some(Keep { last: 5, years: 1, ..Default::default() })), "");
        assert!(says(&|x| x.file = "a/b".into()).contains("name"));
        // half a letter, which Windows allows in a name
        let half: std::ffi::OsString = std::os::windows::ffi::OsStringExt::from_wide(&[68, 58, 92, 0xd800]);
        assert!(says(&|x| x.what = What::Files(vec![half.clone().into()])).contains("complete path"));
        let server = |x: &mut Profile| x.target = Target::Server { fingerprint: String::new(), name: "?".into() };
        assert!(says(&server).contains("server"));
    }
    #[test]
    fn two_at_the_same_place() {
        let one = |id, name: &str, to: &str| {
            Profile::new(id, id.into(), name, What::Files(vec![r"C:\x".into()]), Target::Folder(to.into()))
        };
        let all = [one(1, "Daily", r"E:\Backups")];
        let clashes = |x: &Profile| at_the_same_place(&all, x).is_some();
        assert!(clashes(&one(2, "daily", r"e:\backups\")) && !clashes(&one(1, "Daily", r"E:\Backups")));
        assert!(!clashes(&one(2, "Daily 2", r"E:\Backups")) && !clashes(&one(2, "Daily", r"E:\Backups\x")));
        // each PC has a folder of its own
        let from = |id, pc: &str| Profile { pc: pc.into(), ..one(id, "Daily", r"E:\Backups") };
        assert!(at_the_same_place(&[from(1, "Laptop")], &from(2, "Desktop")).is_none());
        for (a, b) in [("Laptop", "LAPTOP"), ("", "Laptop"), ("Laptop", "")] {
            assert!(at_the_same_place(&[from(1, a)], &from(2, b)).is_some(), "{a} {b}");
        }
        // the archive keeps its name, so the old one is still taken
        let mut renamed = all[0].clone();
        renamed.name = "Nightly".into();
        assert!(at_the_same_place(&[renamed], &one(2, "Daily", r"E:\Backups")).is_some());
        let on = |id, server: &str| Profile {
            target: Target::Server { fingerprint: server.into(), name: "x".into() },
            ..one(id, "Daily", "")
        };
        assert!(at_the_same_place(&[on(1, "a")], &on(2, "a")).is_some());
        assert!(at_the_same_place(&[on(1, "a")], &on(2, "b")).is_none() && !clashes(&on(2, "a")));
    }
    /// A backup in itself would grow with every version, and be gone with what it is there for.
    #[test]
    fn a_backup_in_itself() {
        let says =
            |what: What, to: &str| Profile::new(1, 1, "x", what, Target::Folder(to.into())).problem().unwrap_or("");
        let drive = |to| says(What::Drives(vec![r"D:\".into(), r"C:\".into()]), to);
        assert!([r"C:\Backups", r"c:\", r"d:\a\b"].iter().all(|to| drive(to).contains("another drive")));
        assert_eq!((drive(r"E:\"), drive(r"\\C\C$\x")), ("", ""));
        let folder = |to| says(What::Files(vec![r"D:\Work".into()]), to);
        assert!([r"D:\Work", r"d:\WORK\Backups", r"D:/work/x/"].iter().all(|to| folder(to).contains("another folder")));
        assert_eq!((folder(r"D:\Work 2"), folder(r"D:\")), ("", ""));
    }
}
