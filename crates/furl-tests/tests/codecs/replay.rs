//! Streams of DEFLATE that are taken apart and made again, bit for bit.
use furl_engine::base::hash::hash_bytes;
use furl_engine::codec::replay::codes::BitWriter;
use furl_engine::codec::replay::foresight::{Chains, Foresight, MANNERS, Parse, Token, WINDOW};
use furl_engine::codec::replay::{Effort, Unit, note, play, recognise, unpack};
use furl_tests::*;

/// A stream from its beginning on.
fn follow(data: &[u8], size: u64, most: u64) -> Vec<Unit> {
    use furl_engine::codec::replay::follow;
    let (all, _) = follow([data, &[]], 0, &[], size, most);
    // wherever somebody stops, others can go on
    let half = data.len() / 2;
    let (first, rest) = follow([&data[..half / 2], &data[half / 2..half]], 0, &[], size, most);
    assert!(first.len() <= all.len() && first.iter().zip(&all).all(|(a, b)| a.end == b.end && a.window == b.window));
    if let Some(rest) = rest.filter(|_| most == u64::MAX && all.last().is_some_and(|u| u.last)) {
        let begin = rest.begin as usize / 8;
        let (second, _) = follow([&data[begin..half], &data[half..]], rest.begin as u32 % 8, &rest.window, size, most);
        assert_eq!(first.len() + second.len(), all.len());
        for (a, b) in second.iter().zip(&all[first.len()..]) {
            assert_eq!((a.begin + 8 * begin as u64, a.end + 8 * begin as u64), (b.begin, b.end));
            assert_eq!((a.at + rest.at, a.size, a.last, &a.window), (b.at, b.size, b.last, &b.window));
        }
    }
    all
}
/// Takes a stream apart and puts it together again. Returns the size of all units and that of their notes. Those of a unit that stays
/// closed are as large as itself.
/// `known`: its manner, if somebody knows it.
fn check(bytes: &[u8], packed: &[u8], unit: u64, known: Option<usize>) -> Vec<(usize, usize)> {
    let mut data = packed.to_vec();
    data.extend(b"what follows does not matter");
    let units = follow(&data, unit, u64::MAX);
    assert!(units.last().is_some_and(|u| u.last && u.bytes().end == packed.len() as u64));
    let (mut all, mut manner, mut notes) = (Vec::new(), known.unwrap_or(0), Vec::new());
    for (i, u) in units.iter().enumerate() {
        assert_eq!(all.len() as u64, u.at);
        assert_eq!(u.window, all[all.len().saturating_sub(WINDOW)..]);
        let mut content = vec![0; u.size as usize];
        let n = note(&data, u, &mut content, &mut manner, i != 0 || known.is_some(), Effort::Thorough);
        let mut same = vec![1; u.size as usize];
        assert!(unpack(&data, u, &mut same) && same == content);
        all.extend(&content);
        if let Some(n) = &n {
            let (window, b) = (u.window.len(), u.bytes());
            let mut again = vec![0; (b.end - b.start) as usize];
            assert!(play(n, &all[u.at as usize - window..], window, &mut again));
            assert!(again == packed[b.start as usize..b.end as usize], "unit {i} of {}", units.len());
        }
        let size = (u.bytes().end - u.bytes().start) as usize;
        notes.push((size, n.map_or(size, |n| n.len())));
    }
    assert!(all == bytes);
    notes
}

/// Something like a list with much that repeats, and some noise.
fn list(c: &mut Content, size: usize) -> Vec<u8> {
    let mut b = Vec::new();
    while b.len() < size {
        let n = 1 + c.rng.below(4000);
        let kind = *c.rng.pick(&[Kind::Code, Kind::Code, Kind::Text, Kind::Table, Kind::Zeros, Kind::Program]);
        b.extend(c.make(kind, n));
        if c.rng.one_in(3) {
            let n = c.rng.below(b.len().min(3000));
            let from = c.rng.below(b.len() - n);
            b.extend_from_within(from..from + n);
        }
    }
    b.truncate(size);
    b
}

#[test]
fn every_manner_is_foretold() {
    let mut c = Content::new("manners");
    for (i, manner) in MANNERS.iter().enumerate() {
        let bytes = list(&mut c, or_long(150_000, 600_000));
        let (packed, is_patient) = Packer { block: 2000, ..Packer::usual(i) }.try_to_pack(&bytes, &mut c.rng);
        if !is_patient {
            check(&bytes, &packed, 50_000, Some(i));
            continue;
        }
        let blocks = packed.len() / 1000 + 2;
        let whole = check(&bytes, &packed, u64::MAX, Some(i));
        assert!(whole.len() == 1 && whole[0].1 < 20 + 6 * blocks, "manner {i}: {} bytes", whole[0].1);
        // At the borders of units not everything can be known: quick packers leave places out, depending on what they did before.
        let units = check(&bytes, &packed, 50_000, Some(i));
        let size: usize = units.iter().map(|x| x.1).sum();
        let each = match manner.parse {
            Parse::Fast => 4000, // it depends on the contents, and those on this very program
            Parse::Medium => 1200,
            _ => 300,
        } + 6 * blocks;
        assert!(units.len() >= 2 && size < each * units.len(), "manner {i}: {size} bytes for {} units", units.len());
        // another one may do the same in the beginning
        let found = check(&bytes, &packed, u64::MAX, None)[0].1;
        assert!(found < 400 + packed.len() / 40, "manner {i}: {found} bytes if nobody knows it");
    }
}

/// The quick way through zlib's chains finds what the plain one does.
#[test]
fn shortcuts() {
    let mut c = Content::new("shortcuts");
    let mut chains = Chains::new();
    for round in 0..or_long(3, 40) {
        let mut bytes = list(&mut c, 40_000);
        for kind in [Kind::Program, Kind::Text, Kind::Picture, Kind::Zeros, Kind::Wide] {
            let n = c.rng.size(100_000);
            bytes.extend(c.make(kind, n));
        }
        let n = c.rng.size(50_000);
        bytes.extend(hard_content(n, &mut c.rng));
        let window = if round % 3 == 0 { 0 } else { WINDOW };
        for (i, &manner) in MANNERS.iter().enumerate() {
            let inside = c.rng.below(window + 1);
            let mut tokens = [Vec::new(), Vec::new()];
            for (plain, tokens) in tokens.iter_mut().enumerate() {
                let mut foresight = Foresight::new(&bytes, manner, window, inside, &mut chains);
                if plain == 1 {
                    foresight = foresight.step_by_step();
                }
                let mut rng = Rng::from(round);
                let mut at = window;
                while at < bytes.len() && foresight.is_patient() {
                    let mut token = foresight.guess(at);
                    let expected = !rng.one_in(300);
                    if !expected {
                        token = Token::BYTE;
                    }
                    foresight.settle(at, token, expected);
                    at += usize::from(token.length);
                    tokens.push(token);
                }
            }
            // the plain way may have run out of patience before
            let [quick, plain] = tokens;
            assert!(quick.len() >= plain.len(), "manner {i}");
            let n = plain.len() - plain.len().min(1);
            assert!(
                quick[..n] == plain[..n],
                "round {round}, manner {i}: another guess at {:?}",
                quick.iter().zip(&plain).position(|(a, b)| a != b)
            );
        }
    }
}

#[test]
fn whatever_a_packer_does() {
    let mut c = Content::new("packers");
    for round in 0..or_long(60, 600) {
        let (kind, size) = (*c.rng.pick(&Kind::ALL), c.rng.size(300_000));
        let bytes = if c.rng.one_in(3) { list(&mut c, size) } else { c.make(kind, size) };
        let packer = Packer::any(&mut c.rng);
        let (packed, is_patient) = packer.try_to_pack(&bytes, &mut c.rng);
        let unit = *c.rng.pick(&[1, 50_000, u64::MAX]);
        let size = if packer.block < 200 { unit.max(5000) } else { unit };
        let units = check(&bytes, &packed, size, None);
        if is_patient && packer.surprise.is_none() && !packer.odd_codes {
            // Very small ones are not worth it. At the border of a small unit nobody may know what the packer remembered: then it does not help to know the packer either.
            if let Some(k) = units.iter().position(|x| x.0 > 3000 && x.0 == x.1) {
                let known = check(&bytes, &packed, size, Some(packer.manner))[k];
                assert!(
                    unit != u64::MAX && known.0 == known.1,
                    "round {round}, {packer:?}: a unit of {} bytes stays closed, and takes {} if one knows who packed it",
                    known.0,
                    known.1
                );
            }
        }
    }
}

/// Where nothing comes again, all packers do the same, and what a stream begins with decides which one it is taken for. If that was the wrong one the stream stayed closed, although there was hardly anything to note.
#[test]
fn a_beginning_that_says_nothing() {
    let mut c = Content::new("says nothing");
    let bytes = [c.make(Kind::Random, 250_000), c.make(Kind::Code, 250_000)].concat();
    for manner in 0..MANNERS.len() {
        let packed = Packer::usual(manner).pack(&bytes, &mut c.rng);
        let [(size, notes)] = check(&bytes, &packed, u64::MAX, None)[..] else { panic!("several units") };
        assert!(notes < size / 3, "manner {manner}: {notes} bytes of notes for {size}");
    }
}

/// Whoever looks for the shortest way cuts matches short. That shows without trying what all known packers would have done, which took a hundred times as long as to unpack the stream. No known packer may pass for one of those.
#[test]
fn packers_that_look_for_the_shortest_way() {
    let mut c = Content::new("shortest way");
    let bytes = c.make(Kind::Code, 150_000);
    for manner in (0..MANNERS.len()).filter(|m| !matches!(MANNERS[*m].parse, Parse::Bytes | Parse::Runs)) {
        for (cuts, is_known) in [(None, true), (Some(2), false)] {
            let packed = Packer { cuts, ..Packer::usual(manner) }.pack(&bytes, &mut c.rng);
            let mut data = packed.clone();
            data.extend([0; 64]);
            let units = follow(&data, u64::MAX, u64::MAX);
            for effort in [Effort::Quick, Effort::Normal, Effort::Thorough] {
                let found = recognise(&data, &units[0], 0, effort);
                assert_eq!(found.is_some(), is_known, "manner {manner}, cuts {cuts:?}, {effort:?}");
            }
        }
    }
}

#[test]
fn notes_that_make_no_sense() {
    let mut c = Content::new("bad notes");
    let bytes = list(&mut c, 20_000);
    let packer = Packer { block: 900, surprise: Some(40), ..Packer::usual(0) };
    let packed = packer.pack(&bytes, &mut c.rng);
    let units = follow(&packed, u64::MAX, u64::MAX);
    let mut content = vec![0; bytes.len()];
    let notes = note(&packed, &units[0], &mut content, &mut 0, false, Effort::Thorough).expect("not that strange");
    let mut to = vec![0; packed.len()];
    assert!(play(&notes, &bytes, 0, &mut to) && to == packed);
    let mut same = 0;
    for _ in 0..or_long(400, 5000) {
        let mut bad = notes.clone();
        for _ in 0..1 + c.rng.below(3) {
            let at = c.rng.below(bad.len());
            bad[at] = c.rng.number() as u8;
        }
        if c.rng.one_in(5) {
            bad.truncate(c.rng.below(bad.len()));
        }
        to.fill(0);
        same += usize::from(play(&bad, &bytes, 0, &mut to) && to == packed);
    }
    assert!(same < or_long(400, 5000) / 10, "{same}");
    assert!(!play(&notes, &bytes[..19_000], 0, &mut to) && !play(&notes, &bytes, 100, &mut to));
    assert!(!play(&notes, &bytes, 0, &mut to[1..]) && !play(&[], &bytes, 0, &mut to));
    // streams that end too early, or are none
    for n in [0, 1, 50, packed.len() - 1] {
        assert!(follow(&packed[..n], u64::MAX, u64::MAX).iter().all(|u| !u.last));
    }
    assert!(follow(&packed, 1000, 5000).iter().map(|u| u.size).sum::<u64>() <= 5000);
    assert!(follow(&[7; 50], 1000, 5000).is_empty());
}

/// Some packers add empty blocks when they are told to give away what they have.
#[test]
fn empty_blocks() {
    let bytes = Content::new("empty blocks").make(Kind::Code, 5000);
    let mut out = vec![0; 6000];
    let mut to = BitWriter::new(&mut out, 0, 0);
    let stored = |part: &[u8], last: u32, to: &mut BitWriter| {
        to.put(last, 3);
        to.to_byte_border();
        to.put(part.len() as u32, 16);
        to.put(!part.len() as u32 & 0xffff, 16);
        to.bytes(part);
    };
    stored(&[], 0, &mut to);
    stored(&bytes[..3000], 0, &mut to);
    stored(&[], 0, &mut to);
    stored(&bytes[3000..], 0, &mut to);
    for last in [0, 0, 1] {
        to.put(last | 1 << 1, 3); // the usual codes, and nothing but the end
        to.put(0, 7);
    }
    to.to_byte_border();
    let n = to.finish().unwrap();
    out.truncate(n);
    for unit in [1, 3000, 5000, u64::MAX] {
        assert!(check(&bytes, &out, unit, None).iter().any(|x| x.1 < x.0));
    }
}

/// The same on every PC and whatever `FURL_SEED` says: lists with much that repeats, and some noise.
fn fixed(size: usize, rng: &mut Rng) -> Vec<u8> {
    let words = [
        "\"id\": ",
        "domain",
        "block",
        "\",\n",
        " { ",
        "https://",
        ".example",
        "0",
        "17",
        "aaaaaaaaaaaaaaaaaaaa",
        "\0\0\0\0",
    ];
    let mut b = Vec::new();
    while b.len() < size {
        match rng.below(40) {
            0 => (0..rng.below(60)).for_each(|_| b.push(rng.number() as u8)),
            1 | 2 if b.len() > 100 => {
                let n = rng.below(b.len().min(300));
                let from = rng.below(b.len() - n);
                b.extend_from_within(from..from + n);
            }
            3 => b.extend(std::iter::repeat_n(b'z', rng.below(900))),
            4 => (0..rng.below(200)).for_each(|_| b.push(b"abcd"[rng.below(4)])),
            _ => b.extend(rng.pick(&words).as_bytes()),
        }
    }
    b.truncate(size);
    b
}
/// Every packer there is, with some surprises: its content, and then what `each` wants to know about the units of its stream.
fn every_packer(mut each: impl FnMut(usize, &[u8], &mut Rng)) {
    for manner in 0..MANNERS.len() {
        let mut rng = Rng::from(manner as u64);
        let bytes = fixed(50_000, &mut rng);
        each(manner, &bytes, &mut rng);
    }
}
/// Archives have to be readable for ever. These notes were made by Furl 1.4 and must always lead to the same bytes. Whoever adds a
/// packer adds its notes at the end with `freeze`.
#[test]
fn frozen_notes() {
    let mut all = &include_bytes!("frozen-notes.bin")[..];
    let mut number = || u32::from_le_bytes(all.split_off(..4).unwrap().try_into().unwrap()) as usize;
    let mut list = Vec::new();
    every_packer(|manner, bytes, _| {
        for _ in 0..number() {
            let [at, size, window, notes, packed, check] = std::array::from_fn(|_| number());
            list.push((manner, bytes[at - window..at + size].to_vec(), window, notes, packed, check));
        }
    });
    for (manner, bytes, window, notes, packed, check) in list {
        let mut to = vec![0; packed];
        assert!(play(all.split_off(..notes).unwrap(), &bytes, window, &mut to), "manner {manner}: notes are refused");
        assert_eq!(hash_bytes(&to) as u32, check as u32, "manner {manner}: other bytes");
    }
    assert!(all.is_empty());
}
/// Makes that file, only before the version of the format is published to which it belongs.
#[test]
#[ignore = "writes a file"]
fn freeze() {
    let (mut numbers, mut all) = (Vec::new(), Vec::new());
    every_packer(|manner, bytes, rng| {
        let packer = Packer { block: 3000, surprise: Some(200), ..Packer::usual(manner) };
        let stream = packer.pack(bytes, rng);
        let (mut count, first) = (0u32, numbers.len());
        for u in follow(&stream, 20_000, u64::MAX) {
            let mut content = vec![0; u.size as usize];
            let Some(notes) = note(&stream, &u, &mut content, &mut { manner }, true, Effort::Thorough) else {
                continue;
            };
            let packed = &stream[u.bytes().start as usize..u.bytes().end as usize];
            let sizes = [u.at as usize, u.size as usize, u.window.len(), notes.len(), packed.len()];
            numbers.extend(sizes.map(|x| x as u32).into_iter().chain([hash_bytes(packed) as u32]));
            all.extend(notes);
            count += 1;
        }
        assert!(count != 0, "manner {manner}: no notes at all");
        numbers.insert(first, count);
    });
    let file: Vec<u8> = numbers.iter().flat_map(|x| x.to_le_bytes()).chain(all).collect();
    save(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/codecs/frozen-notes.bin"), file);
}
