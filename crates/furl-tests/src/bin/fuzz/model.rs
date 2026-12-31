//! Archives in pieces: they can be taken apart, changed at will, and put together again with checksums that are right for
//! whatever they say.
use std::collections::BTreeMap;
use std::fs;

use furl_engine::archive::container::{
    Container, HEADER_SIZE, Header, block_context, index_context, join_halves, stored_size,
};
use furl_engine::archive::crypto::Cipher;
use furl_engine::archive::decode::{read_shape, unpack_small};
use furl_engine::archive::group::{IN_PARTS, pack_small};
use furl_engine::archive::index::{Block, Codec, Group, Index, Item, Lane, Piece, oldest_version_for};
use furl_engine::archive::pieces::{part_begin, samples_payload, sorted_payload, table_payload};
use furl_engine::base::bytes::{ByteReader, ByteWriter};
use furl_engine::base::hash::{hash_bytes, hash_leaf};
use furl_engine::base::{Buffer, SLACK};
use furl_engine::codec::lz::Sequence;
use furl_engine::codec::{Vintage, bwt, columns, foretell, lz, mix, quick, runs, samples, weighed};
use furl_engine::{CreateOptions, Input, Level, StopToken};
use furl_tests::{Rng, any_layout, any_shape, make};

use crate::system::lock;
use crate::watch::{begin_story, clear, die, literal, options, save_file};

pub type Bytes = Vec<u8>;

/// The bytes, and zeros where decoders may look a little further.
pub fn with_slack(b: &[u8]) -> Buffer<u8> {
    let mut x = Buffer::copy_of(b);
    x.clear_slack();
    x
}

// ---- payloads of blocks

pub fn sort_block(text: &[u8], lanes: usize, behind: Codec) -> Bytes {
    let n = text.len();
    let input = with_slack(text);
    let mut symbols = Buffer::<u8>::with_size(n);
    let mut starts = vec![0; lanes];
    unsafe { bwt::forward(input.ptr(), n, symbols.mut_ptr(), &mut starts, &mut Default::default()) };
    symbols.clear_slack();
    let count = ((n + (1 << 19)) >> 20).max(1);
    let (mut space, mut other) = (runs::Workspace::default(), weighed::Workspace::default());
    let parts: Vec<Bytes> = (0..count)
        .map(|k| {
            let part = &symbols[part_begin(n, k, count)..part_begin(n, k + 1, count)];
            let mut out = Buffer::<u8>::with_size(runs::bound(part.len()));
            let size = match behind {
                Codec::Sorted => unsafe { runs::encode(part.as_ptr(), part.len(), out.mut_ptr(), &mut space) },
                Codec::Weighed => {
                    let size = unsafe { weighed::encode(part.as_ptr(), part.len(), out.mut_ptr(), &mut other) };
                    if size == 0 { part.len() } else { size }
                }
                _ => part.len(),
            };
            if size < part.len() { out[..size].to_vec() } else { Bytes::new() }
        })
        .collect();
    let parts: Vec<&[u8]> = parts.iter().map(|p| p.as_slice()).collect();
    sorted_payload(&symbols, &starts, &parts).to_vec()
}
fn unsort_block(payload: &[u8], behind: Codec) -> Bytes {
    let mut r = ByteReader::new(payload);
    let n = r.number() as usize;
    let starts: Vec<u32> = (0..r.number()).map(|_| u32::from_le_bytes(r.bytes(4).try_into().unwrap())).collect();
    let sizes: Vec<usize> = (0..r.number()).map(|_| r.number() as usize).collect();
    let mut symbols = Buffer::<u8>::with_size(n);
    let (mut space, mut other) = (runs::Workspace::default(), weighed::Workspace::default());
    for (k, size) in sizes.iter().enumerate() {
        let place = part_begin(n, k, sizes.len())..part_begin(n, k + 1, sizes.len());
        if *size == 0 {
            symbols[place.clone()].copy_from_slice(r.bytes(place.len() as u64));
            continue;
        }
        let input = with_slack(r.bytes(*size as u64));
        let out = symbols[place.clone()].as_mut_ptr();
        let good = match behind {
            Codec::Weighed => unsafe { weighed::decode(input.ptr(), *size, out, place.len(), &mut other) },
            _ => unsafe { runs::decode(input.ptr(), *size, out, place.len(), &mut space) },
        };
        if !good {
            die("a good block cannot be read", 1);
        }
    }
    symbols.clear_slack();
    let mut text = Buffer::<u8>::with_size(n);
    if !unsafe { bwt::inverse(symbols.ptr(), n, &starts, text.mut_ptr(), &mut Default::default()) } {
        die("a good block cannot be unsorted", 1);
    }
    text.to_vec()
}

/// Bytes as samples or as a table, whatever they are, and taken in some way that nobody else would take them. That is right all the same. None if it cannot be done.
pub fn as_numbers(codec: Codec, bytes: &[u8], rng: &mut Rng) -> Option<Bytes> {
    let coded = match codec {
        Codec::Columns => table_payload(bytes, &any_layout(rng), &mut Default::default())?,
        _ => samples_payload(bytes, &any_shape(rng), &mut Buffer::new(), &mut Default::default()).ok()?,
    };
    Some(coded.to_vec())
}

/// Of an LZ block, quick or not: the size of the coded data (0 when the content follows as it is), that data, and the
/// operands taken out of every piece with code.
#[derive(Clone, Default)]
pub struct Matched {
    pub packed: usize,
    pub body: Bytes,
    pub sides: Vec<Bytes>,
}
impl Matched {
    pub fn coded(body: Bytes) -> Self {
        Self { packed: body.len(), body, sides: Vec::new() }
    }
    pub fn plain(body: Bytes) -> Self {
        Self { packed: 0, body, sides: Vec::new() }
    }
    pub fn parse(payload: &[u8], content: usize) -> Self {
        let mut r = ByteReader::new(payload);
        let packed = r.number() as usize;
        let body = r.bytes(if packed != 0 { packed } else { content } as u64).to_vec();
        let mut sides = Vec::new();
        while r.ok() && !r.at_end() {
            sides.push(r.sized().to_vec());
        }
        Self { packed, body, sides }
    }
    pub fn join(&self) -> Bytes {
        let mut w = ByteWriter::new();
        w.number(self.packed as u64);
        w.bytes(&self.body);
        self.sides.iter().for_each(|s| w.sized(s));
        w.into_data()
    }
}

/// Sequences for a block of n bytes with `before` bytes in front of it. All of them are possible, few are likely. The last
/// one has a length of zero. Unless they have to be `right`, some may reach back too far.
pub fn odd_sequences(n: usize, before: usize, rng: &mut Rng, right: bool) -> Vec<Sequence> {
    let mut list = Vec::new();
    let (long_run, long_match) = (1 + rng.below(40), 2 + rng.size(n));
    let invalid = !right && rng.one_in(8);
    let mut at = 0;
    while at < n {
        let first = usize::from(at == 0 && before == 0); // there is nothing to copy yet
        let mut run = (first + rng.below(long_run)).min(n - at);
        if n - at - run < 2 {
            run = n - at; // the shortest match does not fit any more
        }
        at += run;
        if at == n {
            list.push(Sequence { literals: run as u32, length: 0, distance: 0 });
            return list;
        }
        let length = (n - at).min(2 + rng.below(long_match));
        let near = if rng.one_in(4) { at } else { at.min(64) };
        let mut distance = 1 + rng.below(near.max(1));
        if before != 0 && rng.one_in(2) {
            distance = at + 1 + rng.below(before); // from before the block
        }
        if before != 0 && rng.one_in(8) {
            distance = at + 1 + rng.below(before.min(length)); // and on into it
        }
        if invalid && rng.one_in(32) {
            distance = at + before + 1 + rng.below(100); // from before everything
        }
        let distance = distance.min(lz::MAX_DISTANCE as usize) as u32;
        list.push(Sequence { literals: run as u32, length: length as u32, distance });
        at += length;
    }
    list.push(Sequence { literals: 0, length: 0, distance: 0 });
    list
}
/// Codes them. Literals come from `content`, everything else from the sequences, with zeros for what is not in the block.
pub fn write_sequences(content: &[u8], list: &[Sequence]) -> Bytes {
    let mut block = with_slack(content);
    let mut at = 0;
    for s in list {
        at += s.literals as usize;
        for _ in 0..s.length {
            block[at] = if s.distance as usize <= at { block[at - s.distance as usize] } else { 0 };
            at += 1;
        }
    }
    let n = content.len();
    let mut out = Buffer::<u8>::with_size(lz::bound(n));
    let of = if list.len() % 2 == 0 { lz::Contents::Text } else { lz::Contents::Other };
    let size = unsafe { lz::encode_sequences(block.ptr(), n, of, list, out.mut_ptr(), &mut Default::default()) };
    out[..size].to_vec()
}

// ---- whole archives

#[derive(Clone, Default)]
pub struct Model {
    pub password: String,
    pub index: Index,
    /// Of every block of every group, not encrypted.
    pub payloads: Vec<Vec<Bytes>>,
    /// Blocks of kinds that do not exist: group, block, what the index says of codec and lane.
    pub strange: Vec<(usize, usize, u8)>,
}
impl Model {
    pub fn stream_end(&self) -> u64 {
        self.index.groups.last().map_or(0, |g| g.start + g.raw_size)
    }
    /// Makes positions, sizes and checksums of all blocks agree with their payloads.
    fn settle(&mut self) {
        if self.index.groups.iter().all(|g| g.opened == 0) {
            // as in all versions of the format before the third one
            self.index.groups.iter_mut().for_each(|g| g.held = g.start);
        }
        let mut at = HEADER_SIZE as u64;
        for (group, payloads) in self.index.groups.iter_mut().zip(&self.payloads) {
            group.at = at;
            group.size = 0;
            for (block, payload) in group.blocks.iter_mut().zip(payloads) {
                block.at = group.size;
                block.size = payload.len() as u32;
                block.check = hash_leaf(payload, 0) as u32;
                group.size += payload.len() as u64;
            }
            at += stored_size(group, !self.password.is_empty());
        }
    }
    fn groups_as_bytes(&self) -> Bytes {
        let mut w = ByteWriter::new();
        self.index.serialize_groups(&mut w, oldest_version_for(&self.index.groups));
        w.into_data()
    }
}

/// The parts of an archive once everything in it fits together. Whoever gets them can still tell lies in them.
pub enum Part<'a> {
    Index(&'a mut Index),
    /// The two halves of the index as bytes: groups and items ...
    Plain(&'a mut Bytes, &'a mut Bytes),
    /// ... and what they are in the file: both compressed.
    Packed(&'a mut Bytes),
    Header(&'a mut Header),
    File(&'a mut Bytes),
}
/// The archive file, with checksums that are right for whatever it says.
pub fn write(m: &mut Model, lie: &mut dyn FnMut(Part)) -> Bytes {
    m.settle();
    lie(Part::Index(&mut m.index));
    // few rounds are enough for us
    let version = oldest_version_for(&m.index.groups);
    let mut h = Header { version, encrypted: !m.password.is_empty(), rounds: 3, ..Default::default() };
    let cipher = h.encrypted.then(|| Cipher::new(&m.password, &h.salt, h.rounds).unwrap());
    let mut file = vec![0; HEADER_SIZE];
    let put = |file: &mut Bytes, b: &[u8], context: &[u64]| {
        let Some(cipher) = &cipher else { return file.extend_from_slice(b) };
        let at = file.len();
        file.resize(at + b.len() + Cipher::OVERHEAD, 0);
        cipher.seal(b, context, &mut file[at..]).unwrap();
    };
    for (g, payloads) in m.payloads.iter().enumerate() {
        let (vintage, start) = m.index.groups.get(g).map_or_else(Default::default, |g| (g.vintage, g.start));
        for (b, payload) in payloads.iter().enumerate() {
            put(&mut file, payload, &block_context(vintage, start, b));
        }
    }
    let mut groups = m.groups_as_bytes();
    for (g, b, kind) in m.strange.clone() {
        // The place where this is written is where something changes if the block gets another codec.
        let before = m.groups_as_bytes();
        let Some(block) = m.index.groups.get_mut(g).and_then(|g| g.blocks.get_mut(b)) else { continue };
        let codec = std::mem::replace(&mut block.codec, Codec::Stored);
        if codec == Codec::Stored {
            block.codec = Codec::Quick;
        }
        let after = m.groups_as_bytes();
        m.index.groups[g].blocks[b].codec = codec;
        if let Some(at) = before.iter().zip(&after).position(|(a, b)| a != b) {
            groups[at] = kind;
        }
    }
    let mut items = ByteWriter::new();
    m.index.serialize_items(&mut items);
    let mut items = items.into_data();
    lie(Part::Plain(&mut groups, &mut items));
    let (mut first, second) = (pack_small(&groups), pack_small(&items));
    if version > 1 {
        // one part is as good as several
        let mut w = ByteWriter::new();
        w.byte(IN_PARTS.into());
        w.number(groups.len() as u64);
        w.sized(&first);
        first = w.into_data();
    }
    let mut packed = join_halves(&first, &second, version);
    lie(Part::Packed(&mut packed));
    h.index_at = file.len() as u64;
    h.index_size = (packed.len() + if h.encrypted { Cipher::OVERHEAD } else { 0 }) as u64;
    put(&mut file, &packed, &index_context(&h));
    h.index_check = hash_leaf(&file[h.index_at as usize..], 0);
    lie(Part::Header(&mut h));
    file[..HEADER_SIZE].copy_from_slice(&h.pack());
    lie(Part::File(&mut file));
    file
}
pub fn honestly(_: Part) {}

pub fn file_item(path: impl Into<String>, start: u64, content: &[u8]) -> Item {
    let checksum = if content.is_empty() { 0 } else { hash_bytes(content) };
    Item { path: path.into(), start, size: content.len() as u64, checksum, ..Default::default() }
}
pub fn block_of(codec: Codec, lane: Lane, pieces: Vec<Piece>) -> Block {
    Block { codec, lane, pieces, ..Default::default() }
}
pub fn piece(offset: u64, size: u32, coded: u32, transform: u8) -> Piece {
    Piece { offset, size, coded, transform, narrow: 0 }
}

// ---- archives to begin with

pub struct Base {
    pub name: &'static str,
    pub model: Model,
    /// What the payloads unpack to: text before the sort, the stream of a lane, words, numbers.
    pub insides: Vec<Vec<Bytes>>,
}
#[derive(Clone)]
pub struct NewFile {
    /// A folder if it ends with a slash.
    pub name: String,
    pub data: Bytes,
    /// Cannot be read and leaves a hole.
    pub locked: bool,
}
impl NewFile {
    pub fn new(name: impl Into<String>, data: Bytes) -> Self {
        Self { name: name.into(), data, locked: false }
    }
}
pub fn make_base(name: &'static str, files: &[NewFile], level: Level, password: &str) -> Base {
    begin_story(&format!("making the archive \"{name}\""));
    let folder = literal(&options().folder);
    let (from, archive) = (folder.join("in"), folder.join("base.furl"));
    fs::create_dir_all(&from).unwrap();
    let (mut inputs, mut locks) = (Vec::new(), Vec::new());
    for (i, f) in files.iter().enumerate() {
        let p = from.join(format!("{i}.in"));
        if f.name.ends_with('/') {
            fs::create_dir_all(&p).unwrap();
        } else {
            save_file(&p, &f.data);
        }
        if f.locked {
            locks.push(lock(&p));
        }
        inputs.push(Input { source: p, archive_path: f.name.clone() });
    }
    let threads = options().threads;
    let o = CreateOptions { level, threads, password: password.into(), ..Default::default() };
    let made = make(&archive, &inputs, &o);
    drop(locks);
    clear(&from);
    if let Err(e) = made {
        die(format!("cannot make the archive \"{name}\": {e}"), 1);
    }
    let Ok(c) = Container::open(&archive, password, &StopToken::new()) else {
        die(format!("cannot open the archive \"{name}\""), 1)
    };
    let mut model = Model { password: password.into(), ..Default::default() };
    let mut insides = Vec::new();
    for g in &c.index.groups {
        let mut streams = BTreeMap::<Lane, Bytes>::new();
        let mut of_group = Vec::new();
        let mut payloads = Vec::new();
        for (b, k) in g.blocks.iter().enumerate() {
            let Ok(payload) = c.read(g, b) else { die(format!("cannot read the archive \"{name}\""), 1) };
            let payload = payload[..k.size as usize].to_vec();
            of_group.push(inside(k, &payload, streams.entry(k.lane).or_default()));
            payloads.push(payload);
        }
        insides.push(of_group);
        model.payloads.push(payloads);
    }
    model.index = c.index.clone();
    model.index.created = 0x01d0_0000_1234_5678; // the same on every day
    Base { name, model, insides }
}
/// What is in a block. `stream`: what the LZ blocks of its lane before this one hold.
fn inside(k: &Block, payload: &[u8], stream: &mut Bytes) -> Bytes {
    let n = k.content() as usize;
    match k.codec {
        Codec::Stored => payload.to_vec(),
        Codec::Samples => {
            let mut r = ByteReader::new(payload);
            let shape = read_shape(&mut r, Vintage::Latest);
            let (body, mut out) = (with_slack(r.rest()), vec![0; n]);
            let size = r.left();
            let is_good = shape.is_some_and(|shape| unsafe {
                let space = &mut samples::Workspace::default();
                samples::decode(body.ptr(), size, out.as_mut_ptr(), n, &shape, Vintage::Latest, space)
            });
            if !is_good {
                die("a good block of samples cannot be read", 1);
            }
            out
        }
        Codec::Columns => {
            let mut out = vec![0; n];
            if !unsafe { columns::decode(&with_slack(payload), &mut out, &mut Default::default()) } {
                die("a good table cannot be read", 1);
            }
            out
        }
        // Nobody can code them again without the head of their picture. `unlikely` has some that are right.
        Codec::Photos => Bytes::new(),
        Codec::Mixed => {
            let z = Matched::parse(payload, n);
            if z.packed == 0 {
                return z.body;
            }
            let (body, mut out) = (with_slack(&z.body), Buffer::<u8>::with_size(n));
            let space = &mut mix::Workspace::default();
            if !unsafe { mix::decode(body.ptr(), z.packed, out.mut_ptr(), n, n, space, &mut |_| ()) } {
                die("a good block of mixed text cannot be read", 1);
            }
            out[..n].to_vec()
        }
        Codec::Sorted | Codec::Weighed => unsort_block(payload, k.codec),
        Codec::Dictionary => unpack_small(payload).unwrap_or_else(|| die("a good dictionary cannot be read", 1)),
        Codec::Quick => {
            let z = Matched::parse(payload, n);
            if z.packed == 0 {
                return z.body;
            }
            let (body, mut out) = (with_slack(&z.body), Buffer::<u8>::with_size(n));
            if !unsafe { quick::decode(body.ptr(), z.packed, out.mut_ptr(), n, &mut Default::default()) } {
                die("a good quick block cannot be read", 1);
            }
            out.to_vec()
        }
        Codec::Lz => {
            let (at, z) = (stream.len(), Matched::parse(payload, n));
            if z.packed == 0 {
                stream.extend_from_slice(&z.body);
                return z.body;
            }
            stream.resize(at + n, 0);
            let (body, mut copies, mut open) = (with_slack(&z.body), Vec::new(), false);
            unsafe {
                let to = stream.as_mut_ptr().add(at);
                let space = &mut lz::Workspace::default();
                if !lz::decode(body.ptr(), z.packed, to, n, at as u64, Vintage::Latest, &mut copies, &mut open, space) {
                    die("a good LZ block cannot be read", 1);
                }
                lz::resolve(to, n, &copies);
            }
            stream[at..].to_vec()
        }
        Codec::Foretold => {
            let z = Matched::parse(payload, n);
            let (body, mut out) = (with_slack(&z.body), Buffer::<u8>::with_size(n + SLACK));
            if !unsafe { foretell::decode(body.ptr(), z.packed, out.mut_ptr(), n, &mut Default::default()) } {
                die("a good block in which programs are foretold cannot be read", 1);
            }
            stream.extend_from_slice(&out[..n]);
            out[..n].to_vec()
        }
    }
}

// ---- unlikely archives

/// Something that `create()` would never make but that is right: pieces all over the place, blocks that refer to each other
/// in every way, copies of copies. It has to come out as the plainest reading of the format says, whole or in parts.
pub mod unlikely {
    use furl_engine::archive::index::{BETWEEN, Picture, REPEATS, REVERSED, Remake, Repeat};
    use furl_engine::codec::jpeg;
    use furl_engine::codec::lines::{Lines, MOST_STEP, redo};
    use furl_engine::codec::quick::odd::odd_block;
    use furl_engine::codec::replay::{Effort, follow, note as take_notes};
    use furl_engine::codec::text::lzp;
    use furl_tests::{Content, Kind, Packer, photo};

    use super::*;

    /// The bytes that a piece stands for, before it is known where they go.
    struct Loose {
        block: usize,
        piece: usize,
        raw: Bytes,
    }

    /// A group that later ones copy from.
    struct Before {
        held: u64,
        raw: Bytes,
        /// What comes from another group, or is not there: nobody may take that.
        barred: Vec<(usize, usize)>,
    }

    pub fn make(content: &mut Content, rng: &mut Rng) -> Model {
        let mut m = Model::default();
        let mut start = if rng.one_in(2) { 0 } else { rng.below(5000) as u64 };
        let mut held = start;
        let mut before = Vec::new();
        let most = if rng.one_in(3) { 6 } else { 2 };
        let with_streams = rng.one_in(2);
        for _ in 0..1 + rng.below(most) {
            let mut g = Group { start, held, ..Default::default() };
            let mut payloads = Vec::new();
            let live = add_blocks(&mut g, &mut payloads, content, rng);
            let mut raw = add_copies(&mut g, &live, &before, rng);
            if with_streams && rng.one_in(2) {
                add_streams(&mut g, &mut payloads, live.len() as u64, &mut raw, content, rng);
            }
            // both count the same as long as nothing has been opened
            let (gap, is_same) = (rng.below(3) as u64, held == start && g.opened == 0);
            start += g.raw_size + gap;
            held += raw.len() as u64 + if is_same { gap } else { rng.below(3) as u64 };
            add_files(&g, &raw[..g.raw_size as usize], &mut m.index.items, rng);
            let remade = g.remakes.iter().flat_map(Remake::holes);
            let elsewhere = g.repeats.iter().filter(|r| r.is_hole() || r.is_far()).copied().chain(remade);
            let barred = elsewhere.map(|r| (r.to as usize, r.end() as usize)).collect();
            before.push(Before { held: g.held, raw, barred });
            m.index.groups.push(g);
            m.payloads.push(payloads);
        }
        m
    }

    /// Whether the streams of some group need more lines of pictures than `docs/FORMAT.md` allows, so that nobody may open the archive. They are cut into much smaller units here than
    /// Furl makes, and each of these needs whole lines, also for the 32 KB in front of it.
    pub fn needs_too_many_lines(m: &Model) -> bool {
        let needed = |x: &Remake| {
            let Some(p) = x.picture else { return 0 };
            let line = p.lines.size as u64 + 1;
            let (begin, end) = (x.from - x.window - p.at, x.from + x.content - p.at);
            (end.div_ceil(line) - begin / line) * line
        };
        m.index.groups.iter().any(|g| {
            let notes: u64 = g.remakes.iter().map(|x| x.notes_size).sum();
            g.remakes.iter().map(needed).sum::<u64>() > 8 * (g.opened - notes)
        })
    }

    /// Fills blocks with random content. Returns the live bytes of the group.
    fn add_blocks(g: &mut Group, payloads: &mut Vec<Bytes>, content: &mut Content, rng: &mut Rng) -> Bytes {
        let mut loose = Vec::new();
        let mut streams = [Bytes::new(), Bytes::new()]; // of the LZ lanes
        for _ in 0..1 + rng.below(12) {
            let size = 1 + rng.size(50_000);
            let data = content.any(size);
            let lane = *rng.pick(&Lane::ALL);
            match rng.below(10) {
                8 => {
                    let codec = *rng.pick(&[Codec::Samples, Codec::Columns]);
                    let kind = if codec == Codec::Columns { Kind::Readings } else { Kind::Sound };
                    let data = if rng.one_in(2) { data } else { content.make(kind, size) };
                    let Some(payload) = as_numbers(codec, &data, rng) else { continue };
                    add_block(g, block_of(codec, lane, Vec::new()), vec![data], &mut loose);
                    payloads.push(payload);
                }
                9 => {
                    let Some((parts, payload)) = photos(rng) else { continue };
                    add_block(g, block_of(Codec::Photos, lane, Vec::new()), parts, &mut loose);
                    payloads.push(payload);
                }
                0 => {
                    cut(g, block_of(Codec::Stored, lane, Vec::new()), &data, &mut loose, rng);
                    payloads.push(data);
                }
                1 => {
                    let first = loose.len();
                    let codec = *rng.pick(&[Codec::Sorted, Codec::Weighed]);
                    cut(g, block_of(codec, lane, Vec::new()), &data, &mut loose, rng);
                    let text = transform(g.blocks.last_mut().unwrap(), &loose[first..], rng);
                    payloads.push(sort_block(&text, 1 + rng.below(20), *rng.pick(&[codec, Codec::Stored])));
                }
                6..=7 => {
                    let size = 1 + rng.size(300_000);
                    let x = odd_block(size, &mut || rng.number());
                    payloads.push(Matched::coded(x.coded).join());
                    cut(g, block_of(Codec::Quick, lane, Vec::new()), &x.content, &mut loose, rng);
                }
                _ => {
                    let code = rng.one_in(2);
                    let stream = &mut streams[usize::from(code)];
                    let before = stream.len();
                    let list = odd_sequences(data.len(), before, rng, true);
                    stream.extend_from_slice(&data);
                    let mut at = before;
                    for s in &list {
                        at += s.literals as usize;
                        for _ in 0..s.length {
                            stream[at] = stream[at - s.distance as usize];
                            at += 1;
                        }
                    }
                    let content = &stream[before..];
                    let mut z = Matched::default();
                    if !rng.one_in(5) {
                        z = Matched::coded(write_sequences(&data, &list));
                    }
                    if z.packed == 0 {
                        z = Matched::plain(content.to_vec());
                    }
                    payloads.push(z.join());
                    let lane = if code { Lane::Code } else { Lane::Text };
                    cut(g, block_of(Codec::Lz, lane, Vec::new()), content, &mut loose, rng);
                }
            }
        }
        for i in (1..loose.len()).rev() {
            loose.swap(i, rng.below(i + 1));
        }
        let mut live = Bytes::new();
        for p in loose {
            g.blocks[p.block].pieces[p.piece].offset = live.len() as u64;
            live.extend_from_slice(&p.raw);
        }
        live
    }
    /// Parts of one photograph or two, and how they are coded one after the other.
    fn photos(rng: &mut Rng) -> Option<(Vec<Bytes>, Bytes)> {
        let files: Vec<Buffer<u8>> = (0..1 + rng.below(2)).map(|_| with_slack(&photo(rng))).collect();
        let most = 100 + rng.size(100_000);
        let find = |file: &Buffer<u8>| unsafe { jpeg::find(file, most) };
        let found: Vec<_> = files.iter().filter_map(|file| Some((file, find(file)?))).collect();
        let pieces: Vec<jpeg::Piece> = (found.iter())
            .flat_map(|(file, x)| {
                x.parts.iter().map(|(at, part)| {
                    let bytes = &file[at.clone()];
                    jpeg::Piece { head: &x.head, part: *part, scans: x.scans.as_ref(), bytes }
                })
            })
            .collect();
        if pieces.is_empty() {
            return None;
        }
        let coded = unsafe { jpeg::encode(&pieces, &mut jpeg::Workspace::default()) }?;
        Some((pieces.iter().map(|p| p.bytes.to_vec()).collect(), coded.to_vec()))
    }
    /// Adds a block with these pieces.
    fn add_block(g: &mut Group, mut b: Block, all: Vec<Bytes>, loose: &mut Vec<Loose>) {
        for raw in all {
            b.pieces.push(piece(0, raw.len() as u32, raw.len() as u32, 0));
            loose.push(Loose { block: g.blocks.len(), piece: b.pieces.len() - 1, raw });
        }
        g.blocks.push(b);
    }
    /// Adds a block whose content is cut into a few pieces.
    fn cut(g: &mut Group, mut b: Block, content: &[u8], loose: &mut Vec<Loose>, rng: &mut Rng) {
        let mut at = 0;
        while at < content.len() {
            let left = content.len() - at;
            let n = if rng.one_in(3) { left } else { 1 + rng.below(left) };
            loose.push(Loose { block: g.blocks.len(), piece: b.pieces.len(), raw: content[at..at + n].to_vec() });
            b.pieces.push(piece(0, n as u32, n as u32, 0));
            at += n;
        }
        g.blocks.push(b);
    }
    /// What the pieces of a block are before the last steps of decoding: turned around, without their repeats.
    fn transform(b: &mut Block, loose: &[Loose], rng: &mut Rng) -> Bytes {
        let mut text = Bytes::new();
        for (p, loose) in b.pieces.iter_mut().zip(loose) {
            let mut bytes = loose.raw.clone();
            if rng.one_in(2) {
                p.transform |= REVERSED;
                bytes.reverse();
            }
            if rng.one_in(2) {
                let mut shorter = Buffer::<u8>::with_size(lzp::bound(bytes.len()));
                let (input, space) = (with_slack(&bytes), &mut lzp::Workspace::default());
                let size = unsafe { lzp::encode(input.ptr(), bytes.len(), 32, shorter.mut_ptr(), space, false) };
                if size < bytes.len() {
                    p.transform |= REPEATS;
                    bytes = shorter[..size].to_vec();
                }
            }
            p.coded = bytes.len() as u32;
            text.extend_from_slice(&bytes);
        }
        text
    }
    /// Puts copies and holes between the live bytes. Returns all bytes of the group.
    fn add_copies(g: &mut Group, live: &[u8], before: &[Before], rng: &mut Rng) -> Bytes {
        let mut raw = Bytes::new();
        let mut far: Vec<(usize, usize)> = Vec::new();
        let free = |barred: &[(usize, usize)], from: usize, size: usize| {
            size != 0 && barred.iter().all(|x| from + size <= x.0 || x.1 <= from)
        };
        let every = 1 + rng.size(live.len());
        let mut at = 0;
        while at < live.len() || !rng.one_in(4) {
            let n = (live.len() - at).min(1 + rng.below(every));
            raw.extend_from_slice(&live[at..at + n]);
            at += n;
            if raw.len() > 2_000_000 {
                if at == live.len() {
                    break;
                }
                continue;
            }
            let mut size = 1 + rng.size(3000);
            let to = raw.len();
            if !before.is_empty() && rng.one_in(3) {
                let b = rng.pick(before);
                let n = size.min(b.raw.len());
                let from = rng.below(b.raw.len() - n + 1);
                if free(&b.barred, from, n) {
                    let distance = g.held + to as u64 - (b.held + from as u64);
                    g.repeats.push(Repeat { to: to as u64, from: to as i64 - distance as i64, size: n as u64 });
                    raw.extend_from_slice(&b.raw[from..from + n]);
                    far.push((to, to + n));
                    continue;
                }
            }
            let mut from = to; // a hole
            if !rng.one_in(10) {
                let n = size.min(to);
                let near = rng.below(to - n + 1);
                if free(&far, near, n) {
                    (from, size) = (near, n);
                }
            }
            g.repeats.push(Repeat { to: to as u64, from: from as i64, size: size as u64 });
            if from == to {
                raw.resize(to + size, 0);
            } else {
                raw.extend_from_within(from..from + size);
            }
        }
        g.raw_size = raw.len() as u64;
        raw
    }
    /// Streams of DEFLATE that are made again: their bytes behind the files, some of them in slices, and behind that contents and
    /// notes. `live`: so many bytes come from blocks already. What does not come from a copy gets a block of its own.
    fn add_streams(
        g: &mut Group, payloads: &mut Vec<Bytes>, live: u64, raw: &mut Bytes, content: &mut Content, rng: &mut Rng,
    ) {
        let far: Vec<(u64, u64)> = g.repeats.iter().filter(|r| r.is_far()).map(|r| (r.to, r.end())).collect();
        // what blocks have to bring: between the bytes of files, of contents, and all notes
        let (mut own, mut own_contents, mut notes) = (Bytes::new(), Bytes::new(), Bytes::new());
        let (mut contents, mut copies) = (Bytes::new(), Vec::new());
        let files = raw.len();
        for _ in 0..1 + rng.below(4) {
            let n = 1 + rng.size(60_000);
            let mut from = None;
            let mut data = content.any(n);
            if rng.one_in(3) && files != 0 {
                // the same as something that is there already
                let n = n.min(files);
                let at = rng.below(files - n + 1);
                if far.iter().all(|x| (at + n) as u64 <= x.0 || x.1 <= at as u64) {
                    (from, data) = (Some(at), raw[at..at + n].to_vec());
                }
            }
            // the content of a picture lies there without its filters
            let mut lines = None;
            if from.is_none() && rng.one_in(3) {
                let l = Lines { size: 1 + rng.size(2000), step: 1 + rng.below(MOST_STEP), count: 0 };
                let l = Lines { count: (data.len() / (l.size + 1)).max(1), ..l };
                data.resize(l.whole(), 7);
                data[..l.count].fill_with(|| rng.below(5) as u8);
                lines = Some(l);
            }
            let stored = data.clone();
            if let Some(l) = &lines {
                assert!(redo(&stored, l, 0..l.count, &mut data));
            }
            let stream = Packer::any(rng).pack(&data, rng);
            let size = *rng.pick(&[2000, 20_000, u64::MAX]);
            let (units, _) = follow([&stream, &[]], 0, &[], size, u64::MAX);
            let at = contents.len() as u64;
            for (i, u) in units.iter().enumerate() {
                let bytes = u.bytes();
                let bytes = &stream[bytes.start as usize..bytes.end as usize];
                let mut same = vec![0; u.size as usize];
                let made = take_notes(&stream, u, &mut same, &mut 0, i % 2 != 0, Effort::Thorough)
                    .filter(|_| !bytes.is_empty());
                let to = raw.len() as u64;
                let Some(made) = made else {
                    raw.extend(bytes);
                    own.extend(bytes);
                    continue;
                };
                let mut x = Remake {
                    to,
                    size: bytes.len() as u64,
                    from: at + u.at,
                    content: u.size,
                    window: u.window.len() as u64,
                    notes_size: made.len() as u64,
                    picture: lines.map(|lines| Picture { at, lines }),
                    ..Default::default()
                };
                let mut left = bytes;
                while rng.one_in(3) && left.len() > 1 {
                    let n = 1 + rng.below((left.len() - 1).min(5000));
                    let between: Bytes = (0..BETWEEN).map(|_| rng.number() as u8).collect();
                    raw.extend(left.split_off(..n).unwrap());
                    raw.extend(&between);
                    own.extend(between);
                    x.slices.push(n as u32);
                }
                raw.extend(left);
                notes.extend(made);
                g.remakes.push(x);
            }
            match from {
                Some(from) => copies.push(Repeat { to: at, from: from as i64, size: data.len() as u64 }),
                None => own_contents.extend(&stored),
            }
            contents.extend(stored);
        }
        if g.remakes.is_empty() {
            // nothing but bytes that lie behind the others
            contents.clear();
            own_contents.clear();
            copies.clear();
        }
        g.raw_size = raw.len() as u64;
        g.opened = (contents.len() + notes.len()) as u64;
        for x in &mut g.remakes {
            x.from += g.raw_size;
            x.picture.iter_mut().for_each(|p| p.at += g.raw_size);
        }
        g.repeats.extend(copies.iter().map(|c| Repeat { to: c.to + g.raw_size, ..*c }));
        raw.extend(contents);
        raw.extend(&notes);
        own.extend(own_contents);
        own.extend(notes);
        let mut pieces = Vec::new();
        let mut at = 0;
        while at < own.len() {
            let n = 1 + rng.below((own.len() - at).min(100_000));
            pieces.push(piece(live + at as u64, n as u32, n as u32, 0));
            at += n;
        }
        if !own.is_empty() {
            g.blocks.push(block_of(Codec::Stored, *rng.pick(&Lane::ALL), pieces));
            payloads.push(own);
        }
    }
    /// Files anywhere but over holes. Some bytes belong to nobody.
    fn add_files(g: &Group, raw: &[u8], items: &mut Vec<Item>, rng: &mut Rng) {
        let mut at = 0;
        let holes = g.repeats.iter().filter(|r| r.is_hole()).map(|r| (r.to as usize, (r.to + r.size) as usize));
        for (end, next) in holes.chain([(raw.len(), 0)]) {
            while at < end {
                let left = end - at;
                let most = if rng.one_in(2) { left } else { left.min(2000) };
                let n = 1 + rng.below(most);
                if !rng.one_in(8) && items.len() < 60 {
                    items.push(file_item(format!("f{}", items.len()), g.start + at as u64, &raw[at..at + n]));
                }
                at += n;
            }
            at = next;
        }
    }
}
