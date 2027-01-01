//! Attacks by hand, one for every trick that came to mind.
use std::fs::{self, File};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};
use std::{panic, thread};

use furl_engine::archive::attributes::{A_LINK, HAS_MODE};
use furl_engine::archive::container::{Container, HEADER_SIZE, Header};
use furl_engine::archive::group::PATIENCE;
use furl_engine::archive::index::{CODE, Codec, Group, Index, Item, Lane, Picture, REPEATS, Remake, Repeat, WORDS};
use furl_engine::archive::io::{self, Mapping};
use furl_engine::archive::program::{MARK as MARK_OF_FURL, settings_of};
use furl_engine::archive::read::KEEP_AT_MOST;
use furl_engine::base::bytes::ByteWriter;
use furl_engine::base::hash::{HASH_LEAF, hash_bytes, hash_combine, hash_leaf};
use furl_engine::base::pool::{Pool, Priority, attempt as attempt_to};
use furl_engine::base::{SLACK, guard, memory};
use furl_engine::card::Program;
use furl_engine::codec::lines::{Lines, redo};
use furl_engine::codec::lz::Sequence;
use furl_engine::codec::replay::letters::{self, Alphabet, Inner, Setting};
use furl_engine::codec::{bwt, lz, replay};
use furl_engine::*;
use furl_tests::handmade::{Member, entry, gzip, member, program, seven_zip, tar, zip};
use furl_tests::system::write_at;
use furl_tests::{
    Content, GifPacker, Kind, Mistake, Packer, Pretended, Quietly, Rng, SmallGroups, Typist, can_be_made, change,
    hard_content, input, make, open_with,
};

use crate::damage::{below, odd_number};
use crate::desk::{Desk, Expected, Inputs, Unmapped, code, plain};
use crate::faults::{self, Fault};
use crate::model::{
    Bytes, Matched, Model, Part, block_of, file_item, honestly, piece, sort_block, write, write_sequences,
};
use crate::system::{Lock, READ, WRITE, free_space, link_to_file, lock, lock_part};
use crate::watch::{
    begin_case, begin_story, check, clear, count, end_case, enough, failures, full, how_to_repeat,
    look_for_carelessness, names_in, note, numbers_of, options, peak, print_tally, save_file, story,
};

const REFUSED: Expected = Expected { refused: true, good: false, all_steps: false };
const GOOD: Expected = Expected { refused: false, good: true, all_steps: false };
const GOOD_IN_ALL_WAYS: Expected = Expected { refused: false, good: true, all_steps: true };
const ANYTHING: Expected = Expected { refused: false, good: false, all_steps: false };
const IN_ALL_WAYS: Expected = Expected { refused: false, good: false, all_steps: true };

struct Attack {
    model: Model,
    lie: Box<dyn FnMut(Part)>,
    expected: Expected,
}
fn attack(model: Model, expected: Expected) -> Attack {
    Attack { model, lie: Box::new(honestly), expected }
}
fn pattern(n: usize) -> Bytes {
    (0..n).map(|i| b"furl "[i % 5] + (i / 500 % 3) as u8).collect()
}
/// One group with one stored file: something to build on.
fn one_file(size: usize) -> Model {
    let content = pattern(size);
    let mut g = Group { raw_size: size as u64, ..Default::default() };
    let mut payloads = Vec::new();
    if size != 0 {
        g.blocks.push(block_of(Codec::Stored, Lane::Stored, vec![piece(0, size as u32, size as u32, 0)]));
        payloads.push(content.clone());
    }
    let index = Index { groups: vec![g], items: vec![file_item("file", 0, &content)], ..Default::default() };
    Model { index, payloads: vec![payloads], ..Default::default() }
}
/// A block of mixed text with nothing in it, for a file that has something.
fn mixed_nothing() -> Attack {
    let mut m = one_file(1000);
    m.index.groups[0].blocks = vec![block_of(Codec::Mixed, Lane::Text, vec![piece(0, 1000, 0, WORDS)])];
    // that many bytes are packed, and this is all of them
    m.payloads = vec![vec![vec![0]]];
    attack(m, REFUSED)
}
/// An LZ block that holds one byte many times over, as few sequences or as many as there can be.
fn long_run(n: usize, in_steps: bool) -> Bytes {
    let end = Sequence { literals: 0, length: 0, distance: 0 };
    let list = if in_steps {
        let mut list = vec![Sequence { literals: 0, length: 2, distance: 1 }; n / 2];
        list[0].literals = 2;
        *list.last_mut().unwrap() = end;
        list
    } else {
        vec![Sequence { literals: 1, length: n as u32 - 1, distance: 1 }, end]
    };
    Matched::coded(write_sequences(&vec![b'a'; n], &list)).join()
}

// ---- archives

fn no_index() -> Attack {
    let lie = |p: Part| {
        if let Part::Packed(b) = p {
            b.clear();
        }
    };
    Attack { lie: Box::new(lie), ..attack(one_file(100), REFUSED) }
}
fn empty_halves() -> Attack {
    let lie = |p: Part| {
        if let Part::Packed(b) = p {
            *b = vec![0; 4];
        }
    };
    Attack { lie: Box::new(lie), ..attack(one_file(100), REFUSED) }
}
fn no_dictionary() -> Attack {
    let mut m = one_file(100);
    let g = &mut m.index.groups[0];
    g.blocks.insert(0, block_of(Codec::Dictionary, Lane::Text, Vec::new()));
    m.payloads[0].insert(0, Bytes::new());
    // somebody has to want it
    g.blocks.push(block_of(Codec::Lz, Lane::Text, vec![piece(100, 5, 5, WORDS)]));
    m.payloads[0].push(b"\0hello".to_vec());
    g.raw_size += 5;
    m.index.items.push(file_item("words", 100, b"hello"));
    attack(m, REFUSED)
}
/// Every block claims as many pieces as there are bytes left.
fn countless_pieces() -> Attack {
    let lie = |p: Part| {
        let Part::Plain(groups, _) = p else { return };
        const BLOCKS: usize = 2000;
        const LEFT: usize = 6_000_000;
        let mut w = ByteWriter::new();
        w.byte(2);
        w.fixed64(0);
        w.number(0);
        [1, 0, 100, 64, 0].iter().for_each(|v| w.number(*v)); // one group: start, raw size, position, size
        w.number(BLOCKS as u64);
        w.bytes(&[Codec::Sorted as u8 | (Lane::Text as u8) << 4; BLOCKS]);
        w.bytes(&[0; 5 * BLOCKS]); // sizes, checksums
        (0..BLOCKS).for_each(|_| w.number(LEFT as u64));
        *groups = w.into_data();
        groups.resize(groups.len() + LEFT + 100, 0);
    };
    Attack { lie: Box::new(lie), ..attack(one_file(100), REFUSED) }
}
/// Folders whose names are as long as can be and differ in the last character only: a few bytes each in the index.
fn long_paths() -> Attack {
    // written by hand, or this process would need as much memory as the engine
    let lie = |p: Part| {
        let Part::Plain(_, items) = p else { return };
        const ITEMS: u64 = 60_000;
        const LENGTH: u64 = 31_999;
        let mut w = ByteWriter::new();
        w.number(ITEMS);
        for i in 0..ITEMS {
            let (same, more) = if i == 0 { (0, LENGTH) } else { (LENGTH - 1, 1) };
            w.number(same);
            w.number(more);
        }
        let mut text = vec![b'a'; LENGTH as usize];
        text.extend((1..ITEMS).map(|i| b'a' + (i % 26) as u8));
        w.sized(&text);
        (0..ITEMS).for_each(|_| w.number(1));
        (0..ITEMS).for_each(|_| w.number(0));
        *items = w.into_data();
    };
    Attack { lie: Box::new(lie), ..attack(one_file(100), ANYTHING) }
}
/// Pieces of a single byte that take a whole block before the last transform.
fn swollen(codec: Codec, blocks: usize) -> Attack {
    let mut m = one_file(0);
    let (n, lane, transform, payload) = if codec == Codec::Sorted {
        let n = bwt::MAX_BLOCK;
        (n, Lane::Text, REPEATS, sort_block(&vec![b'a'; n], 1, Codec::Sorted))
    } else {
        let mut payload = long_run(lz::MAX_BLOCK, false);
        payload.push(0); // no operands
        (lz::MAX_BLOCK, Lane::Code, CODE, payload)
    };
    let g = &mut m.index.groups[0];
    g.raw_size = blocks as u64;
    for i in 0..blocks {
        g.blocks.push(block_of(codec, lane, vec![piece(i as u64, 1, n as u32, transform)]));
        m.payloads[0].push(payload.clone());
    }
    m.index.items[0].size = blocks as u64;
    attack(m, ANYTHING)
}
/// The end of the file is where the hole is.
fn hole_as_file(size: u64) -> Attack {
    let mut m = one_file(3 << 20);
    let g = &mut m.index.groups[0];
    g.repeats.push(Repeat { to: g.raw_size, from: g.raw_size as i64, size });
    g.raw_size += size;
    m.index.items[0].size += size;
    attack(m, REFUSED)
}
fn gap_as_file() -> Attack {
    let mut m = one_file(1000);
    m.index.groups.push(Group { start: 2000, ..Default::default() });
    m.payloads.push(Vec::new());
    m.index.items.push(file_item("gap", 1000, &pattern(1000)));
    attack(m, REFUSED)
}
fn lane_nobody_reads() -> Attack {
    let mut m = one_file(1000);
    let b = &mut m.index.groups[0].blocks[0];
    (b.codec, b.lane) = (Codec::Lz, Lane::Table);
    m.payloads[0][0] = long_run(1000, false);
    attack(m, REFUSED)
}
/// Blocks of nothing whose pieces somebody needs.
fn blocks_without_content() -> Attack {
    let mut m = one_file(0);
    let content = pattern(100);
    m.index.items.clear();
    for (codec, lane, transform) in [
        (Codec::Lz, Lane::Code, CODE),
        (Codec::Lz, Lane::Text, WORDS),
        (Codec::Quick, Lane::Stored, CODE),
        (Codec::Sorted, Lane::Text, REPEATS),
    ] {
        let g = &mut m.index.groups[0];
        g.blocks.push(block_of(codec, lane, vec![piece(g.raw_size, 100, 0, transform)]));
        m.payloads[0].push(vec![0, 0]);
        m.index.items.push(file_item(m.index.items.len().to_string(), g.raw_size, &content));
        g.raw_size += 100;
    }
    attack(m, REFUSED)
}
/// Three groups of a thousand bytes each, with room between the first two. The last one is a file that is copied from
/// `from` in the stream, and the one before it may have something as well.
fn from_elsewhere(from: u64, size: u64, before: &[Repeat], expected: Expected) -> Attack {
    let mut m = one_file(1000);
    let content = pattern(1000);
    for (start, name) in [(1100, "second"), (2100, "third")] {
        let mut g = m.index.groups[0].clone();
        g.start = start;
        m.index.groups.push(g);
        m.payloads.push(m.payloads[0].clone());
        m.index.items.push(file_item(name, start, &content));
    }
    let g = &mut m.index.groups[1];
    for c in before {
        // it goes on behind its own thousand bytes
        g.repeats.push(Repeat { to: g.raw_size, ..*c });
        g.raw_size += c.size;
    }
    let moved = g.raw_size - 1000;
    let last = &mut m.index.groups[2];
    last.start += moved;
    m.index.items[2].start += moved;
    let to = last.raw_size;
    last.repeats.push(Repeat { to, from: from as i64 - last.start as i64, size });
    last.raw_size += size;
    let copied: Bytes =
        content.iter().chain(&content).copied().skip((from % 1100) as usize).take(size as usize).collect();
    m.index.items.push(file_item("copied", last.start + to, &copied));
    attack(m, expected)
}
/// A copy within a group whose source comes from another one.
fn from_what_was_copied() -> Attack {
    let mut a = from_elsewhere(0, 500, &[], REFUSED);
    let g = &mut a.model.index.groups[2];
    g.repeats.push(Repeat { to: 1500, from: 1200, size: 100 });
    g.raw_size += 100;
    a.model.index.items.push(file_item("chain", g.start + 1500, &pattern(1000)[200..300]));
    a
}
/// A small archive with thousands of groups, all of which are damaged. Whoever began once more for each of them, and asked all groups about every file, took a minute for this one and eight times as long for twice as many.
fn damaged_groups(desk: &Desk, _: &mut Rng) {
    const GROUPS: usize = 4000;
    for (codec, lane) in [(Codec::Stored, Lane::Stored), (Codec::Quick, Lane::Code)] {
        let content = pattern(16);
        let mut m = Model::default();
        for i in 0..GROUPS as u64 {
            let mut g = Group { raw_size: 16, start: 16 * i, ..Default::default() };
            g.blocks.push(block_of(codec, lane, vec![piece(0, 16, 16, 0)]));
            m.index.groups.push(g);
            m.index.items.push(file_item(i.to_string(), 16 * i, &content));
            m.payloads.push(vec![content.clone()]);
        }
        let mut file = write(&mut m, &mut honestly);
        // the last one is in order, if it can be at all
        (0..GROUPS - 1).for_each(|i| file[HEADER_SIZE + 16 * i] ^= 1);
        save_file(&desk.archive, &file);
        let a = open_with(&desk.archive, "").unwrap_or_else(|e| panic!("{}", full(&e)));
        let start = Instant::now();
        let r = a.test(NO_PROGRESS, &StopToken::new());
        let seconds = start.elapsed().as_secs_f64();
        let right = if codec == Codec::Stored { GROUPS - 1 } else { GROUPS };
        check(r.as_ref().is_ok_and(|r| r.skipped.len() == right), format!("{codec:?}: {}", full(&r)));
        // a guard behind every block of memory takes most of the time
        let limit = if guard::is_on() { 60.0 } else { 10.0 };
        check(seconds < limit, format!("{codec:?}: that takes {seconds:.1} s"));
    }
}
/// Very many groups, each of which wants a little of all that came before it.
fn everybody_wants_something() -> Attack {
    const GROUPS: u64 = 100;
    let mut m = one_file(5000);
    let (first, item) = (m.index.groups[0].clone(), m.index.items[0].clone());
    for i in 1..GROUPS {
        let mut g = Group { start: 1_000_000 * i, ..first.clone() };
        for k in 0..i {
            let from = 1_000_000 * k as i64 + 7 * i as i64 - g.start as i64;
            g.repeats.push(Repeat { to: g.raw_size, from, size: 1000 });
            g.raw_size += 1000;
        }
        m.index.items.push(Item { path: i.to_string(), start: g.start, ..item.clone() });
        let own = pattern(5000);
        let copied: Bytes = (0..i).flat_map(|_| own[7 * i as usize..][..1000].to_vec()).collect();
        m.index.items.push(file_item(format!("copied {i}"), g.start + 5000, &copied));
        m.index.groups.push(g);
        m.payloads.push(m.payloads[0].clone());
    }
    attack(m, GOOD)
}
/// A group with a stream that is made again as its file, and behind that a hundred other bytes. Then its content and notes.
fn made_again(content: &[u8], manner: usize) -> Model {
    let mut rng = Rng::from(1);
    let stream = Packer::usual(manner).pack(content, &mut rng);
    let (units, _) = replay::follow([&stream, &[]], 0, &[], u64::MAX, u64::MAX);
    let mut same = vec![0; content.len()];
    let notes = replay::note(&stream, &units[0], &mut same, &mut { manner }, true, replay::Effort::Thorough)
        .expect("a usual stream stays closed");
    let more = pattern(100);
    let (size, raw_size) = (stream.len() as u64, stream.len() as u64 + 100);
    let whole = [&more[..], content, &notes].concat();
    let opened = (content.len() + notes.len()) as u64;
    let mut g = Group { raw_size, opened, ..Default::default() };
    let (content, notes_size) = (content.len() as u64, notes.len() as u64);
    g.remakes.push(Remake { size, from: raw_size, content, notes_size, ..Default::default() });
    let n = whole.len() as u32;
    g.blocks.push(block_of(Codec::Stored, Lane::Stored, vec![piece(0, n, n, 0)]));
    let items = vec![file_item("stream", 0, &stream), file_item("more", size, &more)];
    let index = Index { groups: vec![g], items, ..Default::default() };
    Model { index, payloads: vec![vec![whole]], ..Default::default() }
}
fn gif_dots() -> Bytes {
    pattern(5000).iter().map(|x| x % 8).collect()
}
/// Dots of three bits, a code at the beginning and one at the end, blocks of 255 bytes, a new table after 4086 codes.
const GIF_NOTES: [u8; 7] = [255, 3, 3, 255, 0xf6, 0x1f, 0];
/// A picture of a GIF file that is made again, with notes that somebody has written by hand.
fn picture_made_again(notes: &[u8], dots: &[u8], expected: Expected) -> Attack {
    let stream = GifPacker::usual(3).pack(&gif_dots(), &mut Rng::from(1))[1..].to_vec();
    made_again_by_hand(stream, notes, dots, expected)
}
/// The same for 800 letters of base64 in one line, or in lines of 80.
fn letters_made_again(in_lines: bool, notes: &[u8], content: &[u8], expected: Expected) -> Attack {
    let width = if in_lines { 80 } else { 0 };
    let typist = Typist { letters: Typist::BASE64, fills: false, width, first: width, between: b"\n".to_vec() };
    made_again_by_hand(typist.set(&pattern(600)), notes, content, expected)
}
/// Letters that stand for letters, and only those for bytes.
fn letters_in_letters() -> Attack {
    let typist = Typist { letters: Typist::BASE64, fills: false, width: 0, first: 0, between: Vec::new() };
    let bytes = pattern(300);
    let once = typist.set(&bytes);
    let setting = Setting { alphabet: Alphabet::Base64, is_filled: false, width: 0, first: 0, between: Vec::new() };
    let inner = Inner { size: once.len(), content: bytes.len(), notes: vec![254, 0, 0, 0], ..Default::default() };
    let twice = typist.set(&[&once[..], &bytes].concat());
    made_again_by_hand(twice, &letters::note(&setting, &[inner]), &[&bytes[..], &bytes].concat(), REFUSED)
}
/// A file that is made again, with notes that somebody has written by hand, and a hundred other bytes.
fn made_again_by_hand(stream: Bytes, notes: &[u8], content: &[u8], expected: Expected) -> Attack {
    let mut m = made_again(&pattern(5000), 0);
    let more = pattern(100);
    let whole = [&more[..], content, notes].concat();
    let g = &mut m.index.groups[0];
    (g.raw_size, g.opened) = (stream.len() as u64 + 100, (content.len() + notes.len()) as u64);
    let (size, content, notes_size) = (stream.len() as u64, content.len() as u64, notes.len() as u64);
    g.remakes = vec![Remake { size, from: g.raw_size, content, notes_size, ..Default::default() }];
    let n = whole.len() as u32;
    g.blocks = vec![block_of(Codec::Stored, Lane::Stored, vec![piece(0, n, n, 0)])];
    m.index.items = vec![file_item("again", 0, &stream), file_item("more", size, &more)];
    m.payloads = vec![vec![whole]];
    attack(m, expected)
}
/// Another file of a hundred bytes that is a copy of what the first group has at `from`, in the same group or in the next one.
fn copy_of_made_again(from: u64, in_next: bool, expected: Expected) -> Attack {
    let content = pattern(5000);
    let mut m = made_again(&content, 0);
    let first = m.index.groups[0].clone();
    let all = [&vec![0; first.remakes[0].size as usize][..], &m.payloads[0][0]].concat();
    let copied = &all[from as usize..][..100];
    if in_next {
        let (start, held) = (first.raw_size, first.held_end());
        let c = Repeat { to: 0, from: from as i64 - held as i64, size: 100 };
        m.index.groups.push(Group { start, held, raw_size: 100, repeats: vec![c], ..Default::default() });
        m.payloads.push(Vec::new());
        m.index.items.push(file_item("copied", start, copied));
    } else {
        // behind the other bytes, so contents and notes move
        let g = &mut m.index.groups[0];
        g.repeats.push(Repeat { to: g.raw_size, from: from as i64, size: 100 });
        g.raw_size += 100;
        g.remakes[0].from += 100;
        m.index.items.push(file_item("copied", first.raw_size, copied));
    }
    attack(m, expected)
}
/// The content of the first stream is a picture, stored without its filters.
fn a_picture(lie: fn(&mut Picture, &mut [u8]), expected: Expected) -> Attack {
    let lines = Lines { count: 50, size: 99, step: 3 };
    let mut undone = pattern(lines.whole());
    (0..50).for_each(|i| undone[i] = i as u8 % 5);
    let mut content = vec![0; undone.len()];
    assert!(redo(&undone, &lines, 0..50, &mut content));
    let mut m = made_again(&content, 0);
    let x = &mut m.index.groups[0].remakes[0];
    let mut p = Picture { at: x.from, lines };
    lie(&mut p, &mut undone);
    x.picture = Some(p);
    // behind a hundred bytes of another file
    m.payloads[0][0][100..][..undone.len()].copy_from_slice(&undone);
    attack(m, expected)
}
/// The window of the first stream would begin in front of all contents, or it has more content than there is.
fn stream_out_of_bounds(change: fn(&mut Remake)) -> Attack {
    let mut m = made_again(&pattern(5000), 0);
    change(&mut m.index.groups[0].remakes[0]);
    attack(m, REFUSED)
}
/// Content for which the most thorough packer has to look at as many places as anybody is ready to. Two letters by chance make
/// every place a candidate, and copies make much of a little.
fn slow_stream() -> Attack {
    const SOME: u64 = 40_000;
    const TIMES: u32 = 8;
    let mut rng = Rng::from(1);
    let mut m = made_again(&pattern(5000), 0);
    let size = SOME << TIMES;
    let mut notes = ByteWriter::new();
    // a thorough manner, all of the stream, one block with the usual codes that is the last one, enough tokens, all as foretold
    notes.byte(1);
    notes.byte(8);
    notes.number(1);
    notes.byte(1 | 4);
    notes.number(size);
    notes.number(0);
    let mut own = m.payloads[0][0][..100].to_vec();
    own.extend((0..SOME).map(|_| b"ab"[rng.below(2)]));
    own.extend(notes.data());
    let g = &mut m.index.groups[0];
    let begin = g.raw_size;
    g.repeats = (0..TIMES).map(|k| Repeat { to: begin + (SOME << k), from: begin as i64, size: SOME << k }).collect();
    let notes_size = notes.data().len() as u64;
    g.opened = size + notes_size;
    (g.remakes[0].content, g.remakes[0].notes_size) = (size, notes_size);
    let n = own.len() as u32;
    g.blocks[0].pieces = vec![piece(0, n, n, 0)];
    m.payloads[0][0] = own;
    attack(m, ANYTHING)
}
/// Every byte of a long line is a stream of its own, and each of them needs the whole line with its filter. That makes hours of work of a small archive.
fn a_line_for_every_byte() -> Attack {
    const TIMES: u32 = 16;
    let line = 1 << 20;
    let lines = Lines { count: 2, size: line, step: 1 };
    // the second line has the filter that takes longest, and nothing is left of its dots
    let mut dots = vec![b'a'; lines.whole()];
    dots[..2].copy_from_slice(&[0, 4]);
    // a usual packer, all of the stream, one block of a byte as it is, and nothing that was not foretold
    let notes = vec![1, 8, 1, 4, 1, 0];
    let mut stream = vec![0; 6];
    assert!(replay::play(&notes, &[0], 0, &mut stream));
    let first = Remake { size: 6, content: 1, notes_size: notes.len() as u64, ..Default::default() };
    let mut m = one_file(1000);
    let g = &mut m.index.groups[0];
    let many = 1u64 << TIMES;
    let files = first.size * many;
    g.raw_size = files + 100;
    let begin = g.raw_size;
    let all_notes = begin + dots.len() as u64;
    let picture = Some(Picture { at: begin, lines });
    let from = |i: u64| begin + line as u64 + 2 + i.min(line as u64 - 2);
    g.remakes = (0..many - 2)
        .map(|i| Remake {
            to: first.size * i,
            from: from(i),
            picture,
            notes: all_notes + i * first.notes_size,
            ..first.clone()
        })
        .collect();
    let left = 2 * first.size;
    let size = first.notes_size;
    g.repeats =
        (0..TIMES).map(|k| Repeat { to: all_notes + (size << k), from: all_notes as i64, size: size << k }).collect();
    let whole_notes = size * (many - 2);
    g.repeats.last_mut().unwrap().size -= 2 * size;
    g.opened = dots.len() as u64 + whole_notes;
    let own = [&vec![b'x'; left as usize][..], &pattern(100), &dots, &notes].concat();
    let n = own.len() as u32;
    g.blocks[0].pieces = vec![piece(0, n, n, 0)];
    m.payloads[0][0] = own;
    let again: Bytes = (0..many - 2).flat_map(|_| stream.clone()).collect();
    m.index.items = vec![file_item("streams", 0, &again), file_item("more", files, &pattern(100))];
    attack(m, REFUSED)
}
/// A stream of a byte, and behind it 2^26 blocks with nothing in them. Its notes are two bytes again and again, so the archive has a few hundred bytes. All of it is right.
fn countless_blocks() -> Attack {
    const TIMES: u32 = 26;
    let many = 1usize << TIMES;
    // a usual packer, all of the stream; a block with a byte as it is, the empty ones, and nothing that was not foretold
    let mut first = ByteWriter::new();
    first.bytes(&[1, 8]);
    first.number(many as u64 + 2);
    first.bytes(&[0, 1]);
    let (first, pair, last) = (first.into_data(), [1, 0], [1 | 4, 0, 0]);
    // each of them has three bits that say what it is, and seven for its end
    let four = |of_last: u64| (0..4).map(|k| (2 | u64::from(k == 3) * of_last) << (10 * k)).sum::<u64>().to_le_bytes();
    let mut stream = vec![0, 1, 0, 0xfe, 0xff, b'x'];
    stream.extend(std::iter::repeat_n(&four(0)[..5], many / 4).flatten());
    stream.extend(&3u16.to_le_bytes());
    let mut m = one_file(100);
    let g = &mut m.index.groups[0];
    let size = stream.len() as u64;
    let begin = size + 100;
    let pairs = begin + 1 + first.len() as u64;
    let notes_size = (first.len() + 2 * many + last.len()) as u64;
    (g.raw_size, g.opened) = (begin, 1 + notes_size);
    g.remakes = vec![Remake { size, from: begin, content: 1, notes: begin + 1, notes_size, ..Default::default() }];
    g.repeats = (0..TIMES).map(|k| Repeat { to: pairs + (2 << k), from: pairs as i64, size: 2 << k }).collect();
    let own = [&pattern(100), &b"x"[..], &first, &pair, &last].concat();
    let n = own.len() as u32;
    g.blocks[0].pieces = vec![piece(0, n, n, 0)];
    m.payloads[0][0] = own;
    m.index.items = vec![file_item("stream", 0, &stream), file_item("more", size, &pattern(100))];
    attack(m, GOOD)
}
/// Letters in which so many streams have been opened as there is room for in the notes, all of them with nothing in them.
fn countless_streams() -> Attack {
    const MANY: u64 = 40_000_000;
    let mut m = one_file(100);
    let g = &mut m.index.groups[0];
    let (size, begin) = (1000, 1100);
    // base64 in a single line, and then nothing but zeros
    let mut first = ByteWriter::new();
    first.bytes(&[254, 0, 0]);
    first.number(MANY);
    let first = first.into_data();
    let notes_size = first.len() as u64 + 6 * MANY;
    (g.raw_size, g.opened) = (begin, 1 + notes_size);
    g.remakes = vec![Remake { size, from: begin, content: 1, notes: begin + 1, notes_size, ..Default::default() }];
    let zeros = begin + 1 + first.len() as u64;
    let mut done = 1000;
    while done < 6 * MANY {
        let more = done.min(6 * MANY - done);
        g.repeats.push(Repeat { to: zeros + done, from: zeros as i64, size: more });
        done += more;
    }
    let own = [&pattern(100), &b"x"[..], &first, &[0; 1000]].concat();
    let n = own.len() as u32;
    g.blocks[0].pieces = vec![piece(0, n, n, 0)];
    m.payloads[0][0] = own;
    m.index.items = vec![file_item("letters", 0, &[b'A'; 1000]), file_item("more", size, &pattern(100))];
    attack(m, REFUSED)
}
/// Notes can repeat themselves for hundreds of megabytes and take hardly any room in an archive. Whatever they claim, nobody makes a list that takes more than they do.
fn claims(_: &Desk, _: &mut Rng) {
    const MANY: usize = 1 << 22;
    let plays = |notes: &[u8], to: &mut [u8]| {
        faults::LARGE.allow(MANY / 2);
        let r = attempt_to(|| Ok(replay::play(notes, b"x", 0, to)));
        faults::LARGE.allow(usize::MAX);
        r
    };
    // streams within base64, each of six zeros, and then a single one with a slice for every zero: neither can be right
    for (what, first, claim) in
        [("streams", &[254, 0, 0][..], MANY / 6), ("slices", &[254, 0, 0, 1, 0, 100, 1, 0, 1], MANY)]
    {
        let mut notes = ByteWriter::new();
        notes.bytes(first);
        notes.number(claim as u64);
        notes.bytes(&vec![0; MANY]);
        let r = plays(notes.data(), &mut [0; 1000]);
        check(matches!(r, Ok(false)), format!("many {what} within letters: {r:?}"));
    }
    // a byte as it is, and as many blocks with nothing in them as there are pairs of bytes: that is right
    let count = MANY / 2;
    let mut notes = ByteWriter::new();
    notes.bytes(&[1, 8]);
    notes.number(count as u64 + 2);
    notes.bytes(&[0, 1]);
    notes.bytes(&[1, 0].repeat(count));
    notes.bytes(&[1 | 4, 0, 0]);
    let mut packed = vec![0; 6 + (10 * (count + 1)).div_ceil(8)];
    let r = plays(notes.data(), &mut packed);
    check(matches!(r, Ok(true)), format!("many blocks with nothing in them: {r:?}"));
    // three bits say what a block is, and seven that it ends
    let (four, last) = ((0..4).map(|k| 2u64 << (10 * k)).sum::<u64>().to_le_bytes(), 3u16.to_le_bytes());
    let good =
        packed[..6] == [0, 1, 0, 0xfe, 0xff, b'x'] && packed[6..].chunks(5).rev().skip(1).all(|x| *x == four[..5]);
    check(good && packed.ends_with(&last), "many blocks with nothing in them become something else");
}
fn petabyte() -> Attack {
    let mut m = one_file(1000);
    m.index.groups.push(Group { start: 1 << 50, ..Default::default() });
    m.payloads.push(Vec::new());
    m.index.items[0].size = 1 << 50;
    attack(m, REFUSED)
}
fn four_gigabytes() -> Attack {
    let mut m = one_file(100);
    let g = &mut m.index.groups[0];
    g.repeats.push(Repeat { to: 100, from: 100, size: (1 << 32) - 100 });
    g.raw_size = 1 << 32;
    attack(m, ANYTHING)
}
/// Copies of two bytes whose source is a place where very many copies of nothing are.
fn copies_of_nothing() -> Attack {
    const MANY: u64 = 1_000_000;
    let mut m = one_file(1000);
    let g = &mut m.index.groups[0];
    g.repeats = vec![Repeat { to: 1000, from: 999, size: 0 }; MANY as usize];
    g.repeats.push(Repeat { to: 1000, from: 999, size: 1 }); // this one has only one byte in front of it
    g.repeats.extend((1..MANY).map(|i| Repeat { to: 999 + 2 * i, from: 999, size: 2 }));
    g.raw_size = 999 + 2 * MANY - 2 + 2;
    m.index.items[0].size = g.raw_size;
    attack(m, ANYTHING)
}
/// Many dictionaries, and very many pieces to be asked whether they need one.
fn useless_dictionaries() -> Attack {
    let mut m = one_file(1000);
    let g = &mut m.index.groups[0];
    for _ in 0..300_000 {
        g.blocks.push(block_of(Codec::Dictionary, Lane::Text, Vec::new()));
    }
    m.payloads[0].resize(g.blocks.len(), Bytes::new());
    g.blocks[0].pieces.resize(1_500_000, piece(1000, 0, 0, 0));
    attack(m, ANYTHING)
}
/// A good archive with two files: the second one is made of many small parts of the first.
fn scattered_copies() -> Attack {
    const COPIES: usize = 60_000;
    const SIZE: usize = 128;
    let mut m = one_file(0);
    let mut rng = Rng::from(1);
    let first = COPIES * 2 * SIZE;
    let mut raw: Bytes = (0..first).map(|_| rng.number() as u8).collect();
    let mut order: Vec<usize> = (0..COPIES).collect();
    (1..COPIES).rev().for_each(|i| order.swap(i, rng.below(i + 1)));
    let g = &mut m.index.groups[0];
    for i in order {
        let from = i * 2 * SIZE;
        g.repeats.push(Repeat { to: raw.len() as u64, from: from as i64, size: SIZE as u64 });
        raw.extend_from_within(from..from + SIZE);
    }
    g.raw_size = raw.len() as u64;
    g.blocks.push(block_of(Codec::Stored, Lane::Stored, vec![piece(0, first as u32, first as u32, 0)]));
    m.payloads[0].push(raw[..first].to_vec());
    m.index.items = vec![file_item("first", 0, &raw[..first]), file_item("second", first as u64, &raw[first..])];
    attack(m, GOOD_IN_ALL_WAYS)
}
/// An LZ block full of short copies from two others, between which there are very many that add nothing to the lane: what
/// they restore comes from tables alone, and no file needs it.
fn empty_blocks() -> Attack {
    const EMPTY: usize = 300_000;
    const SIZE: u32 = 1 << 20;
    let mut m = one_file(0);
    m.index.items.clear();
    let content = vec![b'a'; SIZE as usize];
    let add = |m: &mut Model, name: &str, payload: Bytes| {
        let g = &mut m.index.groups[0];
        g.blocks.push(block_of(Codec::Lz, Lane::Code, vec![piece(g.raw_size, SIZE, SIZE, 0)]));
        m.payloads[0].push(payload);
        m.index.items.push(file_item(name, g.raw_size, &content));
        g.raw_size += u64::from(SIZE);
    };
    add(&mut m, "a", long_run(SIZE as usize, false));
    let g = &mut m.index.groups[0];
    for _ in 0..EMPTY {
        g.blocks.push(block_of(Codec::Lz, Lane::Code, vec![piece(g.raw_size, 1, 0, CODE)]));
        g.raw_size += 1;
    }
    m.payloads[0].resize(1 + EMPTY, Bytes::new());
    add(&mut m, "b", long_run(SIZE as usize, false));
    // each copy takes the last byte of the first block and the first of the second
    let copy = |at| Sequence { literals: 0, length: 2, distance: SIZE + at + 1 };
    let end = Sequence { literals: 0, length: 0, distance: 0 };
    let list: Vec<Sequence> = (0..SIZE).step_by(2).map(copy).chain([end]).collect();
    let payload = Matched::coded(write_sequences(&content, &list)).join();
    add(&mut m, "c", payload);
    attack(m, GOOD_IN_ALL_WAYS)
}
/// A good archive of a quarter gigabyte that has as many sequences as fit.
fn countless_sequences() -> Attack {
    const BLOCKS: usize = 64;
    let n = lz::MAX_BLOCK;
    let mut m = one_file(0);
    let g = &mut m.index.groups[0];
    for i in 0..BLOCKS {
        g.blocks.push(block_of(Codec::Lz, Lane::Code, vec![piece((i * n) as u64, n as u32, n as u32, 0)]));
    }
    g.raw_size = (BLOCKS * n) as u64;
    m.payloads[0] = vec![long_run(n, true); BLOCKS];
    m.index.items = vec![file_item("a", 0, &vec![b'a'; BLOCKS * n])];
    attack(m, GOOD)
}
/// Groups that are one big piece each: every thread that ever restores one keeps memory for it.
fn big_pieces() -> Model {
    const SIZE: usize = 256 << 20;
    const SHORTEST: usize = 2040;
    const MOST: usize = SHORTEST + (54 << 12) + 4095;
    // escape and shortest repeat, sixteen bytes, then the longest repeats there are
    let mut text = vec![0, (SHORTEST / 8) as u8];
    text.extend([b'a'; 16]);
    let mut at = 16;
    while at + MOST <= SIZE {
        text.extend([0, 255, 63, 63]);
        at += MOST;
    }
    while at + SHORTEST + 199 <= SIZE {
        text.extend([0, 200]);
        at += SHORTEST + 199;
    }
    text.resize(text.len() + SIZE - at, b'a');
    let payload = sort_block(&text, 1, Codec::Sorted);
    let checksum = hash_bytes(&vec![b'a'; SIZE]);
    let mut m = Model::default();
    for i in 0..40u64 {
        let start = i * SIZE as u64;
        let pieces = vec![piece(0, SIZE as u32, text.len() as u32, REPEATS)];
        let blocks = vec![block_of(Codec::Sorted, Lane::Text, pieces)];
        m.index.groups.push(Group { start, raw_size: SIZE as u64, blocks, ..Default::default() });
        m.payloads.push(vec![payload.clone()]);
        let f = Item { path: i.to_string(), start, size: SIZE as u64, checksum, ..Default::default() };
        m.index.items.push(f);
    }
    m
}
/// Unlocking this takes minutes, if anybody tries.
fn slow_password() -> Attack {
    let lie = |p: Part| {
        if let Part::Header(h) = p {
            *h = Header { rounds: 100_000_000, ..h.clone() };
        }
    };
    Attack { lie: Box::new(lie), ..attack(Model { password: "x".into(), ..one_file(100) }, ANYTHING) }
}
/// Goes through all of an archive that is too big to be extracted.
fn only_test(desk: &Desk, mut m: Model) {
    let file = write(&mut m, &mut honestly);
    note(format!("archive of {} bytes", file.len()));
    save_file(&desk.archive, &file);
    begin_case();
    note("open");
    if let Ok(a) = open_with(&desk.archive, "") {
        note("test");
        let r = a.check();
        check(matches!(code(&r), None | Some(Errc::Corrupt)), format!("test ends with {}", full(&r)));
    }
    end_case();
}
/// A good archive after very many small updates. Too many files to extract: they are only tested.
fn small_groups(desk: &Desk, _: &mut Rng) {
    let mut m = Model::default();
    for i in 0..50_000u64 {
        let content = vec![i as u8];
        let blocks = vec![block_of(Codec::Stored, Lane::Stored, vec![piece(0, 1, 1, 0)])];
        m.index.groups.push(Group { start: i, raw_size: 1, blocks, ..Default::default() });
        m.index.items.push(file_item(i.to_string(), i, &content));
        m.payloads.push(vec![content]);
    }
    only_test(desk, m);
}
/// Some files have had other checksums from the start, as if the memory of the PC that has packed them was not good. The archive is as it was made then, and that is what people hear, not that it is damaged or that their own PC may be
/// faulty.
fn wrong_from_the_start(desk: &Desk, rng: &mut Rng) {
    let (mut m, mut start, mut wrong) = (Model::default(), 0, Vec::new());
    for i in 0..20 {
        let content = pattern(1000 + 100 * i);
        let size = content.len() as u64;
        let blocks = vec![block_of(Codec::Stored, Lane::Stored, vec![piece(0, size as u32, size as u32, 0)])];
        m.index.groups.push(Group { start, held: start, raw_size: size, blocks, ..Default::default() });
        let mut item = file_item(format!("{i:02}"), start, &content);
        if rng.one_in(4) {
            item.checksum ^= 1 << rng.below(64);
            wrong.push(item.path.clone());
        }
        m.index.items.push(item);
        m.payloads.push(vec![content]);
        start += size;
    }
    check(!wrong.is_empty(), "nothing was wrong");
    are_named(desk, m, &wrong);
    // or something else has been put in place of the contents that a packed file is made of again: a single bit, or all of it
    let content = pattern(5000);
    for is_little in [true, false] {
        let mut m = made_again(&content, 0);
        let there = &mut m.payloads[0][0][100..][..content.len()];
        if is_little {
            there[rng.below(content.len())] ^= 1 << rng.below(8);
        } else {
            there.reverse();
        }
        are_named(desk, m, &["stream".into()]);
    }
}
fn are_named(desk: &Desk, mut m: Model, wrong: &[String]) {
    save_file(&desk.archive, &write(&mut m, &mut honestly));
    begin_case();
    let to = desk.out.join("wrong");
    let a = open_with(&desk.archive, "").unwrap_or_else(|e| panic!("{}", full(&e)));
    let ways: [(&str, &dyn Fn() -> Result<Stats>); 2] =
        [("test", &|| a.test(NO_PROGRESS, &StopToken::new())), ("extract", &|| a.extract_all(&to))];
    for (way, look) in ways {
        let Ok(r) = look() else {
            check(false, format!("{way} fails"));
            continue;
        };
        let mut names: Vec<String> =
            r.skipped.iter().map(|x| x.path.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
        names.sort();
        check(names == wrong, format!("{way}: {names:?} were named, not {wrong:?}"));
        let is_said = r.skipped.iter().all(|x| x.reason.detail.contains("already damaged when the archive was made"));
        check(is_said && !r.memory_fails, format!("{way}: {:?}, {}", r.skipped, r.memory_fails));
    }
    end_case();
}

// ---- names and places

/// Names that mean something else to Windows, or lead elsewhere.
fn names(desk: &Desk, rng: &mut Rng) {
    #[rustfmt::skip]
    const NAMES: [&str; 84] = [
        "../up", "a/../../up", "..", ".", "/up", "//up", "a//b", "a/", "..\\up", "\\up", "C:up", "C:/up", "C:\\up", "\\\\?\\C:\\up",
        "\\\\.\\pipe\\up", "//localhost/c$/up", "... ", ".. ", " ..", "..\u{a0}", ". .", "a/.. /b", "a/.. ./b", "...", "a/.../b",
        "\u{ff0e}\u{ff0e}/up", "\u{ff0e}\u{ff0e}\u{ff0f}\u{ff0e}\u{ff0e}/up", "\u{2024}\u{2024}/up", "..\u{2215}up", "file:stream",
        "file::$DATA", ":up", "file:Zone.Identifier", "con", "CON", "nul", "NUL.txt", "nul .txt", "aux", "prn.tar.gz", "com1",
        "COM\u{b9}", "com\u{b2}.txt", "lpt9", "conin$", "CONOUT$", "clock$", "con /x", "nul/x", "trailing.", "trailing ",
        "trailing. . .", "a ./b", "a./b.", "tab\there", "line\nend", "zero\0byte", "a*b", "a?b", "a|b", "a<b", "a>b", "a\"b",
        "\u{202e}gpj.log", "\u{fffd}", "\u{fffe}", "\u{ffff}", "$MFT", "desktop.ini", "LONGNA~1.TXT", "~", "%TEMP%", "-rf", "&calc",
        "\u{feff}bom", "\u{200b}", "\u{1f600}",
        // what Linux has in names that Windows does not take
        "\u{f02e}\u{f02e}/up", "\u{f02e}\u{f02e}\u{f02f}up", "\u{f02f}up", "\u{f000}", "\u{f03a}", "\u{f0ff}\u{f05c}", "x\u{f07f}",
    ];
    const TWINS: [(&str, &str); 7] =
        [("x", "x"), ("x", "X"), ("x", "x/y"), ("x/y", "x"), ("X/y", "x"), ("x.", "x_"), ("x /y", "x_/y")];
    let mut names: Vec<String> = NAMES.map(String::from).into();
    names.extend([255, 256, 32_000].map(|n| "x".repeat(n)));
    names.push("x".repeat(250) + "/" + &"y".repeat(250));
    names.push((0..200).map(|i| format!("folder {i}/")).collect::<String>() + "at the bottom");
    let before = story();
    let start = Instant::now();
    if options().quick {
        // it only gets to some of them, others with every seed
        (1..names.len()).rev().for_each(|i| names.swap(i, rng.below(i + 1)));
    }
    let short = |n: &str| format!("{:?}", n.chars().take(60).collect::<String>());
    for n in &names {
        for folder in [false, true] {
            if enough(start, 0.8) {
                break;
            }
            let kind = if folder { ", a folder" } else { "" };
            begin_story(&format!("{before}; {}{kind}", short(n)));
            let mut m = one_file(300);
            m.index.items[0].path = n.clone();
            if folder {
                m.index.items[0] = Item { path: n.clone(), folder: true, ..Default::default() };
            }
            desk.try_everything(&write(&mut m, &mut honestly), "", rng, IN_ALL_WAYS);
        }
    }
    // whatever create() accepts, open() has to accept as well: a single bad name must not make everything unreadable
    for n in &names {
        if enough(start, 1.1) {
            break;
        }
        begin_story(&format!("{before}; creating {}", short(n)));
        let source = desk.more.join("added.txt");
        let inputs = [input(&source, "good"), input(&source, n)];
        note("create");
        if make(&desk.archive, &inputs, &CreateOptions::default()).is_ok() {
            note("open");
            check(open_with(&desk.archive, "").is_ok(), "create makes an archive that cannot be opened");
        }
    }
    // the same place more than once: as files, as folders, in other letters
    for (a, b) in TWINS {
        begin_story(&format!("{before}; {a:?} and {b:?}"));
        let (mut m, mut more) = (one_file(300), one_file(400));
        let (mut g, mut f) = (more.index.groups.remove(0), more.index.items.remove(0));
        (g.start, f.start, f.path) = (300, 300, b.into());
        m.index.items[0].path = a.into();
        m.index.items.push(f);
        m.index.groups.push(g);
        m.payloads.append(&mut more.payloads);
        desk.try_everything(&write(&mut m, &mut honestly), "", rng, IN_ALL_WAYS);
    }
}

/// A file that is replaced may have another name elsewhere, or lead there. What it is there must stay as it was.
fn links(desk: &Desk, _: &mut Rng) {
    save_file(&desk.archive, &write(&mut one_file(300), &mut honestly));
    let (link, there) = (desk.out.join("file"), desk.more.join("precious"));
    let precious = [b'p'; 100];
    for hard in [true, false] {
        save_file(&there, &precious);
        let made = if hard { fs::hard_link(&there, &link).is_ok() } else { link_to_file(&there, &link) };
        let kind = if hard { "hard" } else { "symbolic" };
        note(format!("{kind} link{}", if made { "" } else { " is not possible here" }));
        if !made {
            continue;
        }
        let Ok(a) = open_with(&desk.archive, "") else { continue };
        note("extract");
        let r = a.extract_all(&desk.out);
        let complete = r.is_ok_and(|s| s.skipped.is_empty());
        check(complete, "a link in the way keeps a file from being extracted");
        let kept = fs::read(&there).is_ok_and(|b| b == precious);
        check(kept, "extracting changes a file outside through a link");
        clear(&desk.out);
    }
    fs::remove_file(there).unwrap();
}

enum What<'a> {
    File,
    Folder,
    Link(&'a str),
}
/// An archive of files that all have something else in them.
fn archive_of(list: &[(&str, What)]) -> Model {
    let mut m = Model::default();
    let mut start = 0;
    for (i, (path, what)) in list.iter().enumerate() {
        let content = match what {
            What::File => pattern(300 + i),
            What::Folder => {
                m.index.items.push(Item { path: path.to_string(), folder: true, ..Default::default() });
                continue;
            }
            What::Link(to) => to.as_bytes().to_vec(),
        };
        let n = content.len() as u32;
        let blocks = vec![block_of(Codec::Stored, Lane::Stored, vec![piece(0, n, n, 0)])];
        m.index.groups.push(Group { start, raw_size: n.into(), blocks, ..Default::default() });
        let attributes = if matches!(what, What::Link(_)) { HAS_MODE | A_LINK } else { 0 };
        m.index.items.push(Item { attributes, ..file_item(*path, start, &content) });
        m.payloads.push(vec![content]);
        start += u64::from(n);
    }
    m
}
/// Links that archives bring may lead anywhere, but nothing may go through them, and what is there must stay as it is.
fn links_inside(desk: &Desk, rng: &mut Rng) {
    use What::*;
    let outside = desk.more.join("outside");
    fs::create_dir_all(outside.join("deep")).unwrap();
    save_file(&outside.join("precious"), &[b'p'; 100]);
    let whole = outside.to_string_lossy().into_owned();
    let before = story();
    for to in [&whole, "../more/outside", "./../more//outside/deep/..", "../../box/more/outside"] {
        let file = format!("{to}/precious");
        let cases = [
            vec![vec![("x", Link(to))], vec![("x/precious", File), ("x/new", File), ("x/deep", Folder)]],
            vec![vec![("x", Link(to))], vec![("x", Folder), ("x/deep/new", Link("nowhere"))]],
            vec![vec![("x/y", Link(to))], vec![("x/y/precious", File), ("x/z", File)], vec![("x/y", File)]],
            vec![vec![("x", Link(&file))], vec![("x", File)], vec![("x", Link(&file))], vec![("x", Folder)]],
            vec![vec![("x", Link(to)), ("x/precious", File), ("x/new", File)]],
            vec![vec![("x/new", File), ("x", Link(to))], vec![("x", Link(to)), ("x/new", Link(&file))]],
            vec![vec![("x", Link("y")), ("y", Link(to))], vec![("x/precious", File), ("y/new", File)]],
            vec![vec![("x", Link("."))], vec![("x/../../more/outside/new", File), ("x/x/new", File)]],
        ];
        for (n, steps) in cases.iter().enumerate() {
            begin_story(&format!("{before}; case {n} to {}", if to == whole { "the whole path" } else { to }));
            for list in steps {
                save_file(&desk.archive, &write(&mut archive_of(list), &mut honestly));
                let Ok(a) = open_with(&desk.archive, "") else { continue };
                note("extract");
                let o = ExtractOptions { restore_attributes: true, threads: options().threads, ..Default::default() };
                let r = a.extract(&[], &desk.out, &o, NO_PROGRESS, &StopToken::new());
                check(r.is_ok(), format!("extracting fails: {}", full(&r)));
            }
            let kept = fs::read(outside.join("precious")).is_ok_and(|b| b == [b'p'; 100]);
            let there = (names_in(&outside).len(), names_in(&outside.join("deep")).len());
            check(kept && there == (2, 0), "extracting changes something outside through a link");
            clear(&desk.out);
        }
    }
    // all of them at once, in every way
    let list =
        [("a", Link(&whole)), ("b/c", Link("../a")), ("d", File), ("e", Link("")), ("f", Link("d")), ("g", Folder)];
    desk.try_everything(&write(&mut archive_of(&list), &mut honestly), "", rng, IN_ALL_WAYS);
    clear(&outside);
    fs::remove_dir(outside).unwrap();
}

/// Files from an archive that came from the internet carry the same mark, whatever the archive looks like.
fn web_mark(desk: &Desk, _: &mut Rng) {
    const MARK: &str = "[ZoneTransfer]\r\nZoneId=3\r\nReferrerUrl=https://example.com/\r\nHostUrl=https://example.com/";
    let of = |p: &std::path::Path| std::path::PathBuf::from(format!("{}:Zone.Identifier", p.to_string_lossy()));
    let is_marked = |p: &std::path::Path| fs::read_to_string(of(p)).is_ok_and(|s| s.contains("ZoneId=3"));
    let marked = |name: &str| is_marked(&desk.out.join(name));
    if !cfg!(windows) {
        return println!("  only Windows has it");
    }
    let before = story();
    for length in [0, 10, 3900, 4096, 10_000] {
        begin_story(&format!("{before}; with an address of {length} letters"));
        let mut m = one_file(300);
        m.index.items.push(file_item("empty", 0, &[]));
        save_file(&desk.archive, &write(&mut m, &mut honestly));
        fs::write(of(&desk.archive), MARK.to_string() + &"a".repeat(length) + "\r\n").unwrap();
        note("open");
        let a = open_with(&desk.archive, "");
        if !check(a.is_ok(), "the archive does not open") {
            continue;
        }
        note("extract");
        check(a.unwrap().extract_all(&desk.out).is_ok(), "extract fails");
        check(marked("file"), "a file from the internet has lost its mark");
        check(marked("empty"), "an empty file from the internet has lost its mark");
        clear(&desk.out);
    }
    for mut a in [hole_as_file(100), gap_as_file(), lane_nobody_reads()] {
        begin_story(&format!("{before}; content that is not there"));
        save_file(&desk.archive, &write(&mut a.model, &mut honestly));
        fs::write(of(&desk.archive), MARK).unwrap();
        if let Ok(a) = open_with(&desk.archive, "") {
            _ = a.extract_all(&desk.out);
            for name in names_in(&desk.out) {
                check(marked(&name), format!("{name:?} is there without a mark"));
            }
        }
        clear(&desk.out);
    }
    // changing the archive must not wash it clean
    begin_story(&format!("{before}; after an update"));
    save_file(&desk.archive, &write(&mut one_file(300), &mut honestly));
    fs::write(of(&desk.archive), MARK).unwrap();
    let u = UpdateRequest { comment: Some("new".into()), ..Default::default() };
    check(change(&desk.archive, &u, &CreateOptions::default()).is_ok(), "update fails");
    check(is_marked(&desk.archive), "the archive has lost its mark in an update");
    fs::remove_file(&desk.archive).unwrap();
}

/// Archives that unpack themselves lie behind a program. Its header says how long it is, and there may be settings in between.
fn broken_programs(desk: &Desk, rng: &mut Rng) {
    let archive = write(&mut one_file(3000), &mut honestly);
    let before = story();
    for i in 0..if options().quick { 60 } else { 600 } {
        begin_story(&format!("{before}; program {i}"));
        let mut all = program(0x1000 + rng.below(3000), if rng.one_in(2) { MARK_OF_FURL } else { "" });
        // header at, machine, sections, size of the optional header, its kind, signature, of the section: size, begin
        const FIELDS: [(usize, usize); 9] =
            [(60, 4), (132, 2), (134, 2), (148, 2), (152, 2), (296, 4), (300, 4), (408, 4), (412, 4)];
        let changes = if i == 0 { 0 } else { rng.below(4) };
        for _ in 0..changes {
            let (at, n) = *rng.pick(&FIELDS);
            let mut old = [0; 8];
            old[..n].copy_from_slice(&all[at..at + n]);
            let new = odd_number(u64::from_le_bytes(old), rng);
            all[at..at + n].copy_from_slice(&new.to_le_bytes()[..n]);
            note(format!("{new} at {at}"));
        }
        let mut honest = changes == 0;
        if rng.one_in(2) {
            let text = "open=file\nnew=1\n";
            let mut size = text.len() as u32;
            if rng.one_in(2) {
                size = odd_number(size.into(), rng) as u32;
            }
            note(format!("settings of {size} bytes"));
            all.extend_from_slice(b"FURLSET\x1a");
            all.extend_from_slice(&size.to_le_bytes());
            all.extend_from_slice(text.as_bytes());
        }
        all.extend_from_slice(&archive);
        if rng.one_in(6) {
            all.truncate(rng.below(all.len()));
            note(format!("cut off at {}", all.len()));
            honest = false;
        }
        desk.try_everything(&all, "", rng, if honest { GOOD_IN_ALL_WAYS } else { ANYTHING });
        let file = desk.more.join("a.exe");
        save_file(&file, &all);
        note("settings");
        let open = settings_of(&file).open;
        check(open.is_empty() || open == "file", format!("something else is to be opened: {open:?}"));
        check(is_archive(&file) || !honest, "a program with an archive is not known as one");
        fs::remove_file(&file).unwrap();
    }
}

// ---- files that make trouble when they are packed

/// Fills memory with junk that the next one gets who asks for about as much: nobody may rely on it being empty.
fn leave_junk(n: usize) {
    memory::trim();
    let mut junk = furl_engine::base::Buffer::<u8>::with_size(n);
    junk.fill(0xdd);
}
/// What the archive has, by the numbers that are the names in "in"; nothing if it is not in order.
fn content_of(desk: &Desk, most: usize) -> Option<std::collections::BTreeMap<usize, Bytes>> {
    note("open");
    let a = open_with(&desk.archive, "");
    if !check(a.is_ok(), "the archive cannot be opened") {
        return None;
    }
    let a = a.unwrap();
    leave_junk(most + 64);
    note("test");
    if !check(a.check().is_ok(), "files are damaged because others could not be read") {
        return None;
    }
    let mut there = std::collections::BTreeMap::new();
    for (i, e) in a.entries().iter().enumerate().filter(|(_, e)| !e.is_folder()) {
        leave_junk(most + 64);
        note("read");
        let r = a.whole(i);
        if check(r.is_ok(), "a file cannot be read") {
            there.insert(e.path["in/".len()..].parse().unwrap(), r.unwrap());
        }
    }
    Some(there)
}
/// Files that cannot be read leave holes behind. All others have to come out again, even if they repeat what was to be
/// where the holes are. And when an archive is brought up to date, the old version of such a file has to stay.
fn unreadable(desk: &Desk, rng: &mut Rng) {
    let mut c = Content::new("unreadable");
    c.rng = Rng::from(rng.number());
    let before_all = story();
    let start = Instant::now();
    for round in 0..100 {
        if enough(start, 1.0) {
            break;
        }
        begin_story(&format!("{before_all}; round {round}"));
        let folder = Inputs::new(desk);
        // zeros, like what a hole is filled with
        let mut parts = vec![vec![0; 1 + rng.size(100_000)]];
        for _ in 0..4 {
            let size = 1 + rng.size(300_000);
            parts.push(c.any(size));
        }
        parts.push(c.make(Kind::Packed, 300_000));
        if round % 5 == 0 {
            parts.push(c.make(Kind::Random, 5_000_000)); // read in several slices
        }
        let mut files = vec![Bytes::new(); 3 + rng.below(8)];
        let (mut locks, mut closed) = (Vec::<Lock>::new(), 0);
        let put = |file: &mut Bytes, i: usize, locks: &mut Vec<Lock>, closed: &mut usize, rng: &mut Rng| {
            file.clear();
            for _ in 0..1 + rng.below(4) {
                let p = rng.pick(&parts).clone();
                let from = if rng.one_in(3) { below(rng, p.len()) } else { 0 };
                file.extend_from_slice(&p[from..]);
            }
            let path = folder.join(i.to_string());
            save_file(&path, file);
            match rng.below(5) {
                // nobody else may open it ...
                0 => {
                    locks.push(lock(&path));
                    *closed += 1;
                }
                // ... or read a part of it
                1 => locks.extend(lock_part(&path, below(rng, file.len()))),
                _ => {}
            }
        };
        for (i, file) in files.iter_mut().enumerate() {
            put(file, i, &mut locks, &mut closed, rng);
        }
        let most: usize = files.iter().map(Vec::len).sum();
        let level = *rng.pick(&[Level::Fast, Level::Balanced, Level::Maximum]);
        let o = CreateOptions { level, threads: options().threads, ..Default::default() };
        let _small = rng.one_in(2).then(|| SmallGroups::of(1)); // some of which copy from others
        let inputs = [input(folder.as_path(), "in")];
        // Locked parts of big files only matter on disks where files are not mapped into memory.
        note(format!("{} files, {} of them locked", files.len(), locks.len()));
        let made = {
            let _unmapped = Unmapped::if_(rng.one_in(2));
            note("create");
            make(&desk.archive, &inputs, &o)
        };
        let count = std::mem::take(&mut locks).len();
        let Ok(made) = &made else {
            check(false, format!("create fails because of files that cannot be read: {}", full(&made)));
            continue;
        };
        let left_out = made.skipped.len();
        check((closed..=count).contains(&left_out), format!("{left_out} files are left out"));
        let Some(before) = content_of(desk, most) else { continue };
        for (i, b) in &before {
            check(*b == files[*i], format!("file {i} comes back as something else"));
        }
        let all_told = before.len() + left_out == files.len();
        check(all_told, "files are neither there nor reported as left out");

        for (i, file) in files.iter_mut().enumerate() {
            if rng.one_in(2) {
                put(file, i, &mut locks, &mut closed, rng);
            }
        }
        note(format!("newer versions, {} of them locked", locks.len()));
        note("update");
        let updated = change(&desk.archive, &UpdateRequest { add: inputs.into(), ..Default::default() }, &o);
        drop(locks);
        let Some(after) = content_of(desk, files.iter().map(Vec::len).sum::<usize>().max(most)) else { continue };
        let skipped = updated.as_ref().map(|u| u.skipped.len());
        for (i, b) in &before {
            let Some(now) = after.get(i) else {
                check(false, format!("an update has lost file {i}"));
                continue;
            };
            if *now != files[*i] {
                check(now == b, format!("file {i} is neither the old one nor the new one"));
                check(skipped.as_ref() != Ok(&0), "an old version stays without a word");
            }
        }
        match skipped {
            Ok(n) => check(after.len() + n >= files.len(), "new files are missing without a word"),
            Err(_) => check(after == before, "an update that failed has changed something"),
        };
    }
}

/// Other programs write to files while they are packed. What gets into the archive is a matter of luck, but it has to be
/// what its checksum says.
fn busy_files(desk: &Desk, rng: &mut Rng) {
    let folder = Inputs::new(desk);
    let mut c = Content::new("busy");
    c.rng = Rng::from(rng.number());
    let data = [c.make(Kind::Table, 3_000_000), c.make(Kind::Packed, 3_000_000)].concat();
    for name in ["changing", "shrinking", "growing", "coming and going"] {
        save_file(&folder.join(name), &data);
    }
    let stop = AtomicBool::new(false);
    let seed = rng.number();
    thread::scope(|s| {
        s.spawn(|| {
            let mut r = Rng::from(seed);
            let open = |name: &str| File::options().write(true).open(folder.join(name)).unwrap();
            let put = |f: &File, at: usize, n: usize, r: &mut Rng| {
                let from = r.below(data.len() - n);
                write_at(f, at as u64, &data[from..from + n]);
            };
            let (changing, shrinking, growing) = (open("changing"), open("shrinking"), open("growing"));
            let mut size = data.len();
            for n in 0u64.. {
                if stop.load(Relaxed) {
                    break;
                }
                let at = r.below(data.len() - 512);
                put(&changing, at, 512, &mut r);
                if n % 256 == 0 {
                    // cut off somewhere, then as long as before
                    _ = shrinking.set_len(r.below(data.len()) as u64);
                    put(&shrinking, data.len() - 100_000, 100_000, &mut r);
                }
                if n % 16 == 0 && size < 4 * data.len() {
                    put(&growing, size, 1000, &mut r);
                    size += 1000;
                }
                if n % 4096 == 0 {
                    let path = folder.join("coming and going");
                    _ = fs::remove_file(&path);
                    if let Ok(f) = File::options().write(true).create_new(true).open(&path) {
                        put(&f, 0, 1_000_000, &mut r);
                    }
                }
            }
        });
        let before = story();
        let start = Instant::now();
        for round in 0usize.. {
            if start.elapsed().as_secs() >= 8 || enough(start, 0.7) {
                break;
            }
            begin_story(&format!("{before}; round {round}"));
            let level = [Level::Fast, Level::Balanced, Level::Fast, Level::Maximum][round % 4];
            let o = CreateOptions { level, threads: options().threads, ..Default::default() };
            let made = {
                let _unmapped = Unmapped::if_(round % 2 != 0);
                // the files begin as the same, so that groups have much in common
                let _small = (round % 4 > 1).then(|| SmallGroups::of(3));
                note("create");
                make(&desk.archive, &[input(folder.as_path(), "in")], &o)
            };
            if !check(made.is_ok(), format!("create fails because files change: {}", full(&made))) {
                continue;
            }
            note("open");
            let a = open_with(&desk.archive, "");
            if check(a.is_ok(), "create makes an archive that cannot be opened") {
                note("test");
                let r = a.unwrap().check();
                let what = "a file that changed while it was packed is damaged in the archive";
                check(r.is_ok(), format!("{what}: {}", full(&r)));
            }
        }
        stop.store(true, Relaxed);
    });
}

/// What the standard level does depends on how large the files are, how much there is of them, and how much text. 0: as it is, 1: as for
/// large files, 2: as for large files with much text, 3: as for a large folder, if there are several groups.
fn choose_way(number: usize) {
    PATIENCE.file.store(if number % 4 != 0 { 0 } else { 48 << 10 }, Relaxed);
    PATIENCE.few.store(if number % 4 != 0 { 0 } else { 8 << 20 }, Relaxed);
    PATIENCE.text.store(if number % 4 == 2 { 0 } else { 64 << 20 }, Relaxed);
    PATIENCE.folder.store([2 << 20, 0, 0, u64::MAX][number % 4], Relaxed);
    PATIENCE.random.store(if number % 4 == 3 { 101 } else { 15 }, Relaxed);
    PATIENCE.share.store(if number % 2 == 0 { 1 } else { 4 }, Relaxed);
}
fn hard_to_pack(desk: &Desk, rng: &mut Rng) {
    there_and_back(desk, rng, 0.8, &|rng| {
        let _small = rng.one_in(3).then(|| SmallGroups::of(1 + rng.below(3) as u64));
        let size = |rng: &mut Rng| 1 + rng.size(5_000_000);
        ((0..1 + rng.below(3)).map(|_| hard_content(size(rng), rng)).collect(), _small)
    });
}
/// Several groups, most of them a single file, which come more than once: so they copy from each other, and from what is just being made.
fn twins(desk: &Desk, rng: &mut Rng) {
    there_and_back(desk, rng, 4.0, &|rng| {
        let mut files: Vec<Bytes> = Vec::new();
        for i in 0..3 + rng.below(5) {
            if i != 0 && rng.one_in(2) {
                let mut b = rng.pick(&files).clone();
                if rng.one_in(2) {
                    b.drain(..rng.below(b.len() / 2));
                    let at = rng.below(b.len());
                    b[at] = b[at].wrapping_add(1);
                }
                files.push(b);
            } else {
                files.push(hard_content(400_000 + rng.below(700_000), rng));
            }
        }
        (files, Some(SmallGroups::of(1)))
    });
}
/// Packs files, and everything has to come back as it was, by itself and in its place on the disk.
/// `seconds`: how long that goes on in a quick run.
fn there_and_back(
    desk: &Desk, rng: &mut Rng, seconds: f64, some: &dyn Fn(&mut Rng) -> (Vec<Bytes>, Option<SmallGroups>),
) {
    let before = story();
    let start = Instant::now();
    let mut longest = 0f64;
    let number = |e: &Entry| -> usize { e.path["in/".len()..e.path.len() - 4].parse().unwrap() };
    for round in 0..100 {
        if enough(start, seconds) {
            break;
        }
        begin_story(&format!("{before}; round {round}"));
        let folder = Inputs::new(desk);
        let (files, _small) = some(rng);
        for (i, b) in files.iter().enumerate() {
            save_file(&folder.join(format!("{i}{}", rng.pick(&[".txt", ".bin"]))), b);
        }
        choose_way(rng.below(4));
        let (level, threads) = (*rng.pick(&Level::ALL), 1 + rng.below(12) as u32);
        begin_case();
        let begin = Instant::now();
        note(format!("create, {level:?}"));
        let o = CreateOptions { level, threads, ..Default::default() };
        let made = make(&desk.archive, &[input(folder.as_path(), "in")], &o);
        longest = longest.max(begin.elapsed().as_secs_f64());
        end_case();
        if !check(made.is_ok(), "cannot be packed") {
            continue;
        }
        let Ok(a) = open_with(&desk.archive, "") else {
            check(false, "cannot be opened after packing");
            continue;
        };
        check(a.check().is_ok(), "is damaged after packing");
        for (i, e) in a.entries().iter().enumerate().filter(|(_, e)| !e.is_folder()) {
            check(a.whole(i).is_ok_and(|b| b == files[number(e)]), "comes back as something else");
        }
        // big files are made right in their places, in one or in several parts
        let usual = io::part_size();
        io::set_part_size(*rng.pick(&[256 << 10, 1 << 20, usual]));
        note("extract");
        begin_case();
        check(a.extract_all(&desk.out).is_ok(), "cannot be extracted");
        end_case();
        io::set_part_size(usual);
        for e in a.entries().iter().filter(|e| !e.is_folder()) {
            let same = fs::read(desk.out.join(&e.path)).is_ok_and(|b| b == files[number(e)]);
            check(same, "is extracted as something else");
        }
        clear(&desk.out);
    }
    choose_way(0);
    println!("  packing took {longest:.1} seconds at most");
}

// ---- when the system fails

/// Everything in a good archive with a file that is larger than what is free on the disk.
fn small_disk(desk: &Desk, _: &mut Rng) {
    const PART: u64 = 1024;
    const GROUP: u64 = 256 << 20;
    // without a mapping it would fill the disk before it gives up
    let probe = desk.out.join("probe");
    let mapped = |f: &io::File| matches!(Mapping::in_parts(f, 1 << 20), Ok(Some(_)));
    let mappable = io::File::create(&probe, true).is_ok_and(|f| mapped(&f));
    _ = fs::remove_file(&probe);
    let (true, Some(free)) = (mappable, free_space(&desk.out)) else {
        return println!("  this disk is not for it");
    };
    // groups of zeros: the first ones are stored, and everything else repeats what is in front of it
    let size = (free / GROUP + 40) * GROUP;
    let zeros = vec![0; HASH_LEAF];
    let mut m = Model::default();
    let repeats: Vec<Repeat> =
        (0..(GROUP / PART).ilog2()).map(|k| Repeat { to: PART << k, from: 0, size: PART << k }).collect();
    let block = block_of(Codec::Stored, Lane::Stored, vec![piece(0, PART as u32, PART as u32, 0)]);
    for start in (0..size).step_by(GROUP as usize) {
        let (blocks, repeats) = (vec![block.clone()], repeats.clone());
        m.index.groups.push(Group { start, raw_size: GROUP, blocks, repeats, ..Default::default() });
        m.payloads.push(vec![zeros[..PART as usize].to_vec()]);
    }
    let checksum = hash_combine(&vec![hash_leaf(&zeros, 0); size as usize / HASH_LEAF], size);
    m.index.items.push(Item { path: "huge".into(), size, checksum, ..Default::default() });
    save_file(&desk.archive, &write(&mut m, &mut honestly));
    drop(m);
    note("open");
    let a = open_with(&desk.archive, "");
    if !check(a.is_ok(), "a good archive does not open") {
        return;
    }
    begin_case();
    let stop = StopToken::new();
    let later = stop.clone();
    // if there is room after all, it must not be used up
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(10));
        later.stop();
    });
    note("extract");
    let r = a.unwrap().extract(&[], &desk.out, &ExtractOptions::default(), NO_PROGRESS, &stop);
    end_case();
    check(code(&r) == Some(Errc::DiskFull), format!("does not say that the disk is full: {}", full(&r)));
    check(names_in(&desk.out).is_empty(), "leaves something behind");
}

/// Memory runs out in one place or another. The engine may give up, but it has to say so, and to end.
fn no_memory(desk: &Desk, rng: &mut Rng) {
    let mut c = Content::new("memory");
    c.rng = Rng::from(rng.number());
    let mut m = one_file(100);
    // enough sorted blocks for teams of threads to go round their places more than once, and something of the rest
    let (text, program) = (c.make(Kind::Text, 1_000_000), c.make(Kind::Program, 1_000_000));
    let mut add = |codec, lane, content: &Bytes, payload: &Bytes| {
        let (g, n) = (&mut m.index.groups[0], content.len() as u32);
        g.blocks.push(block_of(codec, lane, vec![piece(g.raw_size, n, n, 0)]));
        m.payloads[0].push(payload.clone());
        m.index.items.push(file_item(g.blocks.len().to_string(), g.raw_size, content));
        g.raw_size += u64::from(n);
    };
    let (sorted, matched) = (sort_block(&text, 64, Codec::Sorted), Matched::plain(program.clone()).join());
    (0..16).for_each(|_| add(Codec::Sorted, Lane::Text, &text, &sorted));
    (0..4).for_each(|_| add(Codec::Lz, Lane::Code, &program, &matched));
    save_file(&desk.archive, &write(&mut m, &mut honestly));
    let opened = open_with(&desk.archive, "");
    if !check(opened.is_ok(), "the archive does not open") {
        return;
    }
    let opened = opened.unwrap();
    let before = story();
    let mut attempt = |what: &str, times: usize, f: &dyn Fn() -> Option<Errc>| {
        // first see how many there are, then let some of them fail
        memory::trim();
        let kinds = [("large", &faults::LARGE), ("little", &faults::LITTLE)];
        kinds.iter().for_each(|(_, requests)| requests.begin(None, false));
        check(f().is_none(), format!("{what} fails with all the memory there is"));
        let all = kinds.map(|(_, requests)| requests.count().max(1));
        let start = Instant::now();
        for _ in 0..times {
            if enough(start, 0.08) {
                break;
            }
            let k = usize::from(rng.one_in(3));
            let (kind, requests) = kinds[k];
            let (which, forever) = (rng.below(all[k] as usize) as i64, rng.one_in(2));
            let more = if forever { ", and all that follow" } else { "" };
            begin_story(&format!("{before}; {what}, {kind} request {which} of {} for memory is refused{more}", all[k]));
            memory::trim(); // or it takes what others have left
            begin_case();
            requests.begin(Some(which), forever);
            let result = panic::catch_unwind(panic::AssertUnwindSafe(f));
            requests.begin(None, false);
            end_case();
            let Ok(result) = result else {
                check(false, "a panic gets out");
                continue;
            };
            // some requests are only for better speed, and a few are where the system reports another reason
            let sensible = matches!(result, None | Some(Errc::OutOfMemory | Errc::Io));
            check(sensible, format!("calls the archive bad: {result:?}"));
            let how = if result.is_none() { "succeeds" } else { "gives up" };
            count(format!("no memory, {what}: {how}"));
        }
        begin_story(&format!("{before}; {what} after that"));
        let after = f();
        check(after.is_none(), format!("{what} does not recover: {after:?}"));
    };
    let threads = options().threads;
    attempt("open", 400, &|| code(&open_with(&desk.archive, "")));
    attempt("test", 400, &|| code(&opened.check()));
    attempt("read", 400, &|| code(&opened.whole(3)));
    let o = ExtractOptions { threads, ..Default::default() };
    attempt("extract", 400, &|| code(&opened.extract(&[], &desk.out, &o, NO_PROGRESS, &StopToken::new())));
    let card = Pretended::card(Some(Mistake::None), 0, Program::GoesOn { note: None });
    attempt("test with a card", 400, &|| code(&opened.check()));
    drop(card);
    for (name, bytes) in crate::zpaq::good_ones(&text[..60_000]) {
        let path = desk.more.join("a.zpaq");
        save_file(&path, &bytes);
        let opened = open_with(&path, "").unwrap_or_else(|e| panic!("{name}: {}", full(&e)));
        attempt(&format!("open {name}"), 200, &|| code(&open_with(&path, "")));
        attempt(&format!("test {name}"), 200, &|| code(&opened.check()));
    }

    // No memory is no damage: whoever looks for what is left of a damaged archive must not call more of it lost.
    let (folder, damaged) = (Inputs::new(desk), desk.more.join("damaged.furl"));
    // Machine code alone: a program as a whole has all sorts of things in it, others with every build, and then the blocks are others as well.
    // What cannot be packed is cut into small files: how large blocks are depends on what else there is, and one of them has to belong to several files in any case.
    for i in 0..12 {
        let kind = [Kind::Random, Kind::Program, Kind::Text][i % 3];
        for part in if kind == Kind::Random { &["a", "b", "c"][..] } else { &[""] } {
            let content = match kind {
                Kind::Random => c.make(kind, 100_000),
                Kind::Program => c.code(300_000),
                _ => c.make(kind, 300_000),
            };
            save_file(&folder.join(format!("{i:02}{part}")), &content);
        }
    }
    // and one that is put together from another, so that the lists of the group become long
    let first = fs::read(folder.join("00a")).unwrap();
    let mut mosaic = Vec::new();
    for _ in 0..8000 {
        let at = c.rng.below(first.len() - 1500);
        mosaic.extend_from_slice(&first[at..at + 1500]);
    }
    save_file(&folder.join("12"), &mosaic);
    let made = make(&damaged, &[input(folder.as_path(), "in")], &CreateOptions { threads, ..Default::default() });
    let index = Container::open(&damaged, "", &StopToken::new()).map(|c| c.index);
    let (true, Ok(index)) = (made.is_ok(), index) else {
        check(false, "the archive to be damaged cannot be made");
        return;
    };
    let long = index.groups.iter().any(|g| g.repeats.len() > 6000);
    let mut bytes = fs::read(&damaged).unwrap();
    let blocks = || index.groups.iter().flat_map(|g| g.blocks.iter().map(move |b| (g.at + b.at, b)));
    // several files share it, and only one of them is lost
    let stored = blocks().find(|(_, b)| b.codec == Codec::Stored && b.size > 200_000);
    let packed = blocks().find(|(_, b)| !matches!(b.codec, Codec::Stored | Codec::Dictionary));
    for (at, b) in stored.into_iter().chain(packed) {
        bytes[at as usize + b.size as usize / 4] ^= 1;
    }
    save_file(&damaged, &bytes);
    let opened = open_with(&damaged, "").unwrap_or_else(|e| panic!("{}", full(&e)));
    let lost = |r: &Result<Stats>| -> Option<Vec<String>> {
        let bad = r.as_ref().ok()?.skipped.iter().filter(|x| x.reason.code == Errc::Corrupt);
        let mut names: Vec<_> = bad.map(|x| x.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
        names.sort();
        Some(names)
    };
    let right = lost(&opened.test(NO_PROGRESS, &StopToken::new())).unwrap_or_default();
    check(long && stored.is_some() && packed.is_some(), "the archive has not got what this is about");
    check((2..13).contains(&right.len()), format!("lost are {right:?}"));
    let judged = |r: Result<Stats>| match (lost(&r), r) {
        (None, r) => code(&r),
        (Some(names), Ok(r)) if names.len() < r.skipped.len() => {
            // some had no memory
            if names.iter().all(|x| right.contains(x)) { Some(Errc::OutOfMemory) } else { Some(Errc::Corrupt) }
        }
        (Some(names), _) => (names != right).then_some(Errc::Corrupt),
    };
    attempt("test of a damaged one", 400, &|| judged(opened.test(NO_PROGRESS, &StopToken::new())));
    let to = desk.out.join("damaged");
    attempt("extract a damaged one", 400, &|| {
        let r = opened.extract(&[], &to, &o, NO_PROGRESS, &StopToken::new());
        clear(&desk.out);
        judged(r)
    });
    // Nor is a disk that is away for a moment, unless people hear that it is the disk. An open archive remembers what was refused, so it is opened anew each time.
    let test = || {
        let opened = match open_with(&damaged, "") {
            Ok(a) => a,
            Err(e) => return Some(e.code),
        };
        let r = opened.test(NO_PROGRESS, &StopToken::new());
        let is_told = r.as_ref().is_ok_and(|r| r.disk_fails);
        let has_all = lost(&r).is_some_and(|names| right.iter().all(|x| names.contains(x)));
        if is_told && has_all { None } else { judged(r) }
    };
    faults::begin(READ, Fault::None);
    test();
    let calls = faults::end().calls;
    for which in 0..calls.min(400) {
        begin_story(&format!("{before}; test of a damaged one, call {which} of {calls} and the next fail"));
        begin_case();
        faults::begin(READ, Fault::Twice(which));
        let r = test();
        faults::end();
        end_case();
        check(r != Some(Errc::Corrupt), "a disk that is away for a moment makes other files count as lost");
        count(format!(
            "no disk for a moment, test of a damaged one: {}",
            if r.is_none() { "succeeds" } else { "gives up" }
        ));
    }
    drop(opened);
    _ = fs::remove_file(&damaged);

    // several threads look at what each of them has found
    let mut stream = c.make(Kind::Table, 12_000_000);
    stream.extend_from_within(..);
    let n = stream.len();
    stream.resize(n + SLACK, 0);
    let borders: Vec<usize> = (0..n).step_by(1 << 20).chain([n]).collect();
    attempt("look for distant repeats", 100, &|| {
        let look = |pool: Pool| unsafe {
            lz::FarIndex::new(&stream[..n], &borders, lz::Effort::Normal, &pool, Priority::Normal)
        };
        attempt_to(|| look(Pool::new(threads)?)).err().map(|e| e.into_error(&desk.archive).code)
    });
    drop(stream);

    // packing, with something for every lane
    let folder = Inputs::new(desk);
    for (name, kind) in [
        ("book.txt", Kind::Text),
        ("log.txt", Kind::Code),
        ("table", Kind::Table),
        ("lib.dll", Kind::Program),
        ("copies", Kind::Repeats),
        ("song.wav", Kind::Sound),
        ("noise", Kind::Random),
        ("photo", Kind::Dense),
        ("packed.zip", Kind::Packed),
    ] {
        save_file(&folder.join(name), &c.make(kind, 1_200_000));
    }
    let inputs = [input(folder.as_path(), "in")];
    let pack = |name: &str, level: Level| {
        let made = desk.more.join(name);
        let o = CreateOptions { level, threads, ..Default::default() };
        let r = make(&made, &inputs, &o);
        if r.is_err() {
            return code(&r);
        }
        let a = open_with(&made, "");
        a.as_ref().map_or_else(|e| Some(e.code), |a| code(&a.check()))
    };
    attempt("create, fast", 100, &|| pack("made.furl", Level::Fast));
    attempt("create", 100, &|| pack("made.furl", Level::Balanced));
    choose_way(1);
    attempt("create from large files", 100, &|| pack("made.furl", Level::Balanced));
    choose_way(2);
    attempt("create with much text", 100, &|| pack("made.furl", Level::Balanced));
    choose_way(0);
    attempt("create, thorough", 100, &|| pack("made.furl", Level::Maximum));
    for name in ["made.zip", "made.7z", "made.tar.gz", "made.tar.xz", "made.tar.bz2", "made.tar.zst"] {
        if !can_be_made(name) {
            continue;
        }
        attempt(name, 100, &|| pack(name, Level::Fast));
    }
    // groups that copy from each other, with what they need kept and restored again
    for name in ["book.txt", "lib.dll", "noise"] {
        fs::copy(folder.join(name), folder.join(format!("again {name}"))).unwrap();
    }
    {
        let _small = SmallGroups::of(2);
        attempt("create several groups", 100, &|| pack("made.furl", Level::Balanced));
        choose_way(1);
        attempt("create several groups from large files", 100, &|| pack("made.furl", Level::Balanced));
        choose_way(0);
        attempt("create several groups, thorough", 100, &|| pack("made.furl", Level::Maximum));
    }
    for keep in [u64::MAX, 0] {
        KEEP_AT_MOST.store(keep, Relaxed);
        let test = || {
            let a = open_with(desk.more.join("made.furl"), "");
            a.as_ref().map_or_else(|e| Some(e.code), |a| code(&a.check()))
        };
        attempt("test several groups", 100, &test);
    }
    KEEP_AT_MOST.store(u64::MAX, Relaxed);
    for name in names_in(&desk.more) {
        check(!name.ends_with(".tmp"), format!("{name} stays behind"));
        if name.starts_with("made.") {
            _ = fs::remove_file(desk.more.join(name));
        }
    }
    print_tally();
}

/// One call into the system fails, or one page of a mapped file. Whatever claims to have worked must be right, and
/// everything has to come to an end.
fn failing_system(desk: &Desk, rng: &mut Rng, archive: &str, alone: bool) {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    let mut c = Content::new("system");
    c.rng = Rng::from(rng.number());
    let folder = Inputs::new(desk);
    let made = desk.more.join(archive);
    let mut files = BTreeMap::<String, Bytes>::new();
    if alone {
        // One big file, which is packed from where it lies and extracted into its place, in several parts. Some of it
        // repeats what came long before.
        let kinds = [Kind::Text, Kind::Code, Kind::Table, Kind::Program, Kind::Sound, Kind::Random, Kind::Dense];
        let part: Bytes = kinds.iter().chain(&[Kind::Packed]).flat_map(|k| c.make(*k, 500_000)).collect();
        files.insert("in/all".into(), part.repeat(3));
    } else {
        for (name, kind, size) in [
            ("book.txt", Kind::Text, 900_000),
            ("log.txt", Kind::Code, 500_000),
            ("table", Kind::Table, 400_000),
            ("lib.dll", Kind::Program, 700_000),
            ("deep/song.wav", Kind::Sound, 300_000),
            ("deep/noise", Kind::Random, 300_000),
            ("photo", Kind::Dense, 700_000),
            ("packed.zip", Kind::Packed, 400_000),
        ] {
            files.insert(format!("in/{name}"), c.make(kind, size));
        }
        for i in 0..12 {
            let size = rng.size(5000);
            files.insert(format!("in/deep/er/{i}"), c.make(Kind::Text, size));
        }
        for name in ["book.txt", "lib.dll", "photo"] {
            files.insert(format!("in/later/{name}"), files[&format!("in/{name}")].clone());
        }
    }
    for (name, b) in &files {
        let p = io::local_path(&desk.more, name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        save_file(&p, b);
    }
    let inputs = [input(folder.as_path(), "in")];
    let threads = options().threads;
    let before = story();
    let start = Instant::now();
    let skipped = RefCell::new(Vec::<Skipped>::new());
    for round in 0..if options().quick { 1000 } else { 4 } {
        if enough(start, 0.7) {
            break;
        }
        let level = if round % 2 != 0 { Level::Balanced } else { Level::Fast };
        let o = CreateOptions { level, threads, ..Default::default() };
        let unmapped = round % 4 > 1;
        let way = if (round + round / 2) % 2 != 0 { 2 } else { 0 };
        choose_way(way);
        let small = round % 3 == 1;
        let _small = small.then(|| SmallGroups::of(2));
        KEEP_AT_MOST.store(if round % 2 == 0 { 0 } else { u64::MAX }, Relaxed);
        if !check(make(&made, &inputs, &o).is_ok(), "create fails") {
            return;
        }
        let way = format!("{way}{}", if small { ", small groups" } else { "" });
        let mut attempt =
            |what: &str, times: usize, access: u32, f: &dyn Fn() -> Option<Errc>, right: &dyn Fn() -> bool| {
                let paged = access != 0;
                let access = if paged { access } else { READ };
                let _off = Unmapped::if_(unmapped && !paged);
                faults::begin(access, Fault::None);
                f();
                let seen = faults::end();
                let all = if paged { seen.pages } else { seen.calls }.max(1);
                let begin = Instant::now();
                for _ in 0..times {
                    if enough(begin, 0.07) {
                        break;
                    }
                    clear(&desk.out);
                    let which = rng.below(all as usize) as i64;
                    let kind = if paged { "page" } else { "call" };
                    let how = if unmapped && !paged { ", nothing mapped" } else { "" };
                    begin_story(&format!("{before}; {level:?}, way {way}{how}; {what}, {kind} {which} fails"));
                    skipped.borrow_mut().clear();
                    begin_case();
                    faults::begin(access, if paged { Fault::Page(which) } else { Fault::Call(which) });
                    let r = panic::catch_unwind(panic::AssertUnwindSafe(f));
                    let seen = faults::end();
                    end_case();
                    note(if paged { "page" } else { seen.failed });
                    let Ok(r) = r else {
                        check(false, "a panic gets out");
                        continue;
                    };
                    let touched = !paged || seen.page_errors != 0;
                    let blames = matches!(r, Some(Errc::Corrupt | Errc::NotAnArchive));
                    check(!blames, format!("calls the archive bad when the system fails: {r:?}"));
                    if r.is_none() {
                        check(right(), "is wrong, though it was said to have worked");
                    }
                    let how = match r {
                        _ if !touched => "page not needed",
                        None => "works all the same",
                        _ => "gives up",
                    };
                    count(format!("{what}: {how}"));
                }
            };
        // what an archive says it has must be there, and what it does not have must have been reported
        let is_right = || {
            let Ok(a) = open_with(&made, "") else { return false };
            let there = a.entries().iter().filter(|e| !e.is_folder()).count();
            let same = |(i, e): (usize, &Entry)| {
                let b = &files[&e.path];
                let known = e.checksum != 0; // only in archives of our own
                e.size == b.len() as u64
                    && if known { e.checksum == hash_bytes(b) } else { a.whole(i).is_ok_and(|there| there == *b) }
            };
            a.check().is_ok()
                && a.entries().iter().enumerate().filter(|(_, e)| !e.is_folder()).all(same)
                && (there == files.len() || !skipped.borrow().is_empty())
        };
        let noted = |r: Result<Stats>| {
            let code = code(&r);
            *skipped.borrow_mut() = r.map(|s| s.skipped).unwrap_or_default();
            code
        };
        let pack = || noted(make(&made, &inputs, &o));
        attempt("create", 60, 0, &pack, &is_right);
        attempt("create", 60, WRITE, &pack, &is_right);
        if alone {
            attempt("create", 60, READ, &pack, &is_right);
        }
        for name in names_in(&desk.more).iter().filter(|n| n.ends_with(".tmp")) {
            _ = fs::remove_file(desk.more.join(name)); // if it was the deleting that failed
        }
        if !check(make(&made, &inputs, &o).is_ok(), "create fails") {
            return;
        }
        choose_way(0);
        let a = open_with(&made, "");
        if !check(a.is_ok(), "the archive does not open") {
            return;
        }
        let a = a.unwrap();
        let is_there = |e: &Entry| {
            let p = io::local_path(&desk.out, &e.path);
            // reported as left out, itself or a folder it lies in
            skipped.borrow().iter().any(|s| plain(&p).starts_with(&plain(&s.path)))
                || fs::read(&p).is_ok_and(|b| b == files[&e.path])
        };
        let extracted = || a.entries().iter().filter(|e| !e.is_folder()).all(is_there);
        let x = ExtractOptions { threads, ..Default::default() };
        let unpack = || noted(a.extract(&[], &desk.out, &x, NO_PROGRESS, &StopToken::new()));
        let fine = || true;
        attempt("open", 20, 0, &|| code(&open_with(&made, "")), &fine);
        // a disk that fails is no damage, as long as people hear that it is the disk
        let test = || match a.test(NO_PROGRESS, &StopToken::new()) {
            Ok(r) if r.disk_fails => Some(Errc::Io),
            Ok(r) => r.skipped.first().map(|x| x.reason.code),
            Err(e) => Some(e.code),
        };
        attempt("test", 60, 0, &test, &fine);
        attempt("extract", 60, 0, &unpack, &extracted);
        attempt("extract", 100, WRITE, &unpack, &extracted);
    }
    choose_way(0);
    KEEP_AT_MOST.store(u64::MAX, Relaxed);
    _ = fs::remove_file(&made);
    print_tally();
}

/// Archives with very many files, of others and of our own. All lists that grow with their number are longer here than
/// what anybody may ask for without being prepared for a refusal.
fn many_files(desk: &Desk, _: &mut Rng) {
    const THERE: usize = 100_000;
    const PACKED: usize = 20_000;
    let name = |i: usize| format!("{}/a file with the number {i}.txt", i % 100);
    let use_it = |file: &std::path::Path, files: usize| {
        begin_case();
        note("open");
        let a = open_with(file, "");
        if !check(a.is_ok(), format!("does not open: {}", full(&a.as_ref().err()))) {
            return;
        }
        let a = a.unwrap();
        check(a.info().files as usize == files, "has another number of files");
        note("test");
        check(a.check().is_ok(), "is damaged");
        note("extract some");
        let some: Vec<u32> = (0..a.entries().len() as u32).step_by(997).collect();
        let r = a.extract(&some, &desk.out, &ExtractOptions::default(), NO_PROGRESS, &StopToken::new());
        check(r.is_ok(), format!("cannot be extracted: {}", full(&r)));
        end_case();
        clear(&desk.out);
    };
    let others = |make: fn(String, String) -> Member| (0..THERE).map(|i| make(name(i), i.to_string())).collect();
    let members: Vec<Member> = others(member);
    let in_tar = tar(&(0..THERE).map(|i| entry(name(i), i.to_string())).collect::<Vec<_>>());
    let before = story();
    for (ending, bytes) in
        [("zip", zip(&members)), ("7z", seven_zip(&members)), ("tar.gz", gzip(&in_tar)), ("tar", in_tar)]
    {
        begin_story(&format!("{before}; {ending} of others"));
        let file = desk.more.join(format!("many.{ending}"));
        save_file(&file, &bytes);
        drop(bytes);
        use_it(&file, THERE);
        note("update");
        let u = UpdateRequest { add: vec![input(desk.more.join("added.txt"), "")], ..Default::default() };
        let r = change(&file, &u, &CreateOptions { level: Level::Store, ..Default::default() });
        if check(r.is_ok(), format!("cannot be changed: {}", full(&r))) {
            use_it(&file, THERE + 1);
        }
        fs::remove_file(&file).unwrap();
    }
    let folder = Inputs::new(desk);
    for i in 0..PACKED {
        let path = io::local_path(&folder, &name(i));
        if i < 100 {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
        }
        save_file(&path, name(i / 7).as_bytes());
    }
    for (ending, level) in [
        ("furl", Level::Fast),
        ("furl", Level::Balanced),
        ("furl", Level::Maximum),
        ("zip", Level::Fast),
        ("7z", Level::Fast),
        ("tar.gz", Level::Fast),
        ("tar.zst", Level::Fast),
    ] {
        begin_story(&format!("{before}; {ending}, {level:?}"));
        let file = desk.more.join(format!("many.{ending}"));
        if !can_be_made(&format!("many.{ending}")) {
            continue;
        }
        note("create");
        let r = make(&file, &[input(folder.as_path(), "in")], &CreateOptions { level, ..Default::default() });
        if check(r.is_ok(), format!("create fails: {}", full(&r))) {
            use_it(&file, PACKED);
            fs::remove_file(&file).unwrap();
        }
    }
}

// ---- changes

/// Groups that share their payload would each get one of their own.
fn shared_payload(desk: &Desk, _: &mut Rng) {
    const SIZE: u64 = 1 << 20;
    let file = write(&mut one_file(SIZE as usize), &mut |p| {
        let Part::Index(x) = p else { return };
        for i in 1..300 {
            x.groups.push(Group { start: i * SIZE, ..x.groups[0].clone() });
            x.items.push(Item { path: i.to_string(), start: i * SIZE, ..x.items[0].clone() });
        }
    });
    save_file(&desk.archive, &file);
    let u = UpdateRequest { comment: Some("new".into()), ..Default::default() };
    note("update");
    if let Ok(r) = change(&desk.archive, &u, &CreateOptions::default()) {
        let (before, after) = (file.len(), r.bytes_packed);
        let what = "when its comment changes";
        check(after < 3 * before as u64, format!("an archive of {before} bytes grows to {after} {what}"));
    }
}
/// The first group begins as late as the format allows, so there is no room behind it for what is added.
fn late_start(desk: &Desk, _: &mut Rng) {
    let added = desk.more.join("late");
    save_file(&added, &[b'x'; 1000]);
    for start in [(1 << 60) - 1000, 1 << 60] {
        let mut m = one_file(1000);
        m.index.groups[0].start = start;
        m.index.items[0].start = start;
        save_file(&desk.archive, &write(&mut m, &mut honestly));
        let u = UpdateRequest { add: vec![input(&added, "")], ..Default::default() };
        note("update");
        let r = change(&desk.archive, &u, &CreateOptions::default());
        note(full(&r));
        if r.is_err() {
            continue;
        }
        note("open");
        let a = open_with(&desk.archive, "");
        if check(a.is_ok(), "an archive cannot be opened after a successful update") {
            check(a.unwrap().check().is_ok(), "or is damaged");
        }
    }
    fs::remove_file(added).unwrap();
}
/// Changing the comment of an archive with very many groups and files, and with folders in folders in folders.
fn big_update(desk: &Desk, _: &mut Rng) {
    const MANY: u64 = 300_000;
    let mut m = Model::default();
    for i in 0..MANY {
        let repeats = vec![Repeat { to: 0, from: 0, size: 1 }];
        m.index.groups.push(Group { start: i, raw_size: 1, repeats, ..Default::default() });
        m.index.items.push(Item { path: i.to_string(), start: i, size: 1, ..Default::default() });
    }
    m.payloads.resize(MANY as usize, Vec::new());
    let deep = "d/".repeat(15_950);
    for i in 0..1000 {
        m.index.items.push(Item { path: format!("{deep}{i}"), folder: true, ..Default::default() });
    }
    save_file(&desk.archive, &write(&mut m, &mut honestly));
    begin_case();
    note("update");
    let remove = vec!["no such folder".into()];
    let u = UpdateRequest { comment: Some("new".into()), remove, ..Default::default() };
    let r = change(&desk.archive, &u, &CreateOptions::default());
    note(full(&r));
    end_case();
}

// ---- all of them

enum How {
    Archive(fn() -> Attack),
    ByHand(fn(&Desk, &mut Rng)),
}
use How::{Archive as A, ByHand as H};

/// The slow ones are not for the quick run.
const SLOW: bool = true;
#[rustfmt::skip]
const ATTACKS: [(&str, How, bool); 109] = [
    ("mixed text of nothing", A(mixed_nothing), false),
    ("an index of no bytes", A(no_index), false),
    ("an index of two empty halves", A(empty_halves), false),
    ("a dictionary of no bytes", A(no_dictionary), false),
    ("a hole as a small file", A(|| hole_as_file(100)), false),
    ("a hole as a big file", A(|| hole_as_file(2 << 20)), false),
    ("a gap as a file", A(gap_as_file), false),
    ("a lane that nobody reads", A(lane_nobody_reads), false),
    ("very many damaged groups", H(damaged_groups), false),
    ("names", H(names), false),
    ("links in the way", H(links), false),
    ("links in archives", H(links_inside), false),
    ("the mark of the web", H(web_mark), false),
    ("files that cannot be read", H(unreadable), false),
    ("files that change", H(busy_files), false),
    ("content that is hard to pack", H(hard_to_pack), false),
    ("files that come more than once", H(twins), false),
    ("no memory", H(no_memory), false),
    ("a system that fails", H(|d, r| failing_system(d, r, "made.furl", false)), false),
    ("a system that fails, with one big file", H(|d, r| failing_system(d, r, "made.furl", true)), false),
    ("a system that fails, with a ZIP file", H(|d, r| failing_system(d, r, "made.zip", false)), false),
    ("a system that fails, with a 7z archive", H(|d, r| failing_system(d, r, "made.7z", false)), false),
    ("a system that fails, with a TAR archive", H(|d, r| failing_system(d, r, "made.tar.gz", false)), false),
    ("countless pieces", A(countless_pieces), false),
    ("long paths", A(long_paths), SLOW),
    ("swollen text", A(|| swollen(Codec::Sorted, 150)), false),
    ("swollen programs", A(|| swollen(Codec::Lz, 1500)), false),
    ("countless blocks with nothing in them", A(countless_blocks), SLOW),
    ("countless streams in letters", A(countless_streams), false),
    ("notes that claim very much", H(claims), false),
    ("a file of a petabyte", A(petabyte), false),
    ("a group of four gigabytes", A(four_gigabytes), false),
    ("countless sequences", A(countless_sequences), SLOW),
    ("big pieces", H(|d, _| only_test(d, big_pieces())), false),
    ("groups that share their payload", H(shared_payload), false),
    ("a big update", H(big_update), SLOW),
    ("a late start", H(late_start), false),
    ("copies of nothing", A(copies_of_nothing), SLOW),
    ("useless dictionaries", A(useless_dictionaries), false),
    ("scattered copies", A(scattered_copies), SLOW),
    ("empty blocks", A(empty_blocks), SLOW),
    ("small groups", H(small_groups), SLOW),
    ("a slow password", A(slow_password), false),
    ("blocks without content", A(blocks_without_content), false),
    ("a disk that is too small", H(small_disk), false),
    ("very many files", H(many_files), SLOW),
    ("a copy from another group", A(|| from_elsewhere(0, 1000, &[], GOOD_IN_ALL_WAYS)), false),
    ("a copy that ends with its group", A(|| from_elsewhere(1600, 500, &[], GOOD_IN_ALL_WAYS)), false),
    ("a copy from the gap between groups", A(|| from_elsewhere(1050, 10, &[], REFUSED)), false),
    ("a copy that begins in a group and ends behind it", A(|| from_elsewhere(500, 501, &[], REFUSED)), false),
    ("a copy from two groups", A(|| from_elsewhere(2000, 200, &[], REFUSED)), false),
    ("a copy from a hole in another group", A(|| from_elsewhere(2050, 100, &[Repeat { to: 0, from: 1000, size: 200 }], REFUSED)), false),
    ("a copy of a copy from another group", A(|| from_elsewhere(2050, 100, &[Repeat { to: 0, from: -1100, size: 200 }], REFUSED)), false),
    ("a copy of a copy in another group", A(|| from_elsewhere(2050, 100, &[Repeat { to: 0, from: 0, size: 200 }], ANYTHING)), false),
    ("a copy within a group of one from another", A(from_what_was_copied), false),
    ("a copy from before everything", A(|| from_elsewhere(u64::MAX, 100, &[], REFUSED)), false),
    ("everybody wants something of everybody", A(everybody_wants_something), false),
    ("a stream that is made again", A(|| attack(made_again(&pattern(5000), 0), GOOD_IN_ALL_WAYS)), false),
    ("a picture of a GIF file", A(|| picture_made_again(&GIF_NOTES, &gif_dots(), GOOD_IN_ALL_WAYS)), false),
    ("letters", A(|| letters_made_again(false, &[254, 0, 0, 0], &pattern(600), GOOD_IN_ALL_WAYS)), false),
    ("letters in lines", A(|| letters_made_again(true, &[254, 0, 80, 80, 1, 10, 0], &pattern(600), GOOD_IN_ALL_WAYS)), false),
    ("letters of no alphabet", A(|| letters_made_again(false, &[254, 3, 0, 0], &pattern(600), REFUSED)), false),
    ("letters whose first line is empty", A(|| letters_made_again(true, &[254, 0, 80, 0, 1, 10, 0], &pattern(600), REFUSED)), false),
    ("letters in lines that nothing divides", A(|| letters_made_again(true, &[254, 0, 80, 80, 0, 0], &pattern(600), REFUSED)), false),
    ("letters for fewer bytes than there are", A(|| letters_made_again(false, &[254, 0, 0, 0], &pattern(601), REFUSED)), false),
    ("letters with a stream that is not there", A(|| letters_made_again(false, &[254, 0, 0, 1, 0, 9, 9, 0, 1, 0, 0], &pattern(600), REFUSED)), false),
    ("letters that stand for letters", A(letters_in_letters), false),
    ("a picture with a new table after every code", A(|| picture_made_again(&[255, 3, 3, 255, 1, 0], &gif_dots(), REFUSED)), false),
    ("a picture whose tables never end", A(|| picture_made_again(&[255, 3, 3, 255, 0, 0], &vec![5; 1 << 20], REFUSED)), false),
    ("a picture that ends in the middle of its notes", A(|| picture_made_again(&[255, 3, 7, 255, 0, 3], &gif_dots(), REFUSED)), false),
    ("a picture without dots", A(|| picture_made_again(&GIF_NOTES, &[], REFUSED)), false),
    ("a picture with dots that have too many bits", A(|| picture_made_again(&GIF_NOTES, &vec![8; 5000], REFUSED)), false),
    ("a picture with dots of no bits", A(|| picture_made_again(&[255, 0, 3, 255, 0, 0], &gif_dots(), REFUSED)), false),
    ("a picture in blocks of nothing", A(|| picture_made_again(&[255, 3, 3, 0, 0, 0], &gif_dots(), REFUSED)), false),
    ("a copy of content and other bytes", A(|| copy_of_made_again(made_again(&pattern(5000), 0).index.groups[0].raw_size - 50, true, GOOD_IN_ALL_WAYS)), false),
    ("a copy of bytes behind a stream", A(|| copy_of_made_again(made_again(&pattern(5000), 0).index.groups[0].raw_size - 100, false, GOOD_IN_ALL_WAYS)), false),
    ("a copy of what is made again", A(|| copy_of_made_again(0, false, REFUSED)), false),
    ("a copy of what is made again in another group", A(|| copy_of_made_again(10, true, REFUSED)), false),
    ("a stream with a window from nowhere", A(|| stream_out_of_bounds(|x| x.window = 1)), false),
    ("a stream with content behind the end", A(|| stream_out_of_bounds(|x| x.content += 1 << 20)), false),
    ("a stream with more notes than there are", A(|| stream_out_of_bounds(|x| x.notes_size += 1 << 20)), false),
    ("a stream in slices that are longer than itself", A(|| stream_out_of_bounds(|x| x.slices = vec![1 << 20])), false),
    ("a stream that takes as long as it may", A(slow_stream), false),
    ("a picture as it should be", A(|| a_picture(|_, _| (), GOOD)), false),
    ("a picture that begins before all contents", A(|| a_picture(|p, _| p.at -= 1, REFUSED)), false),
    ("a picture that begins behind its stream", A(|| a_picture(|p, _| p.at += 1, REFUSED)), false),
    ("a picture with more lines than there are", A(|| a_picture(|p, _| p.lines.count = 1 << 40, REFUSED)), false),
    ("a picture with too few lines", A(|| a_picture(|p, _| p.lines.count -= 1, REFUSED)), false),
    ("a line for every byte of a picture", A(a_line_for_every_byte), false),
    ("a picture without lines", A(|| a_picture(|p, _| p.lines.count = 0, REFUSED)), false),
    ("a picture with lines of nothing", A(|| a_picture(|p, _| p.lines.size = 0, REFUSED)), false),
    ("a picture with lines beyond the end", A(|| a_picture(|p, _| p.lines.size = 1 << 20, REFUSED)), false),
    ("a picture with lines without end", A(|| a_picture(|p, _| p.lines.size = usize::MAX, REFUSED)), false),
    ("a picture with dots of nine bytes", A(|| a_picture(|p, _| p.lines.step = 9, REFUSED)), false),
    ("a picture with a filter that nobody knows", A(|| a_picture(|_, undone| undone[49] = 5, REFUSED)), false),
    ("a broken program in front", H(broken_programs), false),
    ("the power fails while a version is made", H(crate::versions::power), false),
    ("a system that fails while a version is made", H(crate::versions::failing_system), false),
    ("no memory for another version", H(crate::versions::no_memory), false),
    ("a disk that writes something else", H(crate::versions::lying_disk), false),
    ("failures over older files", H(|d, r| crate::older::failing(d, r, "made.furl", "")), false),
    ("failures over older files, with a password", H(|d, r| crate::older::failing(d, r, "made.furl", "secret")), false),
    ("failures over older files, with a ZIP file", H(|d, r| crate::older::failing(d, r, "made.zip", "secret")), false),
    ("failures over older files, with a TAR archive", H(|d, r| crate::older::failing(d, r, "made.tar.gz", "")), false),
    ("a system that does things by halves", H(crate::older::by_halves), false),
    ("one job after the other, many of which fail", H(crate::older::again_and_again), false),
    ("wrong from the start", H(wrong_from_the_start), false),
    ("the power fails on a backup server", H(crate::versions::power_of_a_server), false),
    ("a system that fails on a backup server", H(crate::versions::failing_server), false),
];

pub fn run() {
    let desk = Desk::new();
    let o = options();
    for (i, (name, how, slow)) in ATTACKS.iter().enumerate().skip(o.one.unwrap_or(o.from) as usize) {
        if o.quick && *slow && o.one.is_none() {
            continue;
        }
        let (before, start) = (failures(), Instant::now());
        let mut rng = numbers_of("attacks", i as u64);
        begin_story(&how_to_repeat("attacks", i as u64));
        note(name);
        memory::trim();
        match how {
            H(f) => f(&desk, &mut rng),
            A(f) => {
                let mut a = f();
                let file = write(&mut a.model, &mut a.lie);
                note(format!("archive of {} bytes", file.len()));
                let password = std::mem::take(&mut a.model.password);
                let expected = a.expected;
                drop(a); // or the engine would be charged for it
                desk.try_everything(&file, &password, &mut rng, expected);
            }
        }
        clear(&desk.out);
        look_for_carelessness();
        let how = if failures() == before { "ok" } else { "FAILED" };
        println!("  {name:<40} {how}, {:.1} s, at most {} MB", start.elapsed().as_secs_f64(), peak());
        if o.one.is_some() {
            println!("    {}", story());
            break;
        }
    }
}
