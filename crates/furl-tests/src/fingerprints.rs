//! Whether an archive with versions tells the truth about what it has.
use std::path::Path;
use std::sync::atomic::AtomicU64;

use furl_engine::archive::container::Container;
use furl_engine::archive::decode::Ranges;
use furl_engine::archive::group::Job;
use furl_engine::archive::older::{Print, Prints};
use furl_engine::archive::read::restore;
use furl_engine::base::pool::Pool;
use furl_engine::base::sha256::sha256;
use furl_engine::*;

/// All fingerprints, and those that do not say what lies there. None if something cannot be read.
pub fn fingerprints(archive: &Path, password: &str) -> Option<(Vec<Print>, Vec<Print>)> {
    let (stop, not_counted) = (StopToken::new(), AtomicU64::new(0));
    let c = Container::open(archive, password, &stop).ok()?;
    let pool = Pool::new(2).ok()?;
    let all = Prints::load(&c).ok()?.all;
    let mut wrong = Vec::new();
    for g in &c.index.groups {
        let mine: Vec<&Print> = all.iter().filter(|p| (g.held..g.held_end()).contains(&p.at)).collect();
        let mut which = Ranges::default();
        mine.iter().for_each(|p| which.add(p.at - g.held, p.size.into()));
        let there = restore(&c, g, &which, Job { pool: &pool, stop: &stop, bytes_done: &not_counted }, false).ok()?;
        for p in mine {
            let sum = sha256(there.bytes(p.at, p.size as usize)?);
            if !p.digest.iter().flat_map(|x| x.to_le_bytes()).eq(sum[..24].iter().copied()) {
                wrong.push(*p);
            }
        }
    }
    Some((all, wrong))
}
