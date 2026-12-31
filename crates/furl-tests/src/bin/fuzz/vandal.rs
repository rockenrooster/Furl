//! Random damage to whole archives.
use furl_engine::archive::container::Header;
use furl_engine::archive::group::pack_small;
use furl_engine::archive::index::{
    Block, CODE, Codec, Group, Index, Item, LATEST_VERSION, Lane, NARROW, Picture, Piece, REPEATS, REVERSED, Repeat,
    SAME_SIZE, TARGETS, Vintage, WORDS,
};
use furl_engine::base::Buffer;
use furl_engine::codec::lines::{Lines, MOST_STEP};
use furl_engine::codec::quick::odd::odd_block;
use furl_engine::codec::{bwt, foretell, lz, mix, quick};
use furl_tests::Rng;

use crate::damage::{odd_number, spoil_bytes};
use crate::model::{
    Base, Bytes, Matched, Model, Part, as_numbers, odd_sequences, sort_block, with_slack, write, write_sequences,
};
use crate::watch::note;

/// Numbers to try for codecs and lanes: some do not exist.
const STRANGE: usize = 8;
const TRANSFORMS: [u8; 6] = [REVERSED, WORDS, REPEATS, CODE, NARROW, TARGETS];

pub struct Vandal<'a> {
    base: &'a Base,
    pub model: Model,
    pub rng: &'a mut Rng,
}
fn place(g: usize, b: usize) -> String {
    format!("block {g}.{b}")
}
fn odd_u64(what: &str, v: &mut u64, rng: &mut Rng) {
    let old = std::mem::replace(v, odd_number(*v, rng));
    note(format!("{what} {old} -> {v}"));
}
fn odd_u32(what: &str, v: &mut u32, rng: &mut Rng) {
    let old = std::mem::replace(v, odd_number((*v).into(), rng) as u32);
    note(format!("{what} {old} -> {v}"));
}

impl<'a> Vandal<'a> {
    pub fn new(base: &'a Base, rng: &'a mut Rng) -> Self {
        Self { base, model: base.model.clone(), rng }
    }
    pub fn work(&mut self) -> Bytes {
        // layout, content, index, index as bytes, packed index, header, file
        const UNTIL: [usize; 7] = [22, 58, 80, 92, 96, 98, 100];
        // an archive of an older version of Furl, or one that has a group from there
        let groups = &mut self.model.index.groups;
        match self.rng.below(12) {
            0..3 => {
                groups.iter_mut().for_each(|g| g.vintage = Vintage::First);
                note("an old archive");
            }
            3 if !groups.is_empty() => {
                let gi = self.rng.below(groups.len());
                groups[gi].vintage = Vintage::First;
                note(format!("group {gi} is old"));
            }
            _ => {}
        }
        let mut times = [0; 7];
        for _ in 0..1 + self.rng.below(5).min(self.rng.below(5)) {
            let x = self.rng.below(100);
            times[UNTIL.iter().position(|u| x < *u).unwrap()] += 1;
        }
        (0..times[0]).for_each(|_| self.rearrange());
        (0..times[1]).for_each(|_| self.spoil_content());
        let mut model = std::mem::take(&mut self.model);
        let mut rng = self.rng.clone();
        let file = write(&mut model, &mut |part| match part {
            Part::Index(x) => (0..times[2]).for_each(|_| spoil_index(x, &mut rng)),
            Part::Plain(groups, items) => {
                for _ in 0..times[3] {
                    let first = rng.one_in(2);
                    note(if first { "index of groups" } else { "index of files" });
                    spoil_bytes(if first { groups } else { items }, &mut rng);
                }
            }
            Part::Packed(b) => {
                for _ in 0..times[4] {
                    note("packed index");
                    spoil_bytes(b, &mut rng);
                }
            }
            Part::Header(h) => (0..times[5]).for_each(|_| spoil_header(h, &mut rng)),
            Part::File(b) => {
                for _ in 0..times[6] {
                    let n = if rng.one_in(2) { rng.below(b.len()) } else { b.len() + rng.below(1000) };
                    note(format!("file of {n} bytes instead of {}", b.len()));
                    b.resize(n, 0);
                }
            }
        });
        *self.rng = rng;
        self.model = model;
        file
    }

    // ---- changes that keep the archive in order, so that it gets further than the first look

    fn rearrange(&mut self) {
        let end = self.model.stream_end();
        let Self { model: m, rng, .. } = self;
        let (x, rng) = (&mut m.index, &mut **rng);
        if x.groups.is_empty() {
            return;
        }
        let gi = rng.below(x.groups.len());
        let last = gi + 1 == x.groups.len();
        let g = &mut x.groups[gi];
        let (start, raw_size) = (g.start, g.raw_size);
        let inside = |f: &&Item| !f.folder && f.size != 0 && f.start >= start && f.start + f.size <= start + raw_size;
        let how = rng.below(14);
        // nothing can be put behind files if contents lie there, and places count in another way
        if matches!(how, 8 | 12 | 13) && g.held_end() != g.start + g.raw_size {
            return;
        }
        match how {
            // a stored piece in two
            0 => {
                for (bi, b) in g.blocks.iter_mut().enumerate() {
                    if b.codec != Codec::Stored || b.pieces.is_empty() {
                        continue;
                    }
                    let i = rng.below(b.pieces.len());
                    let mut rest = b.pieces[i];
                    let cut = rng.below(rest.size as usize + 1) as u32;
                    rest.offset += u64::from(cut);
                    rest.size -= cut;
                    (b.pieces[i].size, b.pieces[i].coded, rest.coded) = (cut, cut, rest.size);
                    b.pieces.insert(i + 1, rest);
                    return note(format!("{} piece {i} cut at {cut}", place(gi, bi)));
                }
            }
            // blocks in another order
            1 if g.blocks.len() > 1 => {
                let (a, b) = (rng.below(g.blocks.len()), rng.below(g.blocks.len()));
                g.blocks.swap(a, b);
                m.payloads[gi].swap(a, b);
                note(format!("{} swapped with {b}", place(gi, a)));
            }
            // pieces that restore nothing
            2 if !g.blocks.is_empty() => {
                let b = rng.below(g.blocks.len());
                let pieces = &mut g.blocks[b].pieces;
                for _ in 0..1 + rng.below(4) {
                    let mut p = if pieces.is_empty() { Piece::default() } else { *rng.pick(pieces) };
                    if rng.one_in(2) {
                        p.offset += u64::from(p.size);
                    }
                    p.size = 0;
                    if rng.one_in(2) {
                        p.transform = 0;
                    }
                    if rng.one_in(2) {
                        p.coded = 0;
                    }
                    pieces.insert(rng.below(pieces.len() + 1), p);
                }
                note(format!("{} has empty pieces", place(gi, b)));
            }
            // a file that is a copy of one in the same group
            3 if last => {
                let all: Vec<&Item> = x.items.iter().filter(inside).collect();
                if all.is_empty() {
                    return;
                }
                let mut f = (*rng.pick(&all)).clone();
                let c = Repeat { to: g.raw_size, from: (f.start - g.start) as i64, size: f.size };
                f.path = format!("copy of a file {}", rng.below(1000));
                f.start = g.start + g.raw_size;
                g.raw_size += f.size;
                g.repeats.push(c);
                x.items.push(f);
                note(format!("a copy of {} bytes from {} as a file of its own", c.size, c.from));
            }
            // a file where nothing is
            4 => {
                let size = 1 + rng.size(3_000_000) as u64;
                let path = format!("hole {}", rng.below(1000));
                let g = x.groups.last_mut().unwrap();
                g.repeats.push(Repeat { to: g.raw_size, from: g.raw_size as i64, size });
                g.raw_size += size;
                let checksum = rng.number();
                x.items.push(Item { path, size, checksum, start: end, ..Default::default() });
                note(format!("a file over a hole of {size} bytes"));
            }
            // room between the groups, or before the first
            5 => {
                let gap = 1 + rng.size(1 << 22) as u64;
                let held = g.held;
                for g in x.groups.iter_mut().filter(|g| g.start >= start) {
                    // what comes from before the gap is farther away now
                    let from = g.held as i64;
                    let mut far = g.repeats.iter_mut().filter(|c| c.is_far() && from + c.from < held as i64);
                    far.by_ref().for_each(|c| c.from -= gap as i64);
                    (g.start, g.held) = (g.start + gap, g.held + gap);
                }
                x.items.iter_mut().filter(|f| f.start >= start && f.size != 0).for_each(|f| f.start += gap);
                note(format!("a gap of {gap} before group {gi}"));
            }
            // the same group once more, with its files
            6 => {
                let old = g.clone();
                let held = x.groups.last().map_or(0, Group::held_end);
                let mut twin = Group { start: end, held, ..old.clone() };
                let far = twin.repeats.iter_mut().filter(|c| c.is_far());
                far.for_each(|c| c.from = c.from.wrapping_sub(held.wrapping_sub(old.held) as i64));
                let mut more: Vec<Item> = x.items.iter().filter(inside).cloned().collect();
                for f in &mut more {
                    f.path = format!("twins/{gi}/{}", f.path);
                    f.start = f.start - start + end;
                }
                x.groups.push(twin);
                x.items.append(&mut more);
                m.payloads.push(m.payloads[gi].clone());
                note(format!("group {gi} again"));
            }
            // pieces of one size change places
            7 => {
                let mut all: Vec<&mut Piece> = g.blocks.iter_mut().flat_map(|b| &mut b.pieces).collect();
                if all.len() < 2 {
                    return;
                }
                let (a, b) = (rng.below(all.len()), rng.below(all.len()));
                let (of_a, of_b) = (*all[a], *all[b]);
                note(format!("places {} and {} exchanged", of_a.offset, of_b.offset));
                if of_a.size == of_b.size {
                    (all[a].offset, all[b].offset) = (of_b.offset, of_a.offset);
                }
            }
            // copies of copies of copies
            8 if last && g.raw_size >= 16 => {
                let size = 1 + rng.size(g.raw_size.min(5000) as usize) as u64;
                let (n, chain) = (1 + rng.below(300), rng.one_in(2));
                for _ in 0..n {
                    let to = g.raw_size;
                    if size > to {
                        break;
                    }
                    let from = if chain { to - size } else { rng.below((to - size + 1) as usize) as u64 };
                    g.repeats.push(Repeat { to, from: from as i64, size });
                    g.raw_size += size;
                }
                let size_of_all = g.start + g.raw_size - end;
                if size_of_all != 0 {
                    let (path, checksum) = ("many copies".into(), rng.number());
                    x.items.push(Item { path, size: size_of_all, checksum, start: end, ..Default::default() });
                }
                note(format!("{n}{} copies of {size} bytes", if chain { " chained" } else { "" }));
            }
            // an empty group, or one without content
            9 => {
                let held = g.held_end();
                x.groups.push(Group { start: end + rng.below(3) as u64, held, ..Default::default() });
                m.payloads.push(Vec::new());
                note("an empty group");
            }
            // a block that has nothing to do
            10 => {
                let (codec, lane) = (*rng.pick(&Codec::ALL), *rng.pick(&Lane::ALL));
                let at = rng.below(g.blocks.len() + 1);
                g.blocks.insert(at, Block { codec, lane, ..Default::default() });
                let mut payload = Bytes::new();
                if rng.one_in(2) {
                    spoil_bytes(&mut payload, rng);
                }
                m.payloads[gi].insert(at, payload);
                note(format!("{} is new and useless", place(gi, at)));
            }
            // a block that claims to be of another kind
            11 if !g.blocks.is_empty() => {
                let bi = rng.below(g.blocks.len());
                let b = &mut g.blocks[bi];
                match rng.below(5) {
                    0 | 1 => b.lane = *rng.pick(&Lane::ALL),
                    2 | 3 => b.codec = *rng.pick(&Codec::ALL),
                    _ => {
                        let kind = (rng.below(STRANGE) | rng.below(STRANGE) << 4) as u8;
                        m.strange.push((gi, bi, kind));
                        return note(format!("{} is called {kind:#x}", place(gi, bi)));
                    }
                }
                note(format!("{} is called {:?}, {:?}", place(gi, bi), b.lane, b.codec));
            }
            // a file that is a copy of one in another group, or of some bytes from there, many times over
            12 if last && gi != 0 => {
                let all: Vec<&Item> =
                    x.items.iter().filter(|f| !f.folder && f.size != 0 && f.start + f.size <= start).collect();
                if all.is_empty() {
                    return;
                }
                let mut f = (*rng.pick(&all)).clone();
                let c = Repeat { to: g.raw_size, from: f.start as i64 - g.start as i64, size: f.size };
                f.path = format!("copy from another group {}", rng.below(1000));
                f.start = g.start + g.raw_size;
                g.raw_size += f.size;
                g.repeats.push(c);
                x.items.push(f);
                note(format!("a copy of {} bytes from {} as a file of its own", c.size, c.from));
            }
            13 if last && gi != 0 && start != 0 => {
                let n = 1 + rng.below(300);
                for _ in 0..n {
                    let size = 1 + rng.size(start.min(5000) as usize - 1) as u64;
                    let from = rng.number() % (start - size + 1);
                    g.repeats.push(Repeat { to: g.raw_size, from: from as i64 - start as i64, size });
                    g.raw_size += size;
                }
                let (path, checksum) = ("many far copies".into(), rng.number());
                x.items.push(Item { path, size: start + g.raw_size - end, checksum, start: end, ..Default::default() });
                note(format!("{n} copies from other groups"));
            }
            _ => {}
        }
    }

    // ---- content of blocks

    fn spoil_content(&mut self) {
        let Self { base, model: m, rng, .. } = self;
        let rng = &mut **rng;
        if m.payloads.is_empty() {
            return;
        }
        let g = rng.below(m.payloads.len());
        if m.payloads[g].is_empty() {
            return;
        }
        let b = rng.below(m.payloads[g].len());
        note(place(g, b));
        let blocks = &mut m.index.groups[g].blocks;
        let before: u64 = blocks[..b]
            .iter()
            .filter(|k| k.codec.is_in_stream() && k.lane == blocks[b].lane)
            .map(|k| k.content())
            .sum();
        let (k, p) = (&mut blocks[b], &mut m.payloads[g][b]);
        // Blocks that were moved or added have nothing prepared.
        let known = base
            .insides
            .get(g)
            .and_then(|g| g.get(b))
            .filter(|_| *p == base.model.payloads[g][b] && k.codec == base.model.index.groups[g].blocks[b].codec);
        let Some(inside) = known.filter(|_| !rng.one_in(4)) else {
            note("payload");
            return spoil_bytes(p, rng);
        };
        let mut inside = inside.clone();
        let spoil_inside = |inside: &mut Bytes, rng: &mut Rng| {
            for _ in 0..1 + rng.below(4) {
                spoil_bytes(inside, rng);
            }
        };
        match k.codec {
            Codec::Stored | Codec::Photos => spoil_bytes(p, rng),
            Codec::Samples | Codec::Columns => {
                if rng.one_in(3) {
                    note("coded numbers");
                    return spoil_bytes(p, rng);
                }
                if rng.one_in(2) {
                    note("other numbers");
                    for _ in 0..1 + rng.below(8) {
                        let at = rng.below(inside.len());
                        inside[at] = rng.number() as u8;
                    }
                }
                let Some(coded) = as_numbers(k.codec, &inside, rng) else { return };
                note("numbers, taken in another way");
                *p = coded;
                if rng.one_in(3) {
                    // what stands in front says what they are like
                    let at = rng.below(p.len().min(20));
                    note(format!("what they are like, at {at}"));
                    p[at] = rng.number() as u8;
                }
            }
            Codec::Mixed => {
                let mut z = Matched::parse(p, inside.len());
                if rng.one_in(3) {
                    note("mixed data");
                    spoil_bytes(&mut z.body, rng);
                    z.packed = z.body.len();
                } else {
                    note("mixed content");
                    spoil_inside(&mut inside, rng);
                    if inside.is_empty() || inside.len() > mix::MAX_BLOCK {
                        return;
                    }
                    let (from, mut out) = (with_slack(&inside), Buffer::<u8>::with_size(inside.len()));
                    let space = &mut mix::Workspace::default();
                    let size = unsafe { mix::encode(from.ptr(), inside.len(), out.mut_ptr(), space) };
                    refit(k, inside.len());
                    // what gets no smaller lies there as it is
                    (z.packed, z.body) = if size == 0 { (0, inside) } else { (size, out[..size].to_vec()) };
                }
                *p = z.join();
            }
            Codec::Dictionary => {
                note("words");
                spoil_inside(&mut inside, rng);
                *p = pack_small(&inside);
            }
            Codec::Sorted | Codec::Weighed => {
                note("text");
                if rng.one_in(3) && !k.pieces.is_empty() {
                    spoil_escapes(k, &mut inside, rng);
                } else {
                    spoil_inside(&mut inside, rng);
                }
                if inside.is_empty() || inside.len() > bwt::MAX_BLOCK {
                    return;
                }
                refit(k, inside.len());
                let most = if rng.one_in(2) { bwt::MAX_LANES } else { 4 };
                let lanes = 1 + rng.below(most);
                *p = sort_block(&inside, lanes, if rng.one_in(2) { k.codec } else { Codec::Stored });
                if rng.one_in(8) {
                    note("sorted text");
                    spoil_bytes(p, rng);
                }
            }
            Codec::Foretold => {
                let mut z = Matched::parse(p, inside.len());
                match rng.below(3) {
                    0 => {
                        note("foretold data");
                        spoil_bytes(&mut z.body, rng);
                        z.packed = z.body.len();
                    }
                    1 if !z.sides.is_empty() => {
                        let i = rng.below(z.sides.len());
                        note(format!("operands {i}"));
                        spoil_bytes(&mut z.sides[i], rng);
                    }
                    _ => {
                        note("foretold content");
                        spoil_inside(&mut inside, rng);
                        if inside.is_empty() || inside.len() > foretell::MAX_BLOCK {
                            return;
                        }
                        let (from, mut out) = (with_slack(&inside), Buffer::<u8>::with_size(inside.len()));
                        let space = &mut foretell::Workspace::default();
                        let size = unsafe {
                            foretell::encode(from.ptr(), inside.len(), rng.below(foretell::SIZES), out.mut_ptr(), space)
                        };
                        if size == 0 {
                            return;
                        }
                        refit(k, inside.len());
                        (z.packed, z.body) = (size, out[..size].to_vec());
                    }
                }
                *p = z.join();
            }
            Codec::Quick | Codec::Lz => {
                let mut z = Matched::parse(p, inside.len());
                let is_quick = k.codec == Codec::Quick;
                match rng.below(4) {
                    0 => {
                        note("LZ data");
                        spoil_bytes(&mut z.body, rng);
                        if z.packed != 0 {
                            z.packed = z.body.len();
                        }
                    }
                    1 if !z.sides.is_empty() => {
                        let i = rng.below(z.sides.len());
                        note(format!("operands {i}"));
                        for _ in 0..1 + rng.below(3) {
                            spoil_bytes(&mut z.sides[i], rng);
                        }
                    }
                    2 if is_quick => {
                        note("other content, for the quick codec");
                        z.body = odd_block(inside.len(), &mut || rng.number()).coded;
                        if !rng.one_in(4) {
                            spoil_bytes(&mut z.body, rng);
                        }
                        z.packed = z.body.len();
                    }
                    2 => {
                        note("LZ sequences");
                        let list = odd_sequences(inside.len(), before as usize, rng, false);
                        z.body = write_sequences(&inside, &list);
                        z.packed = z.body.len();
                    }
                    _ => {
                        note("LZ content");
                        spoil_inside(&mut inside, rng);
                        let most = if is_quick { quick::MAX_BLOCK } else { lz::MAX_BLOCK };
                        if inside.is_empty() || inside.len() > most {
                            return;
                        }
                        refit(k, inside.len());
                        z.packed = 0;
                        z.body = inside;
                    }
                }
                *p = z.join();
            }
        }
    }
}
/// The content of a block has another size now: some piece has to take the difference.
fn refit(b: &mut Block, size: usize) {
    let change = size as i64 - b.content() as i64;
    for p in b.pieces.iter_mut().filter(|p| p.transform & !SAME_SIZE != 0) {
        let coded = i64::from(p.coded) + change;
        if coded >= 0 {
            p.coded = coded as u32;
            return;
        }
    }
}
/// The escapes in the text and what follows them.
fn spoil_escapes(k: &Block, text: &mut [u8], rng: &mut Rng) {
    let which = rng.below(k.pieces.len());
    let at: usize = k.pieces[..which].iter().map(|p| p.coded as usize).sum();
    let size = k.pieces[which].coded as usize;
    // pieces that were added before may claim more than there is
    if k.pieces[which].transform & REPEATS == 0 || size <= 8 || at + size > text.len() {
        return;
    }
    for _ in 0..1 + rng.below(8) {
        let to = at + 2 + rng.below(size - 6);
        note(format!("escape at {to}"));
        text[to] = text[at];
        text[to + 1..to + 4].fill_with(|| rng.number() as u8);
    }
}

// ---- the index

fn spoil_index(x: &mut Index, rng: &mut Rng) {
    let kind = rng.below(16);
    if kind < 9 && !x.groups.is_empty() {
        let gi = rng.below(x.groups.len());
        note(format!("group {gi}"));
        return spoil_group(&mut x.groups[gi], kind, rng);
    }
    if x.items.is_empty() {
        return;
    }
    let i = rng.below(x.items.len());
    note(format!("item {i}"));
    let other = rng.pick(&x.items).path.clone();
    let f = &mut x.items[i];
    match rng.below(10) {
        0 => odd_u64("size", &mut f.size, rng),
        1 => odd_u64("start", &mut f.start, rng),
        2 => odd_u64("time", &mut f.modified, rng),
        3 => {
            f.attributes = rng.number() as u32;
            note(format!("attributes {:x}", f.attributes));
        }
        4 => {
            f.folder = !f.folder;
            note("folder or not");
        }
        5 => {
            let f = f.clone();
            x.items.push(f);
            note("twice");
        }
        6 => {
            x.items.remove(i);
            note("removed");
        }
        _ => {
            f.path = odd_name(&f.path, &other, rng);
            note(format!("name {:?}", f.path.chars().take(60).collect::<String>()));
        }
    }
}
fn spoil_group(g: &mut Group, kind: usize, rng: &mut Rng) {
    if !g.remakes.is_empty() && rng.one_in(3) {
        return spoil_remake(g, rng);
    }
    if kind < 5 && !g.blocks.is_empty() {
        let bi = rng.below(g.blocks.len());
        note(format!("block {bi}"));
        let b = &mut g.blocks[bi];
        if b.pieces.is_empty() || rng.one_in(5) {
            match rng.below(4) {
                0 => odd_u32("size", &mut b.size, rng),
                1 => {
                    b.codec = *rng.pick(&Codec::ALL);
                    note(format!("{:?}", b.codec));
                }
                2 => {
                    b.lane = *rng.pick(&Lane::ALL);
                    note(format!("{:?}", b.lane));
                }
                _ => {
                    g.blocks.remove(bi);
                    note("removed");
                }
            }
            return;
        }
        let pi = rng.below(b.pieces.len());
        note(format!("piece {pi}"));
        let p = &mut b.pieces[pi];
        match rng.below(9) {
            0 => odd_u64("offset", &mut p.offset, rng),
            1 => odd_u32("size", &mut p.size, rng),
            2 | 3 => odd_u32("coded", &mut p.coded, rng),
            4 => {
                p.transform ^= *rng.pick(&TRANSFORMS);
                note(format!("transform {}", p.transform));
            }
            5 => {
                let p = *p;
                b.pieces.push(p);
                note("twice");
            }
            6 => {
                b.pieces.remove(pi);
                note("removed");
            }
            7 => {
                if p.transform & NARROW == 0 {
                    p.transform = NARROW | (p.transform & WORDS);
                }
                odd_u32("narrow", &mut p.narrow, rng);
            }
            // from one to the other, the sum stays
            _ => {
                let n = rng.below(p.coded.min(100) as usize + 1) as u32;
                p.coded -= n;
                let other = rng.below(b.pieces.len());
                b.pieces[other].coded = b.pieces[other].coded.wrapping_add(n);
                note(format!("{n} bytes go to another piece"));
            }
        }
        return;
    }
    if kind < 7 && !g.repeats.is_empty() {
        let i = rng.below(g.repeats.len());
        note(format!("copy {i}"));
        let c = &mut g.repeats[i];
        match rng.below(7) {
            0 => odd_u64("to", &mut c.to, rng),
            1 => {
                let mut from = c.from as u64;
                odd_u64("from", &mut from, rng);
                c.from = from as i64;
            }
            2 => odd_u64("size", &mut c.size, rng),
            3 => {
                let c = *c;
                g.repeats.push(c);
                note("twice");
            }
            4 => {
                c.from = c.to as i64;
                note("is a hole");
            }
            5 if g.start != 0 => {
                c.from = -((rng.number() % g.start) as i64) - 1;
                note(format!("from another group, {}", c.from));
            }
            _ => {
                if c.to >= c.size {
                    c.from = (rng.number() % (c.to - c.size + 1)) as i64;
                }
                note(format!("from {}", c.from));
            }
        }
        return;
    }
    match rng.below(7) {
        5 => odd_u64("held", &mut g.held, rng),
        6 => odd_u64("opened", &mut g.opened, rng),
        0 => odd_u64("start", &mut g.start, rng),
        1 => odd_u64("raw size", &mut g.raw_size, rng),
        2 => odd_u64("at", &mut g.at, rng),
        3 => odd_u64("size", &mut g.size, rng),
        _ => {
            let to = rng.number() % g.raw_size.wrapping_add(1).max(1);
            let c = Repeat { to, from: 0, size: rng.below(3) as u64 };
            g.repeats.insert(rng.below(g.repeats.len() + 1), c);
            note("a new copy");
        }
    }
}

fn spoil_remake(g: &mut Group, rng: &mut Rng) {
    let i = rng.below(g.remakes.len());
    note(format!("what is made again {i}"));
    let other = rng.pick(&g.remakes).clone();
    let (raw_size, whole) = (g.raw_size, g.raw_size.wrapping_add(g.opened));
    let x = &mut g.remakes[i];
    let which = rng.below(5);
    if let Some(p) = x.picture.as_mut().filter(|_| rng.one_in(2)) {
        let mut number = |name: &str, v: &mut usize| {
            let mut n = *v as u64;
            odd_u64(name, &mut n, rng);
            *v = n as usize;
        };
        match which {
            0 => number("lines", &mut p.lines.count),
            1 => number("size of a line", &mut p.lines.size),
            2 => number("step of a line", &mut p.lines.step),
            3 => odd_u64("beginning of a picture", &mut p.at, rng),
            _ => {
                x.picture = None;
                note("a picture with its filters");
            }
        }
        return;
    }
    match rng.below(13) {
        12 => {
            // everything as if it was a picture
            let lines = Lines { count: 1 + rng.below(9), size: x.content as usize, step: 1 + rng.below(MOST_STEP) };
            x.picture = Some(Picture { at: x.from, lines });
            note("a picture that is none");
        }
        0 => odd_u64("to", &mut x.to, rng),
        1 => odd_u64("size", &mut x.size, rng),
        2 => odd_u64("from", &mut x.from, rng),
        3 => odd_u64("content", &mut x.content, rng),
        4 => odd_u64("window", &mut x.window, rng),
        5 => odd_u64("size of the notes", &mut x.notes_size, rng),
        6 => {
            x.slices.push(rng.size(100_000) as u32);
            note("another slice");
        }
        7 if !x.slices.is_empty() => {
            let at = rng.below(x.slices.len());
            odd_u32("slice", &mut x.slices[at], rng);
        }
        8 => {
            g.remakes.push(other);
            note("twice");
        }
        9 => {
            g.remakes.remove(i);
            note("removed");
        }
        // somebody copies from there
        10 if x.to < whole => {
            let c = Repeat { to: whole - 1, from: x.to as i64, size: 1 };
            g.repeats.push(c);
            note("a copy of what is made again");
        }
        _ => {
            (x.from, x.window) = (raw_size, 0);
            note("from the first content");
        }
    }
}

/// Names that mean something else to Windows, or lead elsewhere.
fn odd_name(name: &str, other: &str, rng: &mut Rng) -> String {
    const PARTS: [&str; 29] = [
        "..",
        ".",
        "",
        "...",
        "\\",
        "C:",
        "C:\\",
        "\\\\?\\C:\\",
        "con",
        "NUL",
        "nul.txt",
        "COM1",
        "lpt9.log",
        "aux ",
        "a.",
        "b ",
        "x:stream",
        "x::$DATA",
        "\u{202e}gpj.log",
        "\u{fffd}",
        "a\u{1}",
        "*",
        "?",
        "$MFT",
        "PROGRA~1",
        "\u{ff0e}\u{ff0e}",
        "\u{2215}",
        "COM\u{b9}",
        "\0",
    ];
    let part = |rng: &mut Rng| match rng.below(PARTS.len() + 2) {
        29 => "n".repeat(255),
        30 => "m".repeat(300),
        i => PARTS[i].to_string(),
    };
    match rng.below(8) {
        0 => part(rng),
        1 => part(rng) + "/" + name,
        2 => format!("{name}/{}", part(rng)),
        3 => format!("{name}{}", part(rng)),
        4 => other.into(),
        5 => other.to_ascii_uppercase(),
        6 => format!("{other}/{name}"),
        _ => "deep folder/".repeat(rng.below(200)) + name,
    }
}

fn spoil_header(h: &mut Header, rng: &mut Rng) {
    note("header");
    match rng.below(6) {
        5 => {
            h.version = if rng.one_in(3) { rng.number() } else { 1 + rng.number() % u64::from(LATEST_VERSION) } as u8;
            note(format!("version {}", h.version));
        }
        0 => odd_u64("index at", &mut h.index_at, rng),
        1 => odd_u64("index size", &mut h.index_size, rng),
        2 => odd_u64("index check", &mut h.index_check, rng),
        3 => {
            h.encrypted = !h.encrypted;
            note("encrypted or not");
        }
        _ => {
            h.salt[0] ^= 1;
            note("salt");
        }
    }
}
