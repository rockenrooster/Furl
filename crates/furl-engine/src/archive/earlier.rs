//! Finds what a group repeats of the groups before it. Those are not in memory any more, only fingerprints of what was in
//! them: of pieces of about a kilobyte, cut at places that the content itself determines. So the same content is cut in the
//! same way wherever it lies, but for the pieces at both ends of it.
//!
//! A copy always comes from the first place that has the content. Nothing there is a copy from yet another group then,
//! and whoever wants a single file does not have to follow chains.
use core::arch::x86_64::*;
use core::sync::atomic::{AtomicU64, Ordering};
use std::collections::HashSet;

use super::crypto::random;
use super::group::FilePart;
use super::index::Repeat;
use super::repeats::{Pair, WINDOW, chosen, hash_window, keep_in_step};
use crate::base::hash::fold_multiply;
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::per_thread::PerThread;
use crate::base::pool::{Pool, Priority};
use crate::base::{Apart, Buffer, Res, load, trace};

/// What is shorter is not worth the entry in the list of copies.
const SHORTEST: u64 = 256;
/// Bytes to a piece on average, as long as there are no more than so many pieces of that size. If there are, the pieces get
/// larger: the memory for their fingerprints stays the same.
const AVERAGE: u64 = 1024;
const MOST_PIECES: u64 = 8 << 20;

/// Fingerprints of 128 bits. Whoever does not know the key, which is a new one for every archive, cannot make two
/// contents that have the same: the sums of products of NH (from UMAC and VMAC) meet with a probability of 2^-64 for every
/// pair, and there are two of them with different keys.
struct Fingerprints {
    /// Two words for every 16 bytes of a block, and two more, because the second sum begins two words later.
    key: [u64; BLOCK / 8 + 2],
    mix: [u64; 8],
}
const BLOCK: usize = 1024;
type Print = [u64; 2];
impl Fingerprints {
    fn new() -> Res<Self> {
        let mut bytes = [0u8; (BLOCK / 8 + 10) * 8];
        random(&mut bytes)?;
        let mut words = bytes.as_chunks().0.iter().map(|x| u64::from_le_bytes(*x));
        let mut next = || words.next().unwrap();
        Ok(Self { key: core::array::from_fn(|_| next()), mix: core::array::from_fn(|_| next()) })
    }
    /// Of n bytes, a multiple of 16 and at most `BLOCK`.
    #[inline(always)]
    unsafe fn add(&self, h: Print, p: *const u8, n: usize) -> Print {
        let (mut a, mut b) = (0u128, 0u128);
        for i in (0..n / 8).step_by(2) {
            let (x, y): (u64, u64) = (load(p.add(8 * i)), load(p.add(8 * i + 8)));
            let k = self.key.as_ptr().add(i);
            let product = |k0: u64, k1: u64| u128::from(x.wrapping_add(k0)) * u128::from(y.wrapping_add(k1));
            a = a.wrapping_add(product(*k, *k.add(1)));
            b = b.wrapping_add(product(*k.add(2), *k.add(3)));
        }
        let m = &self.mix;
        let join = |h: u64, sum: u128, k: &[u64]| fold_multiply(h ^ sum as u64 ^ k[0], (sum >> 64) as u64 ^ k[1]) ^ h;
        [join(h[0], a, &m[..2]), join(h[1], b, &m[2..4])]
    }
    fn of(&self, data: &[u8]) -> Print {
        let mut h = [data.len() as u64; 2];
        let blocks = data.chunks_exact(BLOCK);
        let rest = blocks.remainder();
        unsafe {
            for block in blocks {
                h = self.add(h, block.as_ptr(), BLOCK);
            }
            let (rest, end) = rest.split_at(rest.len() & !15);
            h = self.add(h, rest.as_ptr(), rest.len());
            let mut last = [0u8; 16];
            last[..end.len()].copy_from_slice(end);
            h = self.add(h, last.as_ptr(), 16);
        }
        let m = &self.mix;
        [fold_multiply(h[0] ^ m[4], m[5]) ^ h[0], fold_multiply(h[1] ^ m[6], m[7]) ^ h[1]]
    }
}

/// A piece of the group that is being looked at.
pub struct Piece {
    print: Print,
    /// In the group.
    at: u32,
    size: u32,
}
impl Piece {
    pub fn print(&self) -> [u64; 2] {
        self.print
    }
    pub fn at(&self) -> u64 {
        self.at.into()
    }
    pub fn end(&self) -> u64 {
        u64::from(self.at) + u64::from(self.size)
    }
}
/// A piece of an earlier one.
#[derive(Clone, Copy)]
pub struct Known {
    print: Print,
    /// Among all that groups have.
    at: u64,
}
impl Known {
    /// The same content lies there as in this piece.
    pub fn as_in(p: &Piece, at: u64) -> Self {
        Self { print: p.print, at }
    }
}

/// Cuts contents into pieces. Any number of threads can do that at the same time.
pub struct Knife {
    prints: Fingerprints,
    average: usize,
}
impl Knife {
    /// Files are cut on their own, and here in any case: whole files that come again have the same pieces.
    pub const STEP: usize = 4 << 20;

    /// `bytes`: a file, or what lies between two multiples of `STEP` in one. `at`: where they are in the group.
    pub fn cut(&self, bytes: &[u8], at: u64, out: &mut Vec<Piece>) {
        Cutting::by(self.average).go_on(bytes, true, |from, to| out.add(self.piece(bytes, from, to, at)));
    }
    fn piece(&self, bytes: &[u8], from: usize, to: usize, at: u64) -> Piece {
        Piece { print: self.prints.of(&bytes[from..to]), at: at as u32 + from as u32, size: (to - from) as u32 }
    }
    /// The same for a stretch that comes in small steps, so that they stay in the cache. `read` fills a buffer with what
    /// follows. False if it cannot do that.
    pub fn cut_in_steps(
        &self, at: u64, size: usize, room: &mut Buffer<u8>, out: &mut Vec<Piece>,
        mut read: impl FnMut(&mut [u8]) -> bool,
    ) -> bool {
        const READ: usize = 256 << 10;
        let mut cutting = Cutting::by(self.average);
        room.resize(READ + self.average * 17); // with the longest piece that has not come to an end
        let (mut have, mut done) = (0, 0);
        while done + have < size {
            let n = READ.min(size - done - have);
            if !read(&mut room[have..have + n]) {
                return false;
            }
            have += n;
            let bytes = &room[..have];
            let add = |from, to| out.add(self.piece(bytes, from, to, at + done as u64));
            let used = cutting.go_on(bytes, done + have == size, add);
            room.copy_within(used..have, 0);
            (done, have) = (done + used, have - used);
        }
        true
    }
}
/// Cuts a stretch like a file, into pieces of `average` bytes, a power of two times `AVERAGE`. The same content is cut at the same places
/// whoever does it, today or in ten years: archives that keep versions rely on it, or they would store everything once more.
pub fn cut_by(average: usize, bytes: &[u8], add: impl FnMut(usize, usize)) {
    Cutting::by(average).go_on(bytes, true, add);
}
/// A stretch on its way under the knife.
struct Cutting {
    average: usize,
    /// There was no place to cut for so long that this piece is not one.
    endless: bool,
}
impl Cutting {
    fn by(average: usize) -> Self {
        Self { average, endless: false }
    }
    /// Cuts as much as can be told without knowing what follows, and returns how much that is. What is left has to come once
    /// more, with something behind it. `last`: nothing follows.
    fn go_on(&mut self, bytes: &[u8], last: bool, mut found: impl FnMut(usize, usize)) -> usize {
        let average = self.average;
        let (least, most) = (average / 4, average * 16);
        const { assert!(AVERAGE as usize / 4 > WINDOW + 32) }; // so nobody looks beyond the end
        let mut add = |from: usize, to: usize, endless: bool| {
            // What goes on for so long without a place to cut repeats itself all the time, like zeros do. That takes next to no
            // space as it is. Neither do very small files.
            let size = to - from;
            if !endless && size <= most && size >= SHORTEST as usize / 2 {
                found(from, to);
            }
        };
        // one in 64 positions is chosen, and of these one in so many
        let one_in = average as u64 / 64 - 1;
        // the last piece is not to be a tiny one
        let end = bytes.len().saturating_sub(least);
        let (mut from, mut i) = (0, least);
        'next: while i < end {
            unsafe {
                let mut m = chosen(bytes.as_ptr().add(i));
                while m != 0 {
                    let x = i + m.trailing_zeros() as usize;
                    m &= m - 1;
                    let p = bytes.as_ptr().add(x);
                    // inside a run of one byte all places look alike
                    if load::<u64>(p) != load::<u64>(p.add(1)) && hash_window(p) >> 32 & one_in == 0 && x < end {
                        add(from, x, core::mem::take(&mut self.endless));
                        (from, i) = (x, x + least);
                        continue 'next;
                    }
                }
            }
            i += 32;
        }
        if last {
            add(from, bytes.len(), self.endless);
            return bytes.len();
        }
        if end.saturating_sub(from) > most {
            // nobody needs to see that again
            self.endless = true;
            return end - least;
        }
        from
    }
}

/// The known pieces are divided among so many lists by their fingerprints, and every list is up to one thread.
const LISTS: usize = 32;
#[derive(Default)]
struct List {
    /// In the order of the stream.
    known: Vec<Known>,
    /// Where those are: the number of one plus 1, and above it 32 bits of its fingerprint. 0 is free.
    table: Vec<u64>,
}
impl List {
    /// Never gets fuller than three quarters.
    fn with_room_for(pieces: usize) -> Self {
        // Lists that grow would stop all threads for a moment, again and again. What is not used is not even there.
        Self { known: heap::list(pieces), table: heap::zeros((pieces + pieces / 2).next_power_of_two()) }
    }
    fn of(print: &Print) -> usize {
        print[1] as usize % LISTS
    }
    /// Where a piece came first, if it is known. If not, it is from now on.
    fn look_up(&mut self, print: &Print, at: u64) -> Option<u64> {
        let mask = self.table.len() - 1;
        let mut slot = print[0] as usize & mask;
        loop {
            let x = self.table[slot];
            if x == 0 {
                self.known.add(Known { print: *print, at });
                self.table[slot] = print[1] >> 32 << 32 | self.known.len() as u64;
                return None;
            }
            let known = &self.known[x as u32 as usize - 1];
            if (x ^ print[1]) >> 32 == 0 && known.print == *print {
                return Some(known.at);
            }
            slot = (slot + 1) & mask;
        }
    }
    fn knows(&self, print: &Print) -> bool {
        let mask = self.table.len() - 1;
        let mut slot = print[0] as usize & mask;
        loop {
            let x = self.table[slot];
            if x == 0 {
                return false;
            }
            if (x ^ print[1]) >> 32 == 0 && self.known[x as u32 as usize - 1].print == *print {
                return true;
            }
            slot = (slot + 1) & mask;
        }
    }
    /// Has the memory brought in that later look-ups take: of a piece that is some way off, and of one that comes soon.
    #[inline(always)]
    fn fetch(&self, later: Option<&Print>, soon: Option<&Print>) {
        let mask = self.table.len() - 1;
        unsafe {
            if let Some(p) = later {
                _mm_prefetch::<_MM_HINT_T0>(self.table.as_ptr().add(p[0] as usize & mask).cast());
            }
            if let Some(p) = soon
                && let i @ 1.. = self.table[p[0] as usize & mask] as u32
            {
                _mm_prefetch::<_MM_HINT_T0>(self.known.as_ptr().add(i as usize - 1).cast());
            }
        }
    }
    fn make_room(&mut self, more: usize) {
        self.known.make_room(more);
        let most = self.known.len() + more;
        if most <= self.table.len() / 4 * 3 {
            return;
        }
        let needed = (most + most / 2).next_power_of_two();
        self.table = Vec::new();
        self.table = heap::zeros(needed);
        for (i, k) in self.known.iter().enumerate() {
            let mut slot = k.print[0] as usize & (needed - 1);
            while self.table[slot] != 0 {
                slot = (slot + 1) & (needed - 1);
            }
            self.table[slot] = k.print[1] >> 32 << 32 | (i as u64 + 1);
        }
    }
}

/// What has been in the groups so far.
pub struct Earlier {
    pub knife: Knife,
    lists: Vec<List>,
    /// Beginnings of the groups.
    starts: Vec<u64>,
}
/// What is in a group and has been there before.
#[derive(Default)]
pub struct Again {
    /// Copies from earlier groups, sorted by target.
    pub far: Vec<Repeat>,
    /// Stretches whose content has been in the group itself before.
    pub near: Vec<Pair>,
}
impl Earlier {
    /// `total`: how much is going to come.
    pub fn new(total: u64) -> Res<Self> {
        let larger = total.div_ceil(AVERAGE * MOST_PIECES).max(1).next_power_of_two();
        let average = AVERAGE * larger;
        let knife = Knife { prints: Fingerprints::new()?, average: average as usize };
        let of_each = total / average / LISTS as u64;
        let lists = heap::gather((0..LISTS).map(|_| List::with_room_for((of_each + of_each / 8 + 64) as usize)));
        Ok(Self { knife, lists, starts: Vec::new() })
    }
    /// Tells what lies in groups that nobody has seen go by, because they come from an older version of the archive. Every one of these
    /// places has to be its group's own, and `starts` are the beginnings of all these groups.
    pub fn learn(&mut self, known: &[Known], pool: &Pool, priority: Priority) -> Res {
        pool.each_of(&mut self.lists, priority, |k, list| {
            let mine = || known.iter().filter(|x| List::of(&x.print) == k);
            list.make_room(mine().count());
            mine().for_each(|x| {
                list.look_up(&x.print, x.at);
            });
            Ok(())
        })
    }
    pub fn has_begun(&mut self, starts: impl Iterator<Item = u64>) {
        self.starts.add_each(starts);
    }
    /// How many bytes of these pieces are known, or come more than once among them.
    pub fn count_known(&self, pieces: &[Vec<Piece>], pool: &Pool, priority: Priority) -> Res<u64> {
        let known = AtomicU64::new(0);
        pool.each(LISTS, priority, |k| {
            let list = &self.lists[k];
            let mut seen: HashSet<Print> = HashSet::new();
            let mut bytes = 0;
            for p in pieces.iter().flatten().filter(|p| List::of(&p.print) == k) {
                seen.make_room();
                if list.knows(&p.print) || !seen.insert(p.print) {
                    bytes += u64::from(p.size);
                }
            }
            known.fetch_add(bytes, Ordering::Relaxed);
            Ok(())
        })?;
        Ok(known.into_inner())
    }
    /// The next group. `start`: where it lies among all that groups have.
    pub fn begin(&mut self, start: u64) {
        self.starts.add(start);
    }
    /// Looks for the pieces of some files in all that has been there before, in this group and in others, and remembers what
    /// is new. `pieces` come in order, in as many lists as they like.
    pub fn find(&mut self, pieces: &[Vec<Piece>], files: &[FilePart], pool: &Pool, priority: Priority) -> Res<Again> {
        let _span = trace::span("(earlier groups)");
        const NOWHERE: u64 = u64::MAX;
        let start = *self.starts.last().unwrap();
        let mut first = heap::filled(NOWHERE, pieces.iter().map(Vec::len).sum());
        let places = Apart::new(&mut first);
        pool.each_of(&mut self.lists, priority, |k, list| {
            let _span = trace::span("look up");
            thread_local!(static MINE: PerThread<Vec<(u32, u32, Print)>> = const { PerThread::new() });
            PerThread::with(&MINE, |mine| {
                mine.clear();
                let all = pieces.iter().flatten().enumerate();
                mine.add_each(all.filter(|(_, p)| List::of(&p.print) == k).map(|(i, p)| (i as u32, p.at, p.print)));
                list.make_room(mine.len());
                for (i, (number, at, print)) in mine.iter().enumerate() {
                    list.fetch(mine.get(i + 16).map(|x| &x.2), mine.get(i + 8).map(|x| &x.2));
                    if let Some(place) = list.look_up(print, start + u64::from(*at)) {
                        // every piece is in one list
                        *unsafe { places.at(*number as usize) } = place;
                    }
                }
            });
            Ok(())
        })?;
        let mut again = Again::default();
        for (p, first) in pieces.iter().flatten().zip(first).filter(|x| x.1 != NOWHERE) {
            let (at, size) = (u64::from(p.at), u64::from(p.size));
            if first >= start {
                let pair = Pair { at: p.at, first: (first - start) as u32, size: p.size };
                match again.near.last_mut() {
                    Some(x) if x.at + x.size == pair.at && x.first + x.size == pair.first => x.size += pair.size,
                    _ => again.near.add(pair),
                }
                continue;
            }
            let from = first as i64 - start as i64;
            match again.far.last_mut() {
                // a source lies in one group
                Some(last)
                    if last.end() == at
                        && last.from + last.size as i64 == from
                        && self.starts.binary_search(&first).is_err() =>
                {
                    last.size += size;
                }
                _ => again.far.add(Repeat { to: at, from, size }),
            }
        }
        keep_in_step(&mut again.far, files);
        again.far.retain(|c| c.size >= SHORTEST);
        Ok(again)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bytes that do not repeat.
    fn noise(n: usize, mut seed: u64) -> Vec<u8> {
        let mut next = || {
            seed = seed.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
            (seed >> 56) as u8
        };
        (0..n).map(|_| next()).collect()
    }
    fn pieces_of(e: &Earlier, b: &[u8]) -> Vec<Piece> {
        let mut out = Vec::new();
        for (i, part) in b.chunks(Knife::STEP).enumerate() {
            e.knife.cut(part, (i * Knife::STEP) as u64, &mut out);
        }
        out
    }

    #[test]
    fn fingerprints() {
        let (f, other) = (Fingerprints::new().unwrap(), Fingerprints::new().unwrap());
        let data = noise(5000, 1);
        assert_ne!(f.of(&data), other.of(&data), "the key is always the same");
        let mut all = std::collections::HashSet::new();
        for n in [0, 1, 7, 15, 16, 17, 1023, 1024, 1025, 2048, 5000] {
            assert_eq!(f.of(&data[..n]), f.of(data.clone().split_at(n).0));
            assert!(all.insert(f.of(&data[..n])), "{n} bytes");
            assert!(all.insert(f.of(&vec![0; n])) || n == 0, "{n} zeros");
            for at in 0..n.min(1100) {
                let mut changed = data[..n].to_vec();
                changed[at] ^= 1 << (at % 8);
                assert!(all.insert(f.of(&changed)), "{n} bytes, another one at {at}");
            }
        }
    }

    #[test]
    fn pieces() {
        // archives of more than 8 GB get larger ones
        for average in [1024, 4096, 128 << 10] {
            let knife = Knife { prints: Fingerprints::new().unwrap(), average };
            let cut = |data: &[u8]| {
                let mut out = Vec::new();
                for (i, part) in data.chunks(Knife::STEP).enumerate() {
                    knife.cut(part, (i * Knife::STEP) as u64, &mut out);
                }
                out
            };
            let (least, most) = (average as u32 / 4, average * 16);
            for data in [
                noise(9_000_000, 2),
                b"a line of text\r\n".repeat(5000),
                [noise(300_000, 12), vec![7; 3_900_000], noise(200, 13)].concat(),
                noise(130, 4),
                noise(9, 14),
            ] {
                let (all, mut at) = (cut(&data), 0);
                for p in &all {
                    let begin = p.at as usize;
                    assert!(at <= begin && (begin == at || begin - at > most), "a gap of {} bytes", begin - at);
                    assert!(p.size as usize <= most && (p.size >= least || p.end() as usize == data.len()));
                    assert_eq!(p.print, knife.prints.of(&data[begin..p.end() as usize]));
                    at = p.end() as usize;
                }
                // in small steps it is the same
                let (mut steps, mut room) = (Vec::new(), Buffer::new());
                for (i, part) in data.chunks(Knife::STEP).enumerate() {
                    let mut rest = part;
                    let read = |to: &mut [u8]| {
                        to.copy_from_slice(rest.split_off(..to.len()).unwrap());
                        true
                    };
                    let at = (i * Knife::STEP) as u64;
                    assert!(knife.cut_in_steps(at, part.len(), &mut room, &mut steps, read) && rest.is_empty());
                }
                let same = |(a, b): (&Piece, &Piece)| (a.at, a.size, a.print) == (b.at, b.size, b.print);
                assert!(
                    steps.len() == all.len() && steps.iter().zip(&all).all(same),
                    "{average}, {} bytes",
                    data.len()
                );
            }
            // zeros are not worth it, and very small files neither
            assert!(cut(&vec![0; 3_000_000]).is_empty() && cut(&[1; 100]).is_empty());
            // the same content is cut in the same way elsewhere
            let data = noise(200 * average.min(20_000), 5);
            let prints = |b: &[u8]| cut(b).iter().map(|p| p.print).collect::<std::collections::HashSet<_>>();
            let (here, there) = (prints(&data), prints(&[&noise(12_345, 6)[..], &data].concat()));
            assert!(
                here.intersection(&there).count() + 3 > here.len(),
                "{} of {}",
                here.intersection(&there).count(),
                here.len()
            );
        }
        let knife = Knife { prints: Fingerprints::new().unwrap(), average: 1024 };
        assert!(
            !knife.cut_in_steps(0, 1000, &mut Buffer::new(), &mut Vec::new(), |_| false),
            "a file that cannot be read"
        );
    }

    /// Groups one after the other: every copy has to be one, from inside an earlier group, and all that is long enough must
    /// be found.
    #[test]
    fn copies() {
        let (a, b, c) = (noise(700_000, 7), noise(400_001, 8), noise(300_000, 9));
        let groups = [
            [&a[..], &b].concat(),
            c.clone(),
            [&b[1000..], &c, &a[..200_000]].concat(), // runs on from one group into the next there
            [&noise(100, 10)[..], &a, &a].concat(),
            [&b[..], &[0; 100_000], &b].concat(),
        ];
        let mut e = Earlier::new(1).unwrap();
        let (mut stream, mut starts): (Vec<u8>, Vec<usize>) = (Vec::new(), vec![0]);
        for (i, g) in groups.iter().enumerate() {
            let start = stream.len();
            stream.extend_from_slice(g);
            let whole = [FilePart { offset: 0, size: g.len() as u64, file_offset: 0 }];
            e.begin(start as u64);
            // whatever the pieces come in
            let mut pieces = pieces_of(&e, g);
            let rest = pieces.split_off(pieces.len() / 3);
            let pool = Pool::new(3).unwrap();
            let Again { far: found, near } =
                e.find(&[pieces, Vec::new(), rest], &whole, &pool, Priority::Normal).unwrap();
            for p in &near {
                let [at, first, size] = [p.at, p.first, p.size].map(|x| x as usize);
                assert!(first + size <= at && g[at..at + size] == g[first..first + size]);
            }
            assert!(near.is_empty(), "group {i}: {} pieces come twice", near.len());
            let (mut at, mut sum) = (0, 0);
            for c in &found {
                assert!(c.is_far() && c.to >= at && c.size >= SHORTEST);
                let from = (start as i64 + c.from) as usize;
                let (n, to) = (c.size as usize, start + c.to as usize);
                assert!(stream[from..from + n] == stream[to..to + n], "group {i}: that is no copy");
                let of = starts.partition_point(|s| *s <= from) - 1;
                assert!(starts.get(of + 1).is_none_or(|next| from + n <= *next), "group {i}: a source in two groups");
                (at, sum) = (c.end(), sum + n);
            }
            starts.push(stream.len());
            // a second time in the same group counts there as well
            let expected = [0, 0, b.len() + c.len() + 200_000, 2 * a.len(), 2 * b.len()][i];
            assert!(sum + 20_000 >= expected && sum <= expected, "group {i}: {sum} of {expected} bytes");
            assert!(found.len() <= 12, "group {i}: {} copies", found.len());
        }
    }

    /// More than was expected.
    #[test]
    fn the_table_grows() {
        let mut e = Earlier::new(1).unwrap();
        let pool = Pool::new(2).unwrap();
        for i in 0..6 {
            let g = noise(4 << 20, 20 + i % 3);
            e.begin(i << 22);
            let pieces = [pieces_of(&e, &g)];
            let whole = [FilePart { offset: 0, size: g.len() as u64, file_offset: 0 }];
            let again = e.find(&pieces, &whole, &pool, Priority::Normal).unwrap();
            let found: u64 = again.far.iter().map(|c| c.size).sum();
            assert_eq!(found, if i < 3 { 0 } else { 4 << 20 }, "group {i}");
            assert!(e.lists.iter().all(|x| x.known.len() * 4 <= x.table.len() * 3));
        }
    }
}
