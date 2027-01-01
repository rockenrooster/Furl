//! What the service does all the time: starts backups when they are due, waits for them, and remembers how they went. Whoever calls `tick` every few seconds says what time it is.
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::job::{End, Job, Order, Report};
use crate::keeper::{Keeper, Now};
use crate::network::Way;
use crate::profile::{Profile, Target, at_the_same_place};
use crate::run::archive_in;
use crate::store::{Store, Trouble as StoreTrouble};
use crate::when::{Calendar, Past, Trouble};

/// How the last backup of a profile ended, in words for people.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Last {
    Good(Report),
    Failed(String),
}
/// What people see of a backup.
pub struct State<'a> {
    pub profile: &'a Profile,
    pub past: Option<&'a Past>,
    pub last: Option<&'a Last>,
    /// Bytes that are done and all of them, if it is going on.
    pub progress: Option<(u64, u64)>,
    /// It waits for another one.
    pub is_waiting: bool,
    /// What people have heard about it.
    pub trouble: Option<Trouble>,
}
/// Why a change was not made.
#[derive(Debug)]
pub enum Refusal {
    /// In words for people.
    No(&'static str),
    Store(StoreTrouble),
}
impl From<StoreTrouble> for Refusal {
    fn from(e: StoreTrouble) -> Self {
        Self::Store(e)
    }
}

pub struct Service {
    store: Store,
    /// This program, which makes each backup in a process of its own.
    program: PathBuf,
    /// What this PC is called.
    pc: String,
    /// Never in tests: they stay away from real drives.
    shadow_copies: bool,
    profiles: Vec<Profile>,
    keeper: Keeper,
    /// To the servers that this PC is connected to, by their fingerprints.
    ways: BTreeMap<String, Way>,
    job: Option<(u32, Job)>,
    /// Where the one goes that is going on, as `Target::place` has it. Somebody can choose another place meanwhile.
    goes_to: String,
    last: BTreeMap<u32, Last>,
    /// At the last `tick`.
    time: u64,
}
impl Service {
    /// An error if the profiles can't be read: then nothing is backed up, and nobody writes over them.
    pub fn new(store: Store, program: &Path, pc: &str, shadow_copies: bool, time: u64) -> Result<Self, StoreTrouble> {
        let (profiles, ways) = (store.load_profiles()?, store.load_ways()?);
        let keeper = store.load_past(&profiles, time)?;
        let (program, pc, last) = (program.into(), pc.into(), store.load_last());
        Ok(Self {
            store,
            program,
            pc,
            shadow_copies,
            profiles,
            keeper,
            ways,
            job: None,
            goes_to: String::new(),
            last,
            time,
        })
    }

    /// Returns what people should hear now. An error if the history can't be written. Then no backup begins, as nobody would know of it after the next start of the PC.
    pub fn tick(&mut self, now: Now, calendar: Calendar) -> io::Result<Vec<(u32, Trouble)>> {
        self.time = now.time;
        if let Some((id, end)) = self.job.as_mut().and_then(|(id, job)| Some((*id, job.end()?))) {
            self.job = None;
            self.ended(id, end, now.time);
            self.store.save_past(&self.keeper)?;
        }
        if let Some(id) = self.keeper.next(&self.profiles, now, calendar) {
            self.goes_to = self.profiles.iter().find(|x| x.id == id).map_or(String::new(), |x| x.target.place());
            // it counts as running from here on, so a PC that goes off now tries it again
            let begun = self.store.save_past(&self.keeper).map(|()| self.begin(id));
            if !matches!(begun, Ok(Ok(()))) {
                let why = begun.and_then(|x| x).unwrap_err();
                self.ended(id, End::Failed(why.to_string()), now.time);
                self.store.save_past(&self.keeper)?;
            }
        }
        let news = self.keeper.news(&self.profiles, now, calendar);
        if !news.is_empty() {
            // if that can't be written people hear it once more after the next start, and that's better than not at all
            _ = self.store.save_past(&self.keeper);
        }
        Ok(news)
    }
    fn begin(&mut self, id: u32) -> io::Result<()> {
        let profile = self.profiles.iter().find(|x| x.id == id).ok_or(io::ErrorKind::NotFound)?.clone();
        let (folder, way) = match &profile.target {
            Target::Folder(folder) => (folder.clone(), None),
            // nothing is ever made there, it only is a name
            Target::Server { fingerprint, name } => (name.into(), self.ways.get(fingerprint).cloned()),
        };
        let order = Order {
            archive: archive_in(&folder, &profile),
            way,
            had_one: self.keeper.past(id).is_some_and(|x| x.had_one_at(&self.goes_to)),
            shadow_copy: self.shadow_copies,
            // all archives of this PC lie in the same folder there
            readers: self.shadow_copies.then(|| {
                let same = self.profiles.iter().filter(|x| x.target == profile.target).map(|x| x.reader.clone());
                same.filter(|x| !x.is_empty()).collect()
            }),
            profile,
        };
        self.job = Some((id, Job::start(&self.program, &order)?));
        Ok(())
    }
    fn ended(&mut self, id: u32, end: End, time: u64) {
        let last = match end {
            End::Good(report) => Some(Last::Good(report)),
            End::Failed(why) => Some(Last::Failed(why)),
            End::Crashed => Some(Last::Failed("The backup ended unexpectedly.".into())),
            // whoever has stopped it knows
            End::Stopped => None,
        };
        self.keeper.end(matches!(last, Some(Last::Good(_))), time);
        if self.profiles.iter().any(|x| x.id == id && x.target.place() != self.goes_to) {
            self.keeper.move_from(id, self.goes_to.clone());
        }
        if let Some(last) = last.filter(|_| self.profiles.iter().any(|x| x.id == id)) {
            self.last.insert(id, last);
            self.last.retain(|id, _| self.profiles.iter().any(|x| x.id == *id));
            // that is only there to be looked at
            _ = self.store.save_last(&self.last);
        }
    }

    pub fn states(&self) -> Vec<State<'_>> {
        let mut all = Vec::new();
        for profile in &self.profiles {
            let job = self.job.as_ref().filter(|x| x.0 == profile.id);
            all.push(State {
                profile,
                past: self.keeper.past(profile.id),
                last: self.last.get(&profile.id),
                progress: job.map(|x| x.1.progress()),
                is_waiting: self.keeper.is_waiting(profile.id),
                trouble: self.keeper.trouble(profile.id),
            });
        }
        all
    }
    /// "Back up now". False if there is no such backup.
    pub fn back_up_now(&mut self, id: u32) -> bool {
        let is_there = self.profiles.iter().any(|x| x.id == id);
        if is_there {
            self.keeper.ask(id);
        }
        is_there
    }
    /// It ends within a moment, and the archive has all that was in it before. One that waits for another one doesn't begin.
    pub fn stop(&mut self, id: u32) {
        self.keeper.take_back(id);
        self.job.iter_mut().filter(|x| x.0 == id).for_each(|x| x.1.stop());
    }
    /// A new one, or other settings for one that is there, by its number.
    pub fn set(&mut self, mut profile: Profile) -> Result<(), Refusal> {
        if let Some(why) = profile.problem() {
            return Err(Refusal::No(why));
        }
        if at_the_same_place(&self.profiles, &profile).is_some() {
            return Err(Refusal::No("Another backup with this name is in the same place. Choose another name."));
        }
        let mut all = self.profiles.clone();
        match all.iter_mut().find(|x| x.id == profile.id) {
            // whose archive that is never changes, or it would belong to nobody
            Some(old) if (old.owner, &old.file) != (profile.owner, &profile.file) => {
                return Err(Refusal::No("This backup was changed in the meantime. Please try again."));
            }
            Some(old) => {
                profile.reader.clone_from(&old.reader);
                profile.pc.clone_from(&old.pc);
                *old = profile;
            }
            None => {
                profile.pc.clone_from(&self.pc);
                all.push(profile);
            }
        }
        // First that there has been none of it so far. If nothing at all was written about a backup, nobody would know whether there was.
        self.store.load_profiles()?;
        self.keeper.follow(&all, self.time);
        for (old, new) in self.profiles.iter().zip(&all) {
            if old.target.place() != new.target.place() {
                self.keeper.move_from(new.id, old.target.place());
            }
        }
        self.store.save_past(&self.keeper).map_err(StoreTrouble::Disk)?;
        self.store.save_profiles(&all)?;
        self.profiles = all;
        Ok(())
    }
    /// The PC is shutting down. What is going on breaks off, and is tried again after the next start.
    pub fn end(&mut self) {
        self.job = None;
    }
    /// It is not made any more. The archive stays, with all its versions.
    pub fn remove(&mut self, id: u32) -> Result<(), Refusal> {
        let all: Vec<Profile> = self.profiles.iter().filter(|x| x.id != id).cloned().collect();
        self.store.save_profiles(&all)?;
        self.profiles = all;
        self.stop(id);
        self.last.remove(&id);
        Ok(())
    }
    /// This PC is connected to that server now, or the server has another address.
    pub fn know(&mut self, way: Way) -> Result<(), Refusal> {
        let mut all = self.ways.clone();
        all.insert(way.fingerprint.clone(), way);
        self.store.save_ways(&all)?;
        self.ways = all;
        Ok(())
    }
    /// This PC doesn't go to that server any more, and the backups that are there stay. Refused as long as there are backups that need it.
    pub fn forget(&mut self, fingerprint: &str) -> Result<(), Refusal> {
        let goes_there = |x: &Profile| matches!(&x.target, Target::Server { fingerprint: to, .. } if to == fingerprint);
        if self.profiles.iter().any(goes_there) {
            return Err(Refusal::No(
                "There are still backups that go to this server. Remove them first. What is on the server stays.",
            ));
        }
        let mut all = self.ways.clone();
        all.remove(fingerprint);
        self.store.save_ways(&all)?;
        self.ways = all;
        Ok(())
    }
    pub fn ways(&self) -> &BTreeMap<String, Way> {
        &self.ways
    }
    /// What this PC is called.
    pub fn pc(&self) -> &str {
        &self.pc
    }
    /// For a new one. Numbers of backups that are gone may still stand in the history until the next `tick`.
    pub fn free_id(&self) -> u32 {
        (1..).find(|id| self.profiles.iter().all(|x| x.id != *id) && self.keeper.past(*id).is_none()).unwrap_or(0)
    }
}
