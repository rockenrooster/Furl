//! Run coder, repeats, words, UTF-16, samples, DEFLATE.
use furl_engine::base::pool::Pool;
use furl_engine::base::{Res, SLACK};
use furl_engine::codec::deflate::{BitSource, Inflater, Portions};
use furl_engine::codec::samples::{self, Shape};
use furl_engine::codec::text::lzp;
use furl_engine::codec::text::wide::{narrow, narrow_bound, widen};
use furl_engine::codec::text::words::{self, Dictionary, WordCounter};
use furl_engine::codec::{Vintage, runs};
use furl_tests::{Content, Guarded, Kind, Rng, any_shape, hard_content, or_long};

/// Calls f(content, random numbers) with all small sizes and many others.
fn with_contents(name: &str, rounds: usize, f: &mut dyn FnMut(&[u8], &mut Rng)) {
    let (mut content, mut rng) = (Content::new(name), Rng::new(name));
    for i in 0..rounds {
        let most = if i % 50 == 0 {
            3_000_000
        } else if i % 7 == 0 {
            200_000
        } else {
            6000
        };
        let n = if i < 200 { i } else { rng.below(most) };
        let data = if i % 2 == 0 { hard_content(n, &mut rng) } else { content.any(n) };
        f(&data, &mut rng);
    }
}
fn damaged(b: &[u8], rng: &mut Rng) -> Vec<u8> {
    let mut b = b.to_vec();
    if b.is_empty() {
        return b;
    }
    match rng.below(4) {
        0 => b.truncate(rng.below(b.len())),
        1 => {
            for _ in 0..8 {
                let at = rng.below(b.len());
                b[at] = rng.number() as u8;
            }
        }
        2 => {
            let at = rng.below(b.len());
            b[at..].iter_mut().take(40).for_each(|b| *b = 0xff);
        }
        _ => {
            let at = rng.below(b.len());
            b[at] ^= 1 << rng.below(8);
        }
    }
    b
}
/// Another size than the right one, now and then.
fn wrong_size(n: usize, rng: &mut Rng) -> usize {
    if rng.one_in(3) { rng.below(2 * n + 1) } else { n }
}

#[test]
fn run_coder() {
    let mut space = runs::Workspace::default();
    with_contents("runs", or_long(1500, 30_000), &mut |data, rng| unsafe {
        let n = data.len();
        let (from, mut out) = (Guarded::of(data, SLACK), Guarded::new(runs::bound(n), 0));
        let size = runs::encode(from.ptr(), n, out.mut_ptr(), &mut space);
        let coded = out.intact("encoder")[..size].to_vec();
        if n == 0 {
            return;
        }
        assert_ne!(size, 0);
        let (from, mut back) = (Guarded::of(&coded, SLACK), Guarded::new(n, 0));
        assert!(runs::decode(from.ptr(), size, back.mut_ptr(), n, &mut space), "{n} bytes");
        assert!(back.intact("decoder") == data, "{n} bytes");
        let (bad, n) = (damaged(&coded, rng), wrong_size(n, rng));
        let (from, mut back) = (Guarded::of(&bad, SLACK), Guarded::new(n, 0));
        runs::decode(from.ptr(), bad.len(), back.mut_ptr(), n, &mut space);
        back.intact("damaged input");
    });
}

#[test]
fn long_repeats() {
    let mut space = lzp::Workspace::default();
    with_contents("repeats", or_long(1500, 30_000), &mut |data, rng| unsafe {
        let n = data.len();
        if n == 0 {
            return;
        }
        let (from, mut out) = (Guarded::of(data, SLACK), Guarded::new(lzp::bound(n), SLACK));
        let shortest = 8 * (4 + rng.below(60)) as u32;
        let size = lzp::encode(from.ptr(), n, shortest, out.mut_ptr(), &mut space, false);
        let coded = out.intact("encoder")[..size].to_vec();
        let (from, mut back) = (Guarded::of(&coded, SLACK), Guarded::new(n, SLACK));
        assert_eq!(lzp::decode(from.ptr(), size, back.mut_ptr(), n, &mut space), Some(n));
        assert!(back.intact("decoder") == data, "{n} bytes");
        let (bad, room) = (damaged(&coded, rng), wrong_size(n, rng));
        let (from, mut back) = (Guarded::of(&bad, SLACK), Guarded::new(room, SLACK));
        let got = lzp::decode(from.ptr(), bad.len(), back.mut_ptr(), room, &mut space);
        assert!(got.is_none_or(|n| n <= room));
        back.intact("damaged input");
    });
}

#[test]
fn frequent_words() {
    let pool = Pool::new(4).unwrap();
    let (mut used, mut texts) = (0, Content::new("texts"));
    with_contents("words", or_long(1500, 30_000), &mut |data, rng| unsafe {
        let n = data.len();
        let text = texts.make(*rng.pick(&[Kind::Text, Kind::Code, Kind::Foreign]), n);
        let data = if rng.one_in(2) { &text } else { data };
        let from = Guarded::of(data, SLACK);
        let mut counts: Vec<WordCounter> = (0..1 + rng.below(3)).map(|_| WordCounter::default()).collect();
        for part in from.bytes().chunks(words::MOST) {
            let which = rng.below(counts.len());
            counts[which].add(part, rng.one_in(2));
        }
        let most = if rng.one_in(2) { 12 } else { 80 };
        let (scale, least) = (1 + rng.below(3) as u32, 1 + rng.below(most) as u32);
        let words = Dictionary::build(&counts, scale, least, &pool).unwrap();
        let list = words.serialize();
        let again = Dictionary::parse(&list).expect("the list of words comes back");
        if words.is_empty() {
            return;
        }
        used += 1;
        let mut out = Guarded::new(Dictionary::bound(n), SLACK);
        let size = words.encode(from.bytes(), rng.one_in(2), out.mut_ptr());
        let coded = out.intact("encoder")[..size].to_vec();
        let (from, mut back) = (Guarded::of(&coded, SLACK), Guarded::new(n, 0));
        assert!(again.decode(from.bytes(), back.mut_ptr(), n), "{n} bytes");
        assert!(back.intact("decoder") == data, "{n} bytes");
        let (bad, bad_list, n) = (damaged(&coded, rng), damaged(&list, rng), wrong_size(n, rng));
        let (from, mut back) = (Guarded::of(&bad, SLACK), Guarded::new(n, 0));
        again.decode(from.bytes(), back.mut_ptr(), n);
        if let Some(strange) = Dictionary::parse(&bad_list).filter(|w| !w.is_empty()) {
            strange.decode(from.bytes(), back.mut_ptr(), n);
        }
        back.intact("damaged input");
    });
    assert!(used > 100, "words were found {used} times only");
}

#[test]
fn numbers() {
    let mut space = samples::Workspace::default();
    with_contents("samples", or_long(700, 20_000), &mut |data, rng| unsafe {
        let n = data.len();
        if n == 0 {
            return;
        }
        let mut shape = any_shape(rng);
        if let Some(s) = samples::guess(data).all().next().filter(|_| rng.one_in(3)) {
            shape = s;
        }
        if !shape.settle(data) {
            // no floats
            (shape.float, shape.width, shape.scale, shape.rest) = (false, 1 + rng.below(2) as u8, 0, false);
        }
        assert!(shape.valid());
        let mut out = Guarded::new(samples::bound(n), 0);
        let size = samples::encode(Guarded::of(data, 0).ptr(), n, &shape, out.mut_ptr(), &mut space);
        assert_ne!(size, 0);
        let coded = out.intact("encoder")[..size].to_vec();
        let (from, mut back) = (Guarded::of(&coded, SLACK), Guarded::new(n, 0));
        let good = samples::decode(from.ptr(), size, back.mut_ptr(), n, &shape, Vintage::Latest, &mut space);
        assert!(good, "{n} bytes, {shape:?}");
        assert!(back.intact("decoder") == data, "{n} bytes, {shape:?}");
        let (bad, n) = (damaged(&coded, rng), wrong_size(n, rng).max(1));
        let (from, mut back) = (Guarded::of(&bad, SLACK), Guarded::new(n, 0));
        samples::decode(from.ptr(), bad.len(), back.mut_ptr(), n, &shape, *rng.pick(&Vintage::ALL), &mut space);
        back.intact("damaged input");
    });
}

/// Archives have such blocks in them: they can be read for ever. As long as no released version has made any, `FURL_FREEZE=1` writes the file anew.
/// Those of versions up to 1.4 are in `released/`.
#[test]
fn frozen_samples() {
    // two waves with a little noise, by whole numbers alone; the second channel is a little like the first
    let mut rng = Rng::from(11);
    let mut waves: Vec<i32> = Vec::new();
    for i in 0..9000 {
        let wave = |pitch: i32| ((i * pitch % 4096 - 2048).abs() - 1024) * 9;
        let noise = rng.below(24) as i32;
        waves.extend([wave(37) + noise, wave(37) / 2 + wave(53) + noise / 2]);
    }
    // both lanes only have something to do if there are 8,192 samples in a channel; one kind is enough for that
    let all = |f: &dyn Fn(i32) -> Vec<u8>| -> Vec<u8> { waves.iter().flat_map(|v| f(*v)).collect() };
    let of = |f: &dyn Fn(i32) -> Vec<u8>| -> Vec<u8> { waves[..2000].iter().flat_map(|v| f(*v)).collect() };
    let picture = (0..9000).map(|i| (i / 3 % 100 + i / 300 * 2 + i % 3 * 30 + rng.below(4)) as u8).collect();
    let sound = Shape { negative: true, channels: 2, ..Default::default() };
    let float = Shape { float: true, width: 4, ..sound };
    let kinds: [(Shape, Vec<u8>); 7] = [
        (sound, all(&|v| (v as i16).to_le_bytes().to_vec())),
        (Shape { width: 3, channels: 1, big: true, ..sound }, of(&|v| (v * 77).to_be_bytes()[1..].to_vec())),
        (Shape { width: 4, skip: 3, ..sound }, [vec![1, 2, 3], of(&|v| (v * 9001).to_le_bytes().to_vec())].concat()),
        (float, of(&|v| (v as f32 / 32768.0).to_le_bytes().to_vec())),
        (float, of(&|v| (v as f32 / 32767.0).to_le_bytes().to_vec())),
        (float, of(&|v| (v as f32 / 32768.0 * (1.0 + v as f32 / 90_000.0)).to_le_bytes().to_vec())),
        (Shape { width: 1, channels: 3, row: 100, ..Default::default() }, picture),
    ];
    let mut space = samples::Workspace::default();
    let file = "tests/codecs/frozen-samples.bin";
    if std::env::var("FURL_FREEZE").is_ok() {
        let mut all = Vec::new();
        for (shape, data) in &kinds {
            let mut shape = *shape;
            assert!(shape.settle(data));
            let mut out = Guarded::new(samples::bound(data.len()), 0);
            let from = Guarded::of(data, 0);
            let size = unsafe { samples::encode(from.ptr(), data.len(), &shape, out.mut_ptr(), &mut space) };
            assert!(size != 0 && size < data.len() * 3 / 4, "{shape:?}: {size} of {}", data.len());
            all.extend((size as u32).to_le_bytes());
            all.extend(&out.intact("encoder")[..size]);
        }
        std::fs::write(file, all).unwrap();
    }
    let all = std::fs::read(file).unwrap();
    let mut rest = &all[..];
    for (shape, data) in &kinds {
        let mut shape = *shape;
        shape.settle(data);
        let (size, more) = rest.split_at(4);
        let (coded, more) = more.split_at(u32::from_le_bytes(size.try_into().unwrap()) as usize);
        rest = more;
        let (from, mut back) = (Guarded::of(coded, SLACK), Guarded::new(data.len(), 0));
        let latest = Vintage::Latest;
        let good =
            unsafe { samples::decode(from.ptr(), coded.len(), back.mut_ptr(), data.len(), &shape, latest, &mut space) };
        assert!(good && back.intact("decoder") == data, "{shape:?}");
    }
    assert!(rest.is_empty());
}

/// UTF-16 as programs write it, with other things in between and letters of all kinds.
#[test]
fn wide_text() {
    let mut used = 0;
    with_contents("wide", or_long(1500, 30_000), &mut |data, rng| unsafe {
        let mut wide = Vec::new();
        let kind = rng.below(5);
        let mut left = data;
        while !left.is_empty() && wide.len() < 300_000 {
            let (part, rest) = left.split_at(left.len().min(1 + rng.below(5000)));
            left = rest;
            if rng.one_in(6) {
                wide.extend_from_slice(part); // something else
                continue;
            }
            for c in part {
                let c = u16::from(*c);
                let mut letter = |c: u16| wide.extend_from_slice(&c.to_le_bytes());
                if kind == 0 || !rng.one_in(20) {
                    letter(match kind {
                        1 => 0x400 + c,
                        2 => 0x4e00 + c * 7,
                        _ => c,
                    });
                } else if rng.one_in(3) {
                    letter(rng.number() as u16);
                } else {
                    // a pair, or half of one
                    letter(0xd800 + rng.below(0x400) as u16);
                    if !rng.one_in(8) {
                        letter(0xdc00 + rng.below(0x400) as u16);
                    }
                }
            }
        }
        let n = wide.len();
        let (from, mut out) = (Guarded::of(&wide, SLACK), Guarded::new(narrow_bound(n), SLACK));
        let size = narrow(from.bytes(), out.mut_ptr(), &mut Vec::new());
        let coded = out.intact("encoder")[..size].to_vec();
        if size == 0 {
            return;
        }
        used += 1;
        let mut back = vec![0; n];
        assert!(widen(&coded, &mut back) && back == wide, "{n} bytes");
        for _ in 0..3 {
            widen(&damaged(&coded, rng), &mut back);
        }
    });
    assert!(used > 100, "there was something to gain {used} times only");
}

// ---- DEFLATE: streams of all shapes, made here

#[derive(Default)]
struct BitSink {
    bytes: Vec<u8>,
    free: u32,
}
impl BitSink {
    fn put(&mut self, mut v: u32, n: u32) {
        for _ in 0..n {
            if self.free == 0 {
                self.bytes.push(0);
                self.free = 8;
            }
            *self.bytes.last_mut().unwrap() |= ((v & 1) << (8 - self.free)) as u8;
            self.free -= 1;
            v >>= 1;
        }
    }
    /// Codes come with their first bit in front.
    fn code(&mut self, (value, bits): (u32, u32)) {
        (0..bits).rev().for_each(|n| self.put(value >> n & 1, 1));
    }
}

/// A complete code for the symbols that occur, of any shape: value and bits of each.
fn make_code(count: &[u32], longest: u32, rng: &mut Rng) -> Vec<(u32, u32)> {
    let mut code = vec![(0, 0); count.len()];
    let used: Vec<usize> = (0..count.len()).filter(|i| count[*i] != 0).collect();
    if used.is_empty() {
        return code;
    }
    let mut leaves = vec![u32::from(used.len() == 1)];
    let steep = rng.one_in(2);
    while leaves.len() < used.len() {
        let mut k = if steep && !rng.one_in(4) { leaves.len() - 1 } else { rng.below(leaves.len()) };
        while leaves[k] >= longest {
            k = (k + 1) % leaves.len();
        }
        leaves[k] += 1;
        leaves.push(leaves[k]);
    }
    rng.shuffle(&mut leaves);
    used.iter().zip(leaves).for_each(|(i, bits)| code[*i].1 = bits);
    let mut next = 0;
    for bits in 1..=longest {
        for c in code.iter_mut().filter(|c| c.1 == bits) {
            c.0 = next;
            next += 1;
        }
        next <<= 1;
    }
    code
}

/// Which code stands for a length or distance, and what follows it.
#[derive(Clone, Copy, Default)]
struct Place {
    code: usize,
    rest: u32,
    bits: u32,
}
fn place_of_length(length: u32, large: bool, rng: &mut Rng) -> Place {
    if large && (length > 257 || rng.one_in(50)) {
        return Place { code: 285, rest: length - 3, bits: 16 };
    }
    if !large && length == 258 {
        return Place { code: 285, rest: 0, bits: 0 };
    }
    let mut base = 3;
    for code in 257.. {
        let bits = if code < 265 { 0 } else { (code as u32 - 261) / 4 };
        if length < base + (1 << bits) {
            return Place { code, rest: length - base, bits };
        }
        base += 1 << bits;
    }
    unreachable!()
}
fn place_of_distance(distance: u32) -> Place {
    let mut base = 1;
    for code in 0.. {
        let bits = if code < 4 { 0 } else { code as u32 / 2 - 1 };
        if distance < base + (1 << bits) {
            return Place { code, rest: distance - base, bits };
        }
        base += 1 << bits;
    }
    unreachable!()
}

#[derive(Clone, Copy)]
enum Token {
    Literal(u8),
    Match { length: u32, distance: u32 },
}
fn put_block(out: &mut BitSink, tokens: &[Token], last: bool, fixed: bool, large: bool, rng: &mut Rng) {
    out.put(last.into(), 1);
    out.put(if fixed { 1 } else { 2 }, 2);
    let places: Vec<(Place, Option<Place>)> = tokens
        .iter()
        .map(|t| match *t {
            Token::Literal(b) => (Place { code: b.into(), ..Default::default() }, None),
            Token::Match { length, distance } => {
                (place_of_length(length, large, rng), Some(place_of_distance(distance)))
            }
        })
        .collect();
    let (literal, distance);
    if fixed {
        let of = |i: u32| match i {
            0..144 => (0x30 + i, 8),
            144..256 => (0x190 + i - 144, 9),
            256..280 => (i - 256, 7),
            _ => (0xc0 + i - 280, 8),
        };
        literal = (0..288).map(of).collect();
        distance = (0..32).map(|i| (i, 5)).collect();
    } else {
        let mut literals = vec![0; 286];
        let mut distances = vec![0; if large { 32 } else { 30 }];
        literals[256] = 1;
        for (l, d) in &places {
            literals[l.code] += 1;
            if let Some(d) = d {
                distances[d.code] += 1;
            }
        }
        literal = make_code(&literals, 15, rng);
        distance = make_code(&distances, 15, rng);
        put_codes(out, &literal, &distance, rng);
    }
    for (l, d) in places {
        out.code(literal[l.code]);
        out.put(l.rest, l.bits);
        if let Some(d) = d {
            out.code(distance[d.code]);
            out.put(d.rest, d.bits);
        }
    }
    out.code(literal[256]);
}
/// How the lengths of the codes are written: 16 repeats the last one, 17 and 18 are zeros.
fn put_codes(out: &mut BitSink, literal: &[(u32, u32)], distance: &[(u32, u32)], rng: &mut Rng) {
    let (mut n, mut d) = (literal.len(), distance.len());
    while n > 257 && literal[n - 1].1 == 0 && !rng.one_in(20) {
        n -= 1;
    }
    while d > 1 && distance[d - 1].1 == 0 && !rng.one_in(20) {
        d -= 1;
    }
    let all: Vec<u32> = literal[..n].iter().chain(&distance[..d]).map(|c| c.1).collect();
    let (mut words, mut count) = (Vec::new(), [0; 19]);
    let mut i = 0;
    while i < all.len() {
        let same = all[i..].iter().take_while(|b| **b == all[i]).count();
        let (mut w, mut covers) = (Place { code: all[i] as usize, ..Default::default() }, 1);
        if all[i] == 0 && same >= 11 && !rng.one_in(9) {
            covers = same.min(11 + rng.below(128));
            w = Place { code: 18, rest: covers as u32 - 11, bits: 7 };
        } else if all[i] == 0 && same >= 3 && !rng.one_in(9) {
            covers = same.min(3 + rng.below(8));
            w = Place { code: 17, rest: covers as u32 - 3, bits: 3 };
        } else if i != 0 && all[i] == all[i - 1] && same >= 3 && !rng.one_in(9) {
            covers = same.min(3 + rng.below(4));
            w = Place { code: 16, rest: covers as u32 - 3, bits: 2 };
        }
        words.push(w);
        count[w.code] += 1;
        i += covers;
    }
    if count.iter().filter(|c| **c == 0).count() == 18 {
        count[usize::from(count[0] != 0)] += 1; // this code must be complete
    }
    let code = make_code(&count, 7, rng);
    const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
    let mut m = 19;
    while m > 4 && code[ORDER[m - 1]].1 == 0 {
        m -= 1;
    }
    out.put(n as u32 - 257, 5);
    out.put(d as u32 - 1, 5);
    out.put(m as u32 - 4, 4);
    ORDER[..m].iter().for_each(|i| out.put(code[*i].1, 3));
    for w in words {
        out.code(code[w.code]);
        out.put(w.rest, w.bits);
    }
}

/// Hands the stream out in portions of any size, each in memory of its own, so that every byte behind its end is somebody
/// else's.
struct Cut<'a> {
    left: &'a [u8],
    most: usize,
    rng: Rng,
    portion: Box<[u8]>,
}
impl Portions for Cut<'_> {
    fn next(&mut self) -> Res<&[u8]> {
        let (part, rest) = self.left.split_at(self.left.len().min(1 + self.rng.below(self.most)));
        self.left = rest;
        self.portion = part.into();
        Ok(&self.portion)
    }
}
/// What comes out, or nothing if the stream is damaged, and the four bytes behind it.
fn inflated(stream: &[u8], large: bool, most: usize, rng: &mut Rng) -> Option<(Vec<u8>, Vec<u8>)> {
    let step = 1 + if rng.one_in(3) { rng.below(20) } else { rng.below(100_000) };
    let cut = Cut { left: stream, most: step, rng: Rng::from(rng.number()), portion: Box::new([]) };
    let (mut source, mut inflate) = (BitSource::new(cut), Inflater::new(large));
    let mut out = Vec::new();
    while out.len() <= most {
        let data = inflate.next(&mut source).ok()?;
        if data.is_empty() {
            break;
        }
        out.extend_from_slice(data);
    }
    source.to_byte_border();
    let behind = (0..4).map_while(|_| source.byte()).collect();
    Some((out, behind))
}

fn deflate(n: usize, large: bool, rng: &mut Rng) {
    let (mut out, mut want) = (BitSink::default(), Vec::new());
    let window = if large { 65536 } else { 32768 };
    let letters = 1 + rng.below(256);
    let mut last = false;
    while !last {
        let until = if rng.one_in(4) { n.min(want.len() + rng.below(70_000)) } else { n };
        last = until == n && !rng.one_in(3);
        if rng.one_in(5) {
            // stored
            let size = until.max(want.len()) - want.len();
            let size = size.min(65535);
            last = last && want.len() + size >= n;
            out.put(last.into(), 1);
            out.put(0, 2);
            out.free = 0;
            out.put(size as u32 | (size as u32 ^ 0xffff) << 16, 32);
            for _ in 0..size {
                want.push(rng.number() as u8);
            }
            out.bytes.extend_from_slice(&want[want.len() - size..]);
            continue;
        }
        let mut tokens = Vec::new();
        let matches = rng.below(4);
        while want.len() < until {
            if want.is_empty() || rng.below(4) >= matches {
                want.push(rng.below(letters) as u8);
                tokens.push(Token::Literal(*want.last().unwrap()));
                continue;
            }
            let near = if rng.one_in(3) { 1 + rng.below(40) } else { window };
            let far = want.len().min(near);
            let distance = if rng.one_in(20) { far } else { 1 + rng.below(far) };
            let mut length = 3 + if rng.one_in(3) { rng.below(256) } else { rng.below(12) };
            if large && rng.one_in(200) {
                length = 3 + rng.below(65536);
            }
            for _ in 0..length {
                want.push(want[want.len() - distance]);
            }
            tokens.push(Token::Match { length: length as u32, distance: distance as u32 });
        }
        let fixed = rng.one_in(3);
        put_block(&mut out, &tokens, last, fixed, large, rng);
    }
    let stream = out.bytes;
    let more = [&stream[..], &[1, 2, 3, 4]].concat();
    let (got, behind) = inflated(&more, large, want.len(), rng).unwrap_or_else(|| panic!("{} bytes", want.len()));
    assert!(got == want && behind == [1, 2, 3, 4], "{} bytes", want.len());
    // an end that is missing is always noticed
    let cut = &stream[..rng.below(stream.len())];
    assert!(inflated(cut, large, want.len(), rng).is_none(), "{} bytes, end is missing", want.len());
    for _ in 0..2 {
        inflated(&damaged(&stream, rng), large, 20_000_000, rng);
    }
}
#[test]
fn deflate_and_deflate64() {
    let mut rng = Rng::new("deflate");
    for i in 0..or_long(1500, 30_000) {
        let most = if i % 7 == 0 { 400_000 } else { 6000 };
        let n = if i < 200 { i } else { rng.below(most) };
        deflate(n, i % 4 == 0, &mut rng);
    }
}
