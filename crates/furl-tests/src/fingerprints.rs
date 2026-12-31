//! Whether an archive with versions tells the truth about what it has.
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::AtomicU64;

use furl_engine::archive::container::Container;
use furl_engine::archive::decode::Ranges;
use furl_engine::archive::group::Job;
use furl_engine::archive::older::{Print, Prints, parts_of};
use furl_engine::archive::read::restore;
use furl_engine::base::pool::Pool;
use furl_engine::base::sha256::sha256;
use furl_engine::*;

/// All fingerprints, and those that do not say what lies there. None if something cannot be read.
pub fn fingerprints(archive: &Path, password: &str) -> Option<(Vec<Print>, Vec<Print>)> {
    let (stop, not_counted) = (StopToken::new(), AtomicU64::new(0));
    let c = Container::open(archive, password, &stop).ok()?;
    let pool = Pool::new(2).ok()?;
    let Prints { own, scattered, .. } = Prints::load(&c).ok()?;
    let all = [own.all, scattered.all].concat();
    let groups = &c.index.groups;
    // a piece can lie in parts, with something from other groups in it
    let parts: Vec<Vec<(usize, u64, u64)>> = all.iter().map(|p| parts_of(groups, p)).collect::<Option<_>>()?;
    let mut which: BTreeMap<usize, Ranges> = BTreeMap::new();
    parts.iter().flatten().for_each(|&(g, from, size)| which.entry(g).or_default().add(from, size));
    let mut there = BTreeMap::new();
    for (&g, which) in &which {
        let job = Job { pool: &pool, stop: &stop, bytes_done: &not_counted };
        there.insert(g, restore(&c, &groups[g], which, job, false).ok()?);
    }
    let mut wrong = Vec::new();
    for (p, parts) in all.iter().zip(parts) {
        let bytes: Option<Vec<&[u8]>> =
            parts.iter().map(|&(g, from, size)| there[&g].bytes(groups[g].held + from, size as usize)).collect();
        let sum = sha256(&bytes?.concat());
        if !p.digest.iter().flat_map(|x| x.to_le_bytes()).eq(sum[..24].iter().copied()) {
            wrong.push(*p);
        }
    }
    Some((all, wrong))
}
