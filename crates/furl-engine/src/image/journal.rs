//! The log of an NTFS volume (`$LogFile`). Before Windows changes anything about its files, it writes down there what it is going to do and in which clusters. If it is interrupted, it does the last changes once more when it opens the volume the next time.
//!
//! So nobody may move the clusters of a volume whose log still has something to be done: Windows would write into the places where these things were before, over whatever is there now. Nobody may empty such a log either, because then only some of the last changes would be on the disk.
//!
//! When Windows closes a volume, and when it makes a shadow copy, it does everything first and then writes that there is nothing left. That is what is looked for here. Such a log stays as it is. Windows numbers the entries and writes the number of the last one into every record that it has changed;
//! in a log that somebody has emptied the numbers begin anew, far below those in the records. In trials Windows coped with that, but nobody has to rely on it.
//!
//! The structures are those that people have described who look for traces on disks. What Windows really leaves there was tried with LTSC 2019 and Windows 11, see "The log of a drive" in docs/RESEARCH.md.
use super::ntfs::{LOG, Ntfs, mend, number, u16_at, u32_at};
use crate::base::{Fault, Res, heap};

const PAGE: usize = 4096;
const PAGE_OF_ENTRIES: &[u8] = b"RCRD";
/// The entries begin behind these: two that say where, and two with copies of the last page.
const FRONT: u64 = 4 * PAGE as u64;
/// Smaller ones are not made by anybody.
const LEAST: u64 = 64 * PAGE as u64;

/// What stands at the beginning, twice.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Start {
    /// The number of the last entry when this was written.
    last: u64,
    /// So many bits of such a number say how often the log has begun again at its front. The others say where the entry stands, in units of eight bytes.
    bits: u32,
    /// Everything was done, and nobody has begun with anything new.
    is_clean: bool,
    /// The entry with which NTFS begins if it has to do something once more.
    begin: u64,
    /// Where the entries begin in a page.
    data: usize,
}
impl Start {
    /// None if this is no page that anybody has written, or not all of it.
    fn read(page: &mut [u8; PAGE], size: u64) -> Option<Self> {
        // the other one is what chkdsk leaves
        if !matches!(&page[..4], b"RSTR" | b"CHKD") {
            return None;
        }
        mend(page).ok()?;
        let read = || -> Res<Option<Self>> {
            let sizes = [u32_at(page, 16)?, u32_at(page, 20)?];
            // The higher ones belong to volumes that are open. There is nothing that is known of others.
            let version = [u16_at(page, 28)?, u16_at(page, 26)?];
            let area = u16_at(page, 24)?;
            let field = |at: usize, size: usize| number(page, area + at, size);
            let (clients, first_client, flags) = (field(8, 2)?, field(12, 2)?, field(14, 2)?);
            let client = area + field(22, 2)? as usize;
            let bits = field(16, 4)? as u32;
            // the places are as large as the log is long
            let fits = (1..=61).contains(&bits) && size <= 8 << (64 - bits);
            if sizes != [PAGE; 2] || version != [1, 1] || clients != 1 || field(24, 8)? != size || !fits {
                return Ok(None);
            }
            const NOBODY: u64 = 0xFFFF;
            const CLEAN: u64 = 2;
            Ok(Some(Self {
                last: field(0, 8)?,
                bits,
                is_clean: flags & CLEAN != 0 && matches!(first_client, 0 | NOBODY),
                begin: number(page, client + 8, 8)?,
                data: field(38, 2)? as usize,
            }))
        };
        read().ok().flatten()
    }
    /// Where an entry stands.
    fn place(&self, entry: u64) -> u64 {
        (entry & ((1 << (64 - self.bits)) - 1)) << 3
    }
}

/// Whether the map of a volume says all that is in use. Windows writes into the log that a file has got a cluster, and into the map only later. So as long as something is left to be done, a cluster that is free by the map can have a file in it. Whatever is wrong with the log means no.
pub fn map_is_complete(volume: &Ntfs) -> Res<bool> {
    let look = || {
        let (log, size) = volume.place_of(LOG)?;
        last_of_finished(size, &|at, to| volume.read_in(&log, at, to))
    };
    match look() {
        Ok(last) => Ok(last.is_some()),
        Err(Fault::Damaged) => Ok(false),
        Err(e) => Err(e),
    }
}

/// The number of the last entry, if nothing is left to be done in this log. `read` gives any part of it. An error only if that does not work: whatever else is wrong with it means no.
pub fn last_of_finished(size: u64, read: &dyn Fn(u64, &mut [u8]) -> Res) -> Res<Option<u64>> {
    if size < LEAST || size % PAGE as u64 != 0 {
        return Ok(None);
    }
    let page_at = |at: u64| -> Res<[u8; PAGE]> {
        let mut page = [0; PAGE];
        read(at, &mut page)?;
        Ok(page)
    };
    let mut pages = [page_at(0)?, page_at(PAGE as u64)?];
    if pages.as_flattened().iter().all(|b| *b == 0xFF) {
        return Ok(Some(0)); // nobody has ever opened this volume, or somebody has emptied its log
    }
    // The newer one counts. But if one of them was not written to its end, something has gone wrong at the last moment.
    let [Some(one), Some(two)] = pages.each_mut().map(|page| Start::read(page, size)) else { return Ok(None) };
    if one != two || !one.is_clean || one.begin != one.last {
        return Ok(None);
    }
    // the last entry has to be the one that says that there is nothing to do
    let at = one.place(one.last);
    let (first, inside) = (at / PAGE as u64 * PAGE as u64, (at % PAGE as u64) as usize);
    /// What stands in front of every entry, how much is needed of the one that is looked for, and how long it can be.
    const HEAD: usize = 48;
    const NEEDED: usize = 64;
    const MOST: usize = 512;
    if first < FRONT || first >= size || inside < one.data || inside + HEAD > PAGE || one.data + MOST > PAGE {
        return Ok(None);
    }
    let entries_at = |at: u64| -> Res<Option<[u8; PAGE]>> {
        let mut page = page_at(at)?;
        Ok((&page[..4] == PAGE_OF_ENTRIES && mend(&mut page).is_ok()).then_some(page))
    };
    let Some(page) = entries_at(first)? else { return Ok(None) };
    let (entry, length, kind) = (number(&page, inside, 8)?, u32_at(&page, inside + 24)?, u32_at(&page, inside + 32)?);
    /// It is no change, but says where to begin.
    const IS_CHECKPOINT: usize = 2;
    if entry != one.last || kind != IS_CHECKPOINT || !(NEEDED..=MOST).contains(&length) {
        return Ok(None);
    }
    let (mut what, here) = ([0; NEEDED], NEEDED.min(PAGE - inside - HEAD));
    what[..here].copy_from_slice(&page[inside + HEAD..][..here]);
    if here < NEEDED {
        // it goes on in the next page, and behind the last one comes the first one again
        let next = first + PAGE as u64;
        let Some(page) = entries_at(if next == size { FRONT } else { next })? else { return Ok(None) };
        what[here..].copy_from_slice(&page[one.data..][..NEEDED - here]);
    }
    // Nothing is open, no page still has to be written, and no change is only half done: these are the places and the sizes of the lists of all that.
    let nothing = what[16..].iter().all(|b| *b == 0);
    Ok(if nothing && newest(size, read)? <= one.last { Some(one.last) } else { None })
}
/// The highest number of an entry anywhere in the log. What does not look like a page that somebody has written has none.
fn newest(size: u64, read: &dyn Fn(u64, &mut [u8]) -> Res) -> Res<u64> {
    let mut some: Vec<u8> = heap::filled(0, 256 * PAGE);
    let (mut at, mut newest) = (2 * PAGE as u64, 0);
    while at < size {
        let count = (size - at).min(some.len() as u64) as usize;
        read(at, &mut some[..count])?;
        for page in some[..count].chunks_exact_mut(PAGE) {
            if &page[..4] == PAGE_OF_ENTRIES && mend(page).is_ok() {
                // the last one that ends in it, and the last one at all. In copies of pages that are not full yet the place of the page stands there instead.
                newest = newest.max(number(page, 32, 8)?).max(if at < FRONT { 0 } else { number(page, 8, 8)? });
            }
            at += PAGE as u64;
        }
    }
    Ok(newest)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A log with nothing left to do, as Windows leaves it. `last`: the number of its last entry.
    pub fn done(size: usize, last: u64) -> Vec<u8> {
        let mut log = vec![0xFF; size];
        let put =
            |to: &mut [u8], at: usize, n: u64, size: usize| to[at..at + size].copy_from_slice(&n.to_le_bytes()[..size]);
        let bits = 64 - (size as u64 / 8).next_power_of_two().ilog2();
        for page in log.chunks_exact_mut(PAGE).take(2) {
            page.fill(0);
            page[..4].copy_from_slice(b"RSTR");
            for (at, n, size) in
                [(4, 30, 2), (6, 9, 2), (16, 4096, 4), (20, 4096, 4), (24, 48, 2), (26, 1, 2), (28, 1, 2)]
            {
                put(page, at, n, size);
            }
            let area = [
                (0, last, 8),
                (8, 1, 2),
                (10, 0xFFFF, 2),
                (12, 0, 2),
                (14, 2, 2),
                (16, u64::from(bits), 4),
                (22, 64, 2),
                (24, size as u64, 8),
                (36, 48, 2),
                (38, 64, 2),
            ];
            area.into_iter().for_each(|(at, n, size)| put(page, 48 + at, n, size));
            put(page, 48 + 64 + 8, last, 8);
            protect(page);
        }
        let place = ((last & ((1 << (64 - bits)) - 1)) << 3) as usize;
        let mut entry = vec![0; 48 + 112];
        for (at, n, size) in [(0, last, 8), (24, 112, 4), (32, 2, 4), (48, 1, 4), (56, last - 11, 8)] {
            put(&mut entry, at, n, size);
        }
        let (mut at, mut rest) = (place, &entry[..]);
        while !rest.is_empty() {
            let page = &mut log[at / PAGE * PAGE..][..PAGE];
            page.fill(0);
            page[..4].copy_from_slice(b"RCRD");
            for (at, n, size) in [(4, 40, 2), (6, 9, 2), (8, last, 8), (32, last, 8)] {
                put(page, at, n, size);
            }
            let (here, more) = rest.split_at(rest.len().min(PAGE - at % PAGE));
            page[at % PAGE..][..here.len()].copy_from_slice(here);
            protect(page);
            rest = more;
            // the next page, behind what stands at its beginning
            at = if at / PAGE * PAGE + PAGE == size { 4 * PAGE } else { at / PAGE * PAGE + PAGE } + 64;
        }
        log
    }
    /// The last two bytes of every sector go to the list at the front of the page.
    fn protect(page: &mut [u8]) {
        let at = usize::from(page[4]);
        page[at..at + 2].copy_from_slice(&[7, 0]);
        for i in 1..=PAGE / 512 {
            let end = i * 512 - 2;
            page.copy_within(end..end + 2, at + 2 * i);
            page[end..end + 2].copy_from_slice(&[7, 0]);
        }
    }
    fn last_of(log: &[u8]) -> Option<u64> {
        let read = |at: u64, to: &mut [u8]| {
            to.copy_from_slice(&log[at as usize..][..to.len()]);
            Ok(())
        };
        last_of_finished(log.len() as u64, &read).ok().unwrap()
    }
    fn looks_done(log: &[u8]) -> bool {
        last_of(log).is_some()
    }

    const SIZE: usize = 2 << 20;
    /// In the middle of page 100, the log having begun anew three times.
    const LAST: u64 = 3 << 18 | (100 * 4096 + 0x100) >> 3;

    #[test]
    fn nothing_left_to_do() {
        assert_eq!(last_of(&vec![0xFF; SIZE]), Some(0), "a volume that nobody has opened yet");
        assert!(!looks_done(&vec![0; SIZE]) && !looks_done(&vec![0xFF; 4096]) && !looks_done(&vec![0xFF; SIZE + 512]));
        assert_eq!(last_of(&done(SIZE, LAST)), Some(LAST));
        // the last page: behind it comes the first one again
        assert!(looks_done(&done(SIZE, 3 << 18 | (511 * 4096 + 0x100) >> 3)));
        // it begins in one page and ends in the next, which can be the first one again
        for page in [100, 511] {
            for inside in [0x1000 - 48, 0x1000 - 56, 0x1000 - 100, 0x1000 - 152] {
                assert!(looks_done(&done(SIZE, 3 << 18 | (page * 4096 + inside) >> 3)), "{inside:#x} in page {page}");
            }
        }
        // of any size, not only powers of two
        assert!(looks_done(&done(11_714_560, 5 << 21 | (2000 * 4096 + 0x40) >> 3)));
    }

    /// Whatever says that there could be something left is believed.
    #[test]
    fn something_left_to_do() {
        let spoiled = |what: &str, change: &dyn Fn(&mut [u8])| {
            let mut log = done(SIZE, LAST);
            for page in log.chunks_exact_mut(PAGE).filter(|p| p[0] != 0xFF) {
                mend(page).ok().unwrap();
            }
            change(&mut log);
            log.chunks_exact_mut(PAGE).filter(|p| p[0] != 0xFF).for_each(protect);
            assert!(!looks_done(&log), "{what}");
        };
        let both = |log: &mut [u8], at: usize, with: &[u8]| {
            for page in [0, PAGE] {
                log[page + at..][..with.len()].copy_from_slice(with);
            }
        };
        const ENTRY: usize = 100 * PAGE + 0x100;
        spoiled("in use", &|log| both(log, 48 + 14, &[0]));
        spoiled("a newer version, as open volumes have it", &|log| both(log, 28, &[2]));
        spoiled("another entry came last", &|log| both(log, 48, &(LAST + 20).to_le_bytes()));
        spoiled("Windows would begin with an earlier one", &|log| both(log, 48 + 64 + 8, &(LAST - 20).to_le_bytes()));
        spoiled("the second page is an older one", &|log| {
            log[PAGE + 48..][..8].copy_from_slice(&(LAST - 9).to_le_bytes())
        });
        spoiled("one of them was never written to its end", &|log| log[PAGE] = b'X');
        spoiled("two programs have written into it", &|log| both(log, 48 + 8, &[2]));
        spoiled("it is for a log of another size", &|log| both(log, 48 + 24, &[1]));
        spoiled("the entry is not there", &|log| log[ENTRY] ^= 1);
        spoiled("the entry is a change", &|log| log[ENTRY + 32] = 1);
        spoiled("the entry is cut off", &|log| log[ENTRY + 24] = 40);
        spoiled("the page has another one behind it", &|log| log[100 * PAGE + 8] += 1);
        spoiled("another one ends in it", &|log| log[100 * PAGE + 32] += 1);
        // the lists of what is open, of names, of pages that are still to be written, and of changes: their places and sizes
        for at in (16..64).step_by(8) {
            spoiled(&format!("a list at {at}"), &|log| log[ENTRY + 48 + at] = 1);
        }
        // wherever it stands: right behind it, somewhere else, or in one of the copies at the front
        for page in [101, 99, 511, 2, 3, 4] {
            let newer = |log: &mut [u8], at: usize, by: u64| {
                log.copy_within(100 * PAGE..101 * PAGE, page * PAGE);
                log[page * PAGE + at..][..8].copy_from_slice(&(LAST + by).to_le_bytes());
            };
            spoiled(&format!("page {page} has newer ones"), &|log| newer(log, 32, 9));
            let mut log = done(SIZE, LAST);
            newer(&mut log, 32, 0);
            assert!(looks_done(&log), "page {page} has older ones");
        }
        // torn while it was written
        let mut log = done(SIZE, LAST);
        log[100 * PAGE + 1022] ^= 1;
        assert!(!looks_done(&log));
    }
}
