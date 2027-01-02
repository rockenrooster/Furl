//! The files of the service: the profiles, the ways to servers, and what has become of the backups.
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use crate::job::Report;
use crate::keeper::Keeper;
use crate::model::Stick;
use crate::network::Way;
use crate::profile::{self, Profile, Unreadable};
use crate::service::Last;
use crate::tester::Tester;
use serde_json::{Value, json};

/// Where they are. Only administrators and the service may write there, or whoever can would decide what the service does with its rights.
pub struct Store {
    folder: PathBuf,
}
#[derive(Debug)]
pub enum Trouble {
    /// Nothing is backed up until somebody has looked at that, and nobody writes to the file.
    Profiles(Unreadable),
    Disk(io::Error),
}
impl From<io::Error> for Trouble {
    fn from(e: io::Error) -> Self {
        Self::Disk(e)
    }
}
impl Store {
    pub fn new(folder: &Path) -> Self {
        Self { folder: folder.into() }
    }
    pub fn folder(&self) -> &Path {
        &self.folder
    }
    fn profiles(&self) -> PathBuf {
        self.folder.join("profiles.json")
    }
    fn updates(&self) -> PathBuf {
        self.folder.join("updates.json")
    }
    /// Whether updates are installed without anybody being asked. Not if nobody can read that.
    pub fn updates_itself(&self) -> bool {
        let text = read(&self.updates()).ok().flatten().unwrap_or_default();
        serde_json::from_str::<Value>(&text).is_ok_and(|v| v["automatic"] == true)
    }
    pub fn set_updates_itself(&self, on: bool) -> io::Result<()> {
        write(&self.updates(), &format!("{:#}\n", json!({ "automatic": on })))
    }
    fn sticks(&self) -> PathBuf {
        self.folder.join("sticks.json")
    }
    /// The USB sticks that were made on this PC, and the version of the format about which people have heard that their stick is too old for it. Nothing if nobody can read that: then it is as if none had been made.
    pub fn load_sticks(&self) -> (Vec<Stick>, u32) {
        let text = read(&self.sticks()).ok().flatten().unwrap_or_default();
        let v = serde_json::from_str::<Value>(&text).unwrap_or_default();
        let number = |v: &Value| v.as_u64().and_then(|x| u32::try_from(x).ok());
        let one = |v: &Value| Some(Stick { made: v["made"].as_u64()?, reads: number(&v["reads"])? });
        let all = v["sticks"].as_array().into_iter().flatten().filter_map(one).collect();
        (all, number(&v["told"]).unwrap_or(0))
    }
    pub fn save_sticks(&self, all: &[Stick], told: u32) -> io::Result<()> {
        let all: Vec<Value> = all.iter().map(|x| json!({ "made": x.made, "reads": x.reads })).collect();
        write(&self.sticks(), &format!("{:#}\n", json!({ "sticks": all, "told": told })))
    }
    fn kept(&self) -> PathBuf {
        self.folder.join("server.json")
    }
    /// The folder in which this PC keeps the backups of others, if it does, and who has set that up (SID).
    pub fn load_kept(&self) -> Result<Option<(PathBuf, String)>, Trouble> {
        let Some(text) = read(&self.kept())? else { return Ok(None) };
        let v = serde_json::from_str::<Value>(&text).ok();
        let kept = v.and_then(|v| match v.get("folder")? {
            Value::Null => Some(None),
            folder => Some(Some((folder.as_str()?.into(), v["reader"].as_str()?.into()))),
        });
        kept.ok_or(Trouble::Profiles(Unreadable::Damaged))
    }
    pub fn save_kept(&self, kept: Option<&(PathBuf, String)>) -> io::Result<()> {
        let (folder, reader) = (kept.map(|x| x.0.to_string_lossy()), kept.map(|x| &x.1));
        write(&self.kept(), &format!("{:#}\n", json!({ "folder": folder, "reader": reader })))
    }
    fn past(&self) -> PathBuf {
        self.folder.join("history.json")
    }
    /// None at all if there is no file so far.
    pub fn load_profiles(&self) -> Result<Vec<Profile>, Trouble> {
        read(&self.profiles())?.map_or(Ok(Vec::new()), |text| profile::read(&text).map_err(Trouble::Profiles))
    }
    /// Refuses to write over a file that nobody can read: it may be from a newer Furl Backup.
    pub fn save_profiles(&self, all: &[Profile]) -> Result<(), Trouble> {
        self.load_profiles()?;
        Ok(write(&self.profiles(), &profile::write(all))?)
    }
    fn ways(&self) -> PathBuf {
        self.folder.join("servers.json")
    }
    /// By the fingerprints of the servers.
    pub fn load_ways(&self) -> Result<BTreeMap<String, Way>, Trouble> {
        let Some(text) = read(&self.ways())? else { return Ok(BTreeMap::new()) };
        let all = serde_json::from_str::<Value>(&text).ok();
        let all = all.and_then(|v| v["servers"].as_array()?.iter().map(Way::from_json).collect::<Option<Vec<_>>>());
        let all = all.ok_or(Trouble::Profiles(Unreadable::Damaged))?;
        Ok(all.into_iter().map(|x| (x.fingerprint.clone(), x)).collect())
    }
    pub fn save_ways(&self, all: &BTreeMap<String, Way>) -> Result<(), Trouble> {
        self.load_ways()?;
        let all: Vec<Value> = all.values().map(Way::to_json).collect();
        Ok(write(&self.ways(), &format!("{:#}\n", json!({ "servers": all })))?)
    }
    /// If it can't be read, or is gone, nobody knows how the backups went. Then all of them are due, and an archive that is there is recognised by what its versions say. But none is begun anew.
    pub fn load_past(&self, profiles: &[Profile], now: u64) -> io::Result<Keeper> {
        let all = read(&self.past())?.and_then(|text| Keeper::read(&text, now));
        Ok(all.unwrap_or_else(|| Keeper::forgotten(profiles, now)))
    }
    pub fn save_past(&self, keeper: &Keeper) -> io::Result<()> {
        write(&self.past(), &keeper.write())
    }
    fn tests(&self) -> PathBuf {
        self.folder.join("tests.json")
    }
    /// What has come of the tests. If nobody can read that, or it's much larger than it can ever be, everything is tested anew.
    pub fn load_tests(&self) -> Tester {
        const MOST: u64 = 64 << 20;
        let is_small = fs::metadata(self.tests()).is_ok_and(|x| x.len() <= MOST);
        let text = is_small.then(|| read(&self.tests()).ok().flatten()).flatten();
        text.and_then(|text| Tester::read(&text)).unwrap_or_default()
    }
    pub fn save_tests(&self, all: &Tester) -> io::Result<()> {
        write(&self.tests(), &all.write())
    }
    fn last(&self) -> PathBuf {
        self.folder.join("reports.json")
    }
    /// How the last backups went. It is only there to be looked at, so nobody misses one that can't be read.
    pub fn load_last(&self) -> BTreeMap<u32, Last> {
        let one = |v: &Value| {
            let last = match v["failed"].as_str() {
                Some(why) => Last::Failed(why.into()),
                None => Last::Good(Box::new(Report::from_json(&v["good"])?)),
            };
            Some((v["id"].as_u64()?.try_into().ok()?, last))
        };
        let all = read(&self.last()).ok().flatten().and_then(|text| serde_json::from_str::<Value>(&text).ok());
        all.and_then(|v| Some(v.as_array()?.iter().filter_map(one).collect())).unwrap_or_default()
    }
    pub fn save_last(&self, all: &BTreeMap<u32, Last>) -> io::Result<()> {
        let one = |(id, last): (&u32, &Last)| match last {
            Last::Good(report) => json!({ "id": id, "good": report.to_json() }),
            Last::Failed(why) => json!({ "id": id, "failed": why }),
        };
        write(&self.last(), &format!("{}\n", Value::Array(all.iter().map(one).collect())))
    }
}
/// Two digits for each byte ...
pub(crate) fn digits(bytes: &[u8]) -> String {
    bytes.iter().map(|x| format!("{x:02x}")).collect()
}
/// ... and back.
pub(crate) fn bytes(digits: &str) -> Option<Vec<u8>> {
    let digits = digits.chars().map(|x| x.to_digit(16)).collect::<Option<Vec<u32>>>()?;
    let (pairs, rest) = digits.as_chunks();
    rest.is_empty().then(|| pairs.iter().map(|[a, b]| (a << 4 | b) as u8).collect())
}
/// None if there is no such file. What is no text is damaged, and reads as something that nobody understands.
pub(crate) fn read(path: &Path) -> io::Result<Option<String>> {
    match fs::read(path) {
        Ok(data) => Ok(Some(String::from_utf8(data).unwrap_or_default())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
/// Whatever happens, the old one or the new one is there as a whole.
pub(crate) fn write(path: &Path, text: &str) -> io::Result<()> {
    let new = path.with_extension("new");
    let mut file = File::create(&new)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&new, path)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::profile::{Target, What};

    #[test]
    fn both_files() {
        let folder = std::env::temp_dir().join(format!("furl-backup-store-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let store = Store::new(&folder);
        assert!(store.load_profiles().unwrap().is_empty() && store.load_past(&[], 7).unwrap().past(1).is_none());
        let what = What::Files(vec![r"C:\Users".into()]);
        let all = vec![Profile::new(1, 5, "Daily", what, Target::Folder(r"E:\".into()))];
        store.save_profiles(&all).unwrap();
        assert_eq!(store.load_profiles().unwrap(), all);
        let mut keeper = Keeper::default();
        let now = crate::keeper::Now { time: 1000, on_for: u64::MAX, on_battery: false, is_anybody_there: true };
        assert_eq!(keeper.next(&all, now, &|_| None), Some(1));
        store.save_past(&keeper).unwrap();
        let report =
            Report { version: 3, skipped: vec![("a".into(), "b".into())], skipped_count: 1, ..Default::default() };
        let last = BTreeMap::from([(1, Last::Good(Box::new(report))), (4, Last::Failed("\"why\"".into()))]);
        store.save_last(&last).unwrap();
        assert_eq!(store.load_last(), last);
        // it was running, so it has failed
        assert_eq!(store.load_past(&all, 2000).unwrap().past(1).unwrap().failed_at, 2000);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 3, "nothing else stays");
        // whatever nobody understands stays as it is
        for bad in [&b"{ \"version\": 2, \"profiles\": [] }"[..], b"", b"\xff\xfe", b"{}"] {
            fs::write(store.profiles(), bad).unwrap();
            assert!(matches!(store.load_profiles(), Err(Trouble::Profiles(_))));
            assert!(matches!(store.save_profiles(&all), Err(Trouble::Profiles(_))));
            assert_eq!(fs::read(store.profiles()).unwrap(), bad);
            // that one is only a memory
            fs::write(store.past(), bad).unwrap();
            fs::write(store.last(), bad).unwrap();
            assert!(store.load_last().is_empty());
            let past = store.load_past(&all, 3).unwrap();
            assert!(past.past(1).is_some_and(|x| x.is_forgotten && x.good.is_none() && x.began.is_none()));
            store.save_past(&keeper).unwrap();
        }
        // a half-written one from before is in nobody's way
        fs::write(store.past().with_extension("new"), "half").unwrap();
        store.save_past(&keeper).unwrap();
        assert!(store.load_past(&all, 3).unwrap().past(1).is_some_and(|x| !x.is_forgotten));
        fs::remove_dir_all(&folder).unwrap();
        assert!(matches!(store.save_profiles(&all), Err(Trouble::Disk(_))));
    }
}
