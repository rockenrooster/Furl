//! A file, or several ones that have been cut from one and are called a.001, a.002 and so on.
use core::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::archive::io::{File, Readable, Refused, allow_many_files, asked_by};
use crate::archive::program::{archive_behind, sections};
use crate::base::Res;
use crate::base::heap::Roomy;
use crate::base::pool::lock;
use crate::{Errc, Result, StopToken};

/// Places that the disk has refused to read, by file. An archive is opened several times until everything in it is out, and each refusal can take seconds.
#[derive(Default)]
pub struct Known(Mutex<Vec<(PathBuf, Arc<Refused>)>>);
impl Known {
    fn of(&self, path: &Path) -> Arc<Refused> {
        let mut all = lock(&self.0);
        if let Some((_, there)) = all.iter().find(|x| x.0 == path) {
            return there.clone();
        }
        let new = Arc::<Refused>::default();
        all.add((path.to_path_buf(), new.clone()));
        new
    }
    /// Whether there are any.
    pub fn any(&self) -> bool {
        lock(&self.0).iter().any(|x| x.1.any())
    }
}

pub struct Volumes {
    files: Vec<(File, Arc<Refused>)>,
    /// Where each of them ends in the whole.
    ends: Vec<u64>,
    /// What is in front of the archive: a program that unpacks it.
    front: u64,
    /// Just this stretch, and bytes that come behind it as if they were there.
    only: Option<(Range<u64>, Vec<u8>)>,
}
fn is_first(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "001")
}
/// Behind a.999 comes a.1000.
fn part(first: &Path, number: u32) -> PathBuf {
    first.with_extension(format!("{number:03}"))
}
/// All that belong to the first one.
pub fn other_parts(first: &Path) -> Vec<PathBuf> {
    if is_first(first) { (2..).map(|n| part(first, n)).take_while(|p| p.exists()).collect() } else { Vec::new() }
}
/// The one that is not there although a later one is.
pub fn missing(first: &Path) -> Option<PathBuf> {
    let n = (2..).find(|&n| !part(first, n).exists()).filter(|_| is_first(first))?;
    (n + 1..n + 10).any(|later| part(first, later).exists()).then(|| part(first, n))
}
impl Readable for Volumes {
    fn size(&self) -> Result<u64> {
        Ok(self.size())
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        Until(self, &asked_by()).read_at(offset, to)
    }
}
/// The same for a job that somebody may stop: a disk can take its time.
pub struct Until<'a>(pub &'a Volumes, pub &'a StopToken);
impl Readable for Until<'_> {
    fn size(&self) -> Result<u64> {
        Ok(self.0.size())
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        self.0.read(offset, to, self.1).map_err(|fault| fault.into_error(self.0.files[0].0.path()))
    }
}
impl Volumes {
    /// All of them that lie next to the first one.
    pub fn open(path: &Path, known: &Known) -> Result<Self> {
        let mut v = Self::single(path, known)?;
        let mut n = 2;
        while is_first(path) {
            match File::open(&part(path, n)) {
                Err(e) if e.code == Errc::NotFound => break,
                file => v.add(file?, known)?,
            }
            n += 1;
        }
        Ok(v)
    }
    /// Files that belong together, whatever they are called.
    pub fn of(paths: &[PathBuf], known: &Known) -> Result<Self> {
        let mut v = Self { files: Vec::new(), ends: Vec::new(), front: 0, only: None };
        if paths.len() > 500 {
            allow_many_files();
        }
        paths.iter().try_for_each(|path| v.add(File::open(path)?, known))?;
        Ok(v)
    }
    /// Just this file.
    pub fn single(path: &Path, known: &Known) -> Result<Self> {
        Self::of(&[path.to_path_buf()], known)
    }
    /// From where on it is an archive, if it begins with a program.
    pub fn without_program(self) -> Res<Self> {
        let front = archive_behind(&self)?.map_or(0, |behind| behind.start);
        Ok(self.from(front))
    }
    /// What lies behind the program, whatever that is.
    pub fn behind_program(self) -> Res<Self> {
        let front = sections(&self)?.map_or(0, |(_, end)| end);
        Ok(self.from(front))
    }
    const fn from(mut self, front: u64) -> Self {
        self.front = front;
        self
    }
    /// Just a stretch of it, and bytes that come behind that as if they were there.
    pub fn only(self, stretch: Range<u64>, behind: Vec<u8>) -> Self {
        Self { only: Some((stretch, behind)), ..self }
    }
    /// It says that there are others, and none of them is there.
    pub fn is_alone(&self, path: &Path) -> bool {
        is_first(path) && self.files.len() == 1
    }
    /// Where each file ends in the whole.
    pub fn ends(&self) -> &[u64] {
        &self.ends
    }
    pub fn has_program(&self) -> bool {
        self.front != 0
    }
    fn add(&mut self, file: File, known: &Known) -> Result {
        let end = self.ends.last().copied().unwrap_or(0) + file.size()?;
        self.ends.push(end);
        let refused = known.of(file.path());
        self.files.push((file, refused));
        Ok(())
    }
    pub fn size(&self) -> u64 {
        match &self.only {
            Some((stretch, behind)) => stretch.end - stretch.start + behind.len() as u64,
            None => self.ends.last().map_or(0, |end| end.saturating_sub(self.front)),
        }
    }
    /// Returns fewer bytes only at the end. In place of what the disk refuses there is something that means nothing. Whoever has no checksums has to ask for these places.
    pub fn read(&self, offset: u64, to: &mut [u8], stop: &StopToken) -> Res<usize> {
        let Some((stretch, behind)) = &self.only else { return self.read_files(offset, to, stop) };
        let size = stretch.end - stretch.start;
        let mut done = size.saturating_sub(offset).min(to.len() as u64) as usize;
        if done != 0 {
            let got = self.read_files(stretch.start + offset, &mut to[..done], stop)?;
            if got != done {
                return Ok(got);
            }
        }
        let more = usize::try_from(offset.saturating_sub(size)).ok().and_then(|from| behind.get(from..));
        let more = more.unwrap_or_default();
        let n = more.len().min(to.len() - done);
        to[done..done + n].copy_from_slice(&more[..n]);
        done += n;
        Ok(done)
    }
    fn read_files(&self, offset: u64, to: &mut [u8], stop: &StopToken) -> Res<usize> {
        let (mut at, mut done) = (offset.saturating_add(self.front), 0);
        for k in self.ends.partition_point(|&end| end <= at)..self.files.len() {
            let begin = if k != 0 { self.ends[k - 1] } else { 0 };
            let n = ((to.len() - done) as u64).min(self.ends[k] - at) as usize;
            let (file, refused) = &self.files[k];
            let got = refused.read(file, at - begin, &mut to[done..done + n], false, stop)?;
            (at, done) = (at + got as u64, done + got);
            if got != n || done == to.len() {
                break;
            }
        }
        Ok(done)
    }
    /// The first byte of a stretch that the disk has refused to read.
    pub fn first_refused(&self, part: Range<u64>) -> Option<u64> {
        let Some((stretch, _)) = &self.only else { return self.first_refused_in_files(part) };
        let there = |at: u64| at.saturating_add(stretch.start).min(stretch.end);
        self.first_refused_in_files(there(part.start)..there(part.end)).map(|at| at - stretch.start)
    }
    fn first_refused_in_files(&self, part: Range<u64>) -> Option<u64> {
        let part = part.start.saturating_add(self.front)..part.end.saturating_add(self.front);
        let first = self.ends.partition_point(|&end| end <= part.start);
        (first..self.files.len()).find_map(|k| {
            let begin = if k != 0 { self.ends[k - 1] } else { 0 };
            let its = part.start.max(begin) - begin..part.end.min(self.ends[k]).saturating_sub(begin);
            self.files[k].1.first_in(&its).map(|at| begin + at - self.front)
        })
    }
    /// What it was called before it was cut.
    pub fn name(path: &Path) -> PathBuf {
        if is_first(path) { path.with_extension("") } else { path.to_path_buf() }
    }
    /// Whether it is the first of several files that have been cut from one. What replaces it would not fit to the others.
    pub fn is_in_parts(path: &Path) -> bool {
        is_first(path)
    }
}
