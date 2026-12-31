//! The filter for x86 and x64 programs and their tables.
use furl_engine::base::{Buffer, SLACK};
use furl_engine::codec::exe::{Decoder, Encoder, Kind, Region, find_code};
use furl_tests::{Content, Guarded, Kind as Made, Rng, or_long};

const KINDS: [Kind; 6] =
    [Kind::X86, Kind::X64, Kind::Exceptions, Kind::Targets, Kind::FlaggedTargets, Kind::Relocations];
const TABLES: [Kind; 4] = [Kind::Exceptions, Kind::Targets, Kind::FlaggedTargets, Kind::Relocations];

#[derive(Default)]
struct Coders {
    encoder: Encoder,
    decoder: Decoder,
    main: Buffer<u8>,
    side: Vec<u8>,
}
impl Coders {
    /// Returns the coded size.
    #[track_caller]
    fn round_trip(&mut self, data: &[u8], regions: &[Region], what: &str) -> usize {
        let n = data.len();
        let from = Guarded::of(data, SLACK);
        unsafe { self.encoder.encode(from.bytes(), regions, &mut self.main, &mut self.side) };
        let (main, side) = (&self.main[..], &self.side[..]);
        assert!(main.len() <= n, "{what}: {n} bytes grew to {}", main.len());
        let (from, also) = (Guarded::of(main, SLACK), Guarded::of(side, SLACK));
        let mut out = Guarded::new(n, SLACK);
        assert!(unsafe { self.decoder.decode(from.bytes(), also.bytes(), out.mut_ptr(), n) }, "{what}: {n} bytes");
        assert!(out.intact(what) == data, "{what}: {n} bytes come back wrong");
        main.len() + side.len()
    }
}

/// Something that looks like compiled code: typical instructions, functions, jumps, calls and padding.
fn fake_code(size: usize, wide: bool, rng: &mut Rng) -> Vec<u8> {
    let mut b = Vec::with_capacity(size + 64);
    let (mut functions, mut starts) = (vec![0usize], Vec::<usize>::new());
    let mut open = Vec::<(usize, usize)>::new(); // place of a jump, number of the instruction it leads to
    while b.len() < size {
        // Most jumps lead to an instruction: one of the last, or the one that comes after a few more.
        open.retain(|(at, to)| {
            if *to == starts.len() {
                b[*at] = (b.len() - at - 1) as u8;
            }
            *to != starts.len()
        });
        starts.push(b.len());
        let mut jump = |op: u8, b: &mut Vec<u8>, rng: &mut Rng| {
            let last = starts[starts.len() - 1 - rng.below(starts.len().min(12))];
            match rng.below(16) {
                0 | 1 => b.extend([op, rng.number() as u8]),
                2..9 => b.extend([op, last.wrapping_sub(b.len() + 2) as u8]),
                _ => {
                    b.extend([op, 0]);
                    open.push((b.len() - 1, starts.len() + rng.below(12)));
                }
            }
        };
        let r = rng.below(8) as u8;
        let mut rest = None; // four bytes behind the instruction
        match rng.below(20) {
            0 | 1 => {
                if wide {
                    b.push(0x48);
                }
                let place = rng.below(16) as u8 * 8;
                b.extend([0x8b, 0x40 | r | r << 3, 0x24, place]);
            }
            2 => {
                if wide {
                    b.push(0x48);
                }
                b.extend([0x89, 0xc0 | r]);
            }
            3 => {
                b.push(0xe8);
                let to = functions[rng.below(functions.len())];
                rest = Some(to.wrapping_sub(b.len() + 4) as u32);
            }
            4 => jump(0x74 + (r & 1), &mut b, rng),
            5 => {
                b.extend([0x0f, 0x84]);
                rest = Some(rng.below(2000) as u32);
            }
            6 => {
                b.extend([0x8d, 0x05 | r << 3]);
                rest = Some((0x10_0000 + rng.below(64) as u32 * 8).wrapping_sub(b.len() as u32));
            }
            7 => {
                let place = rng.below(64) as u8;
                b.extend([0xc7, 0x40 | (r & 3), place]);
                rest = Some(rng.below(if r == 0 { 1 << 31 } else { 16 }) as u32);
            }
            8 => {
                b.extend([0x81, 0xec]);
                rest = Some(rng.below(4096) as u32);
            }
            9 => jump(0xeb, &mut b, rng),
            10 => {
                b.push(0xe9);
                rest = Some(0u32.wrapping_sub(rng.below(3000) as u32));
            }
            11 => b.extend([0x66, 0xc7, 0x45, r, 1, 2]),
            12 => {
                b.extend([0xf3, 0x0f, 0x10, 0x05]);
                rest = Some(rng.below(100_000) as u32);
            }
            13 => {
                let v = rng.below(32) as u8;
                b.extend([0x83, 0xc0 | r, v]);
            }
            14 if wide => {
                b.extend([0x48, 0xb8 | r]);
                b.extend((rng.below(1 << 31) as u32).to_le_bytes());
                rest = Some(rng.below(3) as u32);
            }
            15 => b.extend([0x0f, 0x1f, 0x44, 0, 0]),
            16 | 17 => {
                b.push(0xc3);
                let to = if r & 1 == 0 { 16 } else { 4 };
                let end = (b.len() + 6).next_multiple_of(to);
                b.resize(end, 0xcc);
                functions.push(end);
            }
            _ => b.push(0x50 | r),
        }
        if let Some(v) = rest {
            b.extend(v.to_le_bytes());
        }
    }
    b.truncate(size);
    b
}

/// Hardly anything but jumps: many of them are on their way at the same time, some to places that others lead to as well, and in between there are long runs of padding.
/// `returns`: so many of them at the end, one after the other.
fn jumps(size: usize, returns: usize, rng: &mut Rng) -> Vec<u8> {
    let mut b: Vec<u8> = Vec::with_capacity(size + 400);
    let mut starts = Vec::<usize>::new();
    let mut open = Vec::<(usize, usize, usize)>::new(); // place and size of a distance, number of the instruction it leads to
    while b.len() + returns < size {
        let here = starts.len();
        open.retain(|&(at, bytes, to)| {
            let distance = b.len() - at - bytes;
            if to == here && (bytes == 4 || distance < 128) {
                b[at..at + bytes].copy_from_slice(&(distance as u32).to_le_bytes()[..bytes]);
            }
            to != here
        });
        starts.push(b.len());
        let near = rng.one_in(3);
        match rng.below(12) {
            0..7 => {
                b.extend(match (near, rng.one_in(3)) {
                    (true, true) => &[0xe9][..],
                    (true, false) => &[0x0f, 0x85],
                    (false, true) => &[0xeb],
                    (false, false) => &[0x74],
                });
                let (at, bytes) = (b.len(), if near { 4 } else { 1 });
                let back = starts[here - rng.below(if near { 300 } else { 30 }).min(here)];
                let distance = back.wrapping_sub(at + bytes) as u32;
                b.extend(&distance.to_le_bytes()[..bytes]);
                if rng.one_in(4) {
                    b[at] = rng.number() as u8;
                } else if !rng.one_in(3) {
                    // often where another one leads already
                    let known = open.get(rng.below(open.len() + 9)).map(|x| x.2);
                    open.push((at, bytes, known.unwrap_or(here + 1 + rng.below(if near { 200 } else { 40 }))));
                }
            }
            7 | 8 => b.push(0xc3),
            9 if rng.one_in(9) => b.resize(b.len() + 1 + rng.below(300), 0xcc),
            _ => b.push(0x50 | rng.below(8) as u8),
        }
    }
    b.resize(size, 0xc3);
    b
}

/// A table as a linker would write it, of about `size` bytes.
fn fake_table(size: usize, kind: Kind, rng: &mut Rng) -> Vec<u8> {
    let mut b = Vec::with_capacity(size + 9000);
    let (mut at, mut info) = (0x1000u32, 0x80000u32);
    while b.len() < size {
        match kind {
            Kind::Relocations => {
                let header = b.len();
                b.extend(at.to_le_bytes());
                b.extend([0; 4]);
                let mut offset = rng.below(64) * 8;
                while offset < 4096 {
                    b.extend((10 << 12 | offset as u16).to_le_bytes());
                    offset += 8 * if rng.one_in(4) { 1 + rng.below(30) } else { 1 };
                }
                b.resize(b.len().next_multiple_of(4), 0);
                let n = (b.len() - header) as u32;
                b[header + 4..header + 8].copy_from_slice(&n.to_le_bytes());
                at += if rng.one_in(8) { 8192 } else { 4096 };
            }
            Kind::Exceptions => {
                let length = 1 + rng.below(700) as u32;
                let mut about = info - rng.below(40) as u32 * 4;
                if !rng.one_in(3) {
                    info += 4 + rng.below(7) as u32 * 4;
                    about = info;
                }
                [at, at + length, about].iter().for_each(|v| b.extend(v.to_le_bytes()));
                at += length;
                if !rng.one_in(4) {
                    at = at.next_multiple_of(16);
                }
            }
            _ => {
                b.extend(at.to_le_bytes());
                if kind == Kind::FlaggedTargets {
                    b.push(rng.one_in(50).into());
                }
                at += 16 + rng.below(60) as u32 * 16;
            }
        }
    }
    b
}
/// Random bytes, bytes that make instructions long, text, padding, zeros.
fn noise(size: usize, kind: usize, rng: &mut Rng) -> Vec<u8> {
    const LIVELY: [u8; 22] = [
        0x0f, 0x48, 0x66, 0xff, 0xf6, 0x04, 0x8b, 0x40, 0x24, 0x25, 0xc4, 0x62, 0xcc, 0x90, 0xb8, 0x1f, 0x67, 0xf7,
        0xa1, 0xe8, 0xe9, 0x0f,
    ];
    (0..size)
        .map(|_| match kind {
            0 => rng.number() as u8,
            1 => *rng.pick(&LIVELY),
            2 => *rng.pick(b"the quick brown fox\n"),
            3 => 0xcc,
            _ => 0,
        })
        .collect()
}
fn whole(b: &[u8], kind: Kind) -> [Region; 1] {
    [Region { offset: 0, size: b.len() as u32, address: 0, kind }]
}

/// Streams as they are in existing archives, with something for every model. They must come out as they did when this was
/// written, for ever.
#[test]
fn frozen() {
    const SIZE: usize = 15707;
    const FINGERPRINT: u64 = 431_659_108_888_225_215;
    let main = Guarded::of(include_bytes!("frozen-main.bin"), SLACK);
    let side = Guarded::of(include_bytes!("frozen-side.bin"), SLACK);
    let mut out = Guarded::new(SIZE, SLACK);
    let good = unsafe { Decoder::default().decode(main.bytes(), side.bytes(), out.mut_ptr(), SIZE) };
    let mix = |h: u64, b: &u8| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3);
    let fingerprint = out.intact("frozen").iter().fold(0xcbf2_9ce4_8422_2325, mix);
    assert!(good && fingerprint == FINGERPRINT, "the format has changed: old archives cannot be read");
}

/// The same with a great many jumps. Made by Furl 1.5.5, before the lists of targets were kept in registers.
#[test]
fn frozen_jumps() {
    let (mut rng, mut c) = (Rng::from(5), Coders::default());
    let of = |size: usize, returns: usize, kind: Kind, rng: &mut Rng| (jumps(size, returns, rng), kind);
    let all = [
        of(30_000, 0, Kind::X64, &mut rng),
        of(24_000, 8_500, Kind::X64, &mut rng),
        of(12_000, 100, Kind::X86, &mut rng),
        (vec![0xc3; 20_000], Kind::X64),
    ];
    let mut packed: Vec<u8> = Vec::new();
    for (code, kind) in &all {
        c.round_trip(code, &whole(code, *kind), "jumps");
        for part in [&c.main[..], &c.side] {
            packed.extend((part.len() as u32).to_le_bytes());
            packed.extend(part);
        }
    }
    let file = "tests/codecs/frozen-jumps.bin";
    if std::env::var_os("FURL_FREEZE").is_some() {
        std::fs::write(file, &packed).unwrap();
    }
    let frozen = std::fs::read(file).unwrap();
    let mut rest = &frozen[..];
    let mut part = || {
        let size = u32::from_le_bytes(rest.split_off(..4).unwrap().try_into().unwrap()) as usize;
        Guarded::of(rest.split_off(..size).unwrap(), SLACK)
    };
    for (i, (code, _)) in all.iter().enumerate() {
        let (main, side, mut out) = (part(), part(), Guarded::new(code.len(), SLACK));
        let good = unsafe { c.decoder.decode(main.bytes(), side.bytes(), out.mut_ptr(), code.len()) };
        assert!(good && out.intact("jumps") == code, "{i}: the format has changed, old archives cannot be read");
    }
    assert!(packed == frozen, "something else comes out now");
}

/// The same as `frozen_jumps` with others, which only have to come back.
#[test]
fn many_jumps() {
    let (mut rng, mut c) = (Rng::new("jumps"), Coders::default());
    for i in 0..or_long(60, 2000) {
        let size = rng.below(if i % 6 == 0 { 300_000 } else { 70_000 });
        let returns = if rng.one_in(3) { rng.below(size + 1) } else { 0 };
        let code = jumps(size, returns, &mut rng);
        let kind = if rng.one_in(3) { Kind::X86 } else { Kind::X64 };
        let all = whole(&code, kind);
        c.round_trip(&code, if size == 0 { &[] } else { &all }, &format!("jumps {i}"));
    }
}

#[test]
fn anything_can_be_called_code() {
    let (mut rng, mut c) = (Rng::new("code"), Coders::default());
    // every tiny size, to catch instructions that are cut off
    for size in 0..=64 {
        for of in 0..5 {
            let b = noise(size, of, &mut rng);
            for kind in KINDS {
                let r = Region { offset: 0, size: size as u32, address: rng.number() as u32, kind };
                c.round_trip(&b, if size == 0 { &[] } else { std::slice::from_ref(&r) }, "tiny");
            }
        }
    }
    for i in 0..or_long(120, 3000) {
        let size = rng.below(if i % 8 == 0 { 2_000_000 } else { 200_000 });
        let (wide, of) = (rng.one_in(2), rng.below(8));
        let mut b = if of < 5 { noise(size, of, &mut rng) } else { fake_code(size, wide, &mut rng) };
        if of == 7 && size != 0 {
            for _ in 0..200 {
                let at = rng.below(size);
                b[at] = rng.number() as u8;
            }
        }
        // up to four regions of any kind with gaps of any size, also at the very ends
        let (mut regions, mut at) = (Vec::new(), 0);
        for _ in 0..rng.below(5) {
            at += if rng.one_in(3) { 0 } else { rng.below(3000) };
            if at >= size {
                break;
            }
            let n = if rng.one_in(4) { size - at } else { 1 + rng.below(size - at) };
            let address = if rng.one_in(4) { rng.number() as u32 } else { 0x1000 + at as u32 };
            let usual = if wide { Kind::X64 } else { Kind::X86 };
            let kind = if rng.one_in(4) { *rng.pick(&KINDS) } else { usual };
            regions.push(Region { offset: at as u32, size: n as u32, address, kind });
            at += n;
        }
        c.round_trip(&b, &regions, &format!("round {i}"));
    }
}

/// Tables that are what they claim to be, with and without flaws, and pieces of them.
#[test]
fn tables() {
    let (mut rng, mut c) = (Rng::new("tables"), Coders::default());
    for i in 0..or_long(200, 6000) {
        let kind = *rng.pick(&TABLES);
        let mut b = fake_table(100 + rng.below(60_000), kind, &mut rng);
        let perfect = b.len();
        match i % 3 {
            0 => _ = b.drain(..rng.below(perfect)),
            1 => (0..5).for_each(|_| b[rng.below(perfect)] ^= 1 + rng.below(255) as u8),
            _ => {}
        }
        let coded = c.round_trip(&b, &whole(&b, kind), "table");
        assert!(i % 3 != 2 || coded < perfect / 2 + 100, "{kind:?}: {coded} of {perfect} bytes");
    }
}

/// Lists of symbols grow while a block is coded, more than once in large ones, and must not lose anything by that.
#[test]
fn large_blocks_of_everything() {
    let (mut rng, mut c) = (Rng::new("large"), Coders::default());
    for i in 0..or_long(6, 60) {
        let (mut b, mut regions) = (Vec::new(), Vec::new());
        for _ in 0..3 + rng.below(12) {
            let (kind, size) = (*rng.pick(&KINDS), 50_000 + rng.below(700_000));
            let part = match kind {
                Kind::X86 | Kind::X64 => fake_code(size, kind == Kind::X64, &mut rng),
                _ => fake_table(size, kind, &mut rng),
            };
            let offset = b.len() as u32;
            regions.push(Region { offset, size: part.len() as u32, address: 0x1000 + offset, kind });
            b.extend(part);
        }
        // fresh ones, so that their memory has to grow
        c = if i % 2 == 0 { Coders::default() } else { c };
        c.round_trip(&b, &regions, &format!("large block {i}"));
    }
}

#[test]
fn code_is_found() {
    let (mut rng, mut regions) = (Rng::new("found"), Vec::new());
    for of in 0..5 {
        find_code(&noise(1 << 20, of, &mut rng), 0, &mut regions);
        assert!(regions.is_empty(), "code in noise of kind {of}");
    }
    let tail = noise(100_000, 2, &mut rng);
    let code = fake_code(300_000, true, &mut rng);
    find_code(&[&tail[..], &code, &tail].concat(), 0x5000, &mut regions);
    let [r] = regions[..] else { panic!("{} regions", regions.len()) };
    assert_eq!((r.kind, r.address), (Kind::X64, r.offset + 0x5000));
    assert!((92_000..108_000).contains(&r.offset) && (280_000..312_000).contains(&r.size), "{r:?}");

    // a counter and a byte that is always the same: these are no addresses of functions
    for step in [1, 16, 4096] {
        let counter: Vec<u8> =
            (1000..20_000).flat_map(|i| [&u32::to_le_bytes(i * step)[..], &[0x2d]].concat()).collect();
        find_code(&counter, 0, &mut regions);
        assert!(regions.is_empty(), "{step}: {regions:?}");
    }

    // tables between text, at an odd place of a file
    for kind in TABLES {
        let front = noise(9 + 4 * rng.below(5000), 2, &mut rng);
        let table = fake_table(30_000, kind, &mut rng);
        find_code(&[&front[..], &table, &tail].concat(), 3, &mut regions);
        let [r] = regions[..] else { panic!("{} regions for {kind:?}", regions.len()) };
        assert_eq!((r.kind, r.offset as usize), (kind, front.len()));
        assert!((table.len() - 12..=table.len()).contains(&(r.size as usize)), "{r:?}, not {}", table.len());
    }
}

/// Programs inside of programs, cut off, with damaged headers: whatever is found has to be in order and inside.
#[test]
fn programs_in_programs() {
    let (mut rng, mut content) = (Rng::new("nested"), Content::new("nested"));
    let own = std::fs::read(std::env::current_exe().unwrap()).unwrap();
    let (mut c, mut regions) = (Coders::default(), Vec::new());
    for i in 0..or_long(200, 5000) {
        let mut b = noise(rng.below(3000), 2, &mut rng);
        for _ in 0..1 + rng.below(5) {
            let size = 1000 + rng.below(400_000);
            let from = if rng.one_in(3) { rng.below(own.len() - size) } else { 0 };
            let part = if rng.one_in(4) { content.make(Made::Program, size) } else { own[from..from + size].to_vec() };
            let at = rng.below(b.len() + 1);
            b.splice(at..at, part);
        }
        for _ in 0..rng.below(20) {
            let at = rng.below(b.len().min(6000));
            b[at] ^= 1 << rng.below(8);
        }
        find_code(&b, rng.number() as u32, &mut regions);
        let mut end = 0;
        for r in &regions {
            assert!(r.size != 0 && r.offset >= end && r.offset as usize + r.size as usize <= b.len(), "round {i}");
            end = r.offset + r.size;
        }
        c.round_trip(&b, &regions, &format!("programs in programs, round {i}"));
    }
}
