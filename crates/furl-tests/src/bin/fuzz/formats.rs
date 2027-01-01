//! Hostile archives of other kinds: ZIP, TAR, ZPAQ and 7z files put together from random parts, TAR files packed with GZIP, LZ4, BZIP2, XZ or Zstandard, and disks. Their checksums are right,
//! but sizes, offsets, names, kinds and flags often are not. The engine may refuse them. It must not crash or hang, list
//! names that lead elsewhere or come twice, write outside the chosen folder, keep quiet about files that are missing, or
//! change or lose anything in an update that only adds a file, whether they lie in a folder or in an archive. All of that goes for a disk that does not read some places as well, and there
//! nothing may come out that is wrong.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use furl_engine::archive::io::{BadDisk, key_of, pretend_bad, repair};
use furl_engine::archive::other::crc32;
use furl_engine::archive::other::pack::{Method, pack_part};
use furl_engine::{Archive, CreateOptions, Level, StopToken, UpdateRequest};
use furl_tests::disks;
use furl_tests::handmade::{self, Lz4, join};
use furl_tests::system::Opened;
use furl_tests::{BAD_SECTOR, Files, Quietly, Rng, change, files_in, input, open_with};

use crate::desk::files_below;
use crate::leftovers::refused;
use crate::watch::{
    allow_more_memory, begin_case, check, clear, count as tally, end_case, literal, note, options, print_tally,
    run_cases, save_file,
};

type Bytes = Vec<u8>;

fn noise(n: usize, rng: &mut Rng) -> Bytes {
    (0..n).map(|_| rng.number() as u8).collect()
}
/// Up to so many bytes.
fn some_noise(most: usize, rng: &mut Rng) -> Bytes {
    let n = rng.below(most);
    noise(n, rng)
}
/// A number as it is, or now and then one that is dangerous.
fn spoiled(v: u64, one_in: usize, rng: &mut Rng) -> u64 {
    if !rng.one_in(one_in) {
        return v;
    }
    let bit = 1 << rng.below(64);
    let (up, down) = (v.wrapping_add(1), v.wrapping_sub(1));
    let any = rng.number();
    *rng.pick(&[0, up, down, u64::MAX, 0xffff_ffff, i64::MAX as u64, any, v ^ bit])
}
fn some_data(rng: &mut Rng) -> Bytes {
    match rng.below(6) {
        0 => Bytes::new(),
        1 => b"x".to_vec(),
        2 => some_noise(3000, rng),
        3 => {
            let letter = b'a' + rng.below(26) as u8;
            vec![letter; rng.below(200_000)]
        }
        4 => (0..rng.below(500)).flat_map(|_| format!("word{} ", rng.below(50)).into_bytes()).collect(),
        _ => some_noise(100, rng),
    }
}
fn some_name(rng: &mut Rng) -> Bytes {
    const PARTS: [&[u8]; 33] = [
        b"a",
        b"b",
        b"A",
        b"B",
        b"..",
        b".",
        b"",
        b"c.txt",
        b"C.TXT",
        b"nul",
        b"con.txt",
        b"a.",
        b"a ",
        b"a_",
        b"x:y",
        b"x?y",
        b"x_y",
        b"C:",
        b"\\",
        b"..\\up",
        b"\\\\srv\\x",
        b"com1",
        b"\xc3\xa4",
        b"\xff\xfe",
        b"\x84",
        b"\x01",
        b"\n",
        b"~1",
        b"PROGRA~1",
        b"a:$DATA",
        b"%41",
        b"\xed\xa0\x80",
        b"a::$INDEX_ALLOCATION",
    ];
    let mut s = Bytes::new();
    if rng.one_in(20) {
        s.push(b'/');
    }
    for i in 0..1 + rng.below(4) {
        if i != 0 {
            s.push(if rng.one_in(10) { b'\\' } else { b'/' });
        }
        match rng.below(PARTS.len() + 1) {
            33 => s.extend([b'n'; 260]),
            k => s.extend(PARTS[k]),
        }
    }
    if rng.one_in(30) {
        s.push(b'/');
    }
    if rng.one_in(50) {
        s.splice(..0, b"d/".repeat(rng.below(100)));
    }
    s
}

// ---- archives

/// Bytes one behind the other.
#[derive(Default)]
struct Out(Bytes);
impl Out {
    fn b(&mut self, b: impl AsRef<[u8]>) -> &mut Self {
        self.0.extend_from_slice(b.as_ref());
        self
    }
    /// The lowest bytes of a number, little-endian.
    fn n(&mut self, v: u64, bytes: usize) -> &mut Self {
        self.b(&v.to_le_bytes()[..bytes])
    }
}
fn out() -> Out {
    Out::default()
}

fn deflated(data: &[u8], rng: &mut Rng) -> Bytes {
    if rng.one_in(6) {
        return some_noise(200, rng);
    }
    if data.is_empty() {
        return b"\x03\0".to_vec();
    }
    let mut s = pack_part(Method::Deflate, Level::Balanced, data, &StopToken::new()).unwrap();
    if rng.one_in(10) {
        let at = rng.below(s.len());
        s[at] ^= 1 << rng.below(8);
    }
    if rng.one_in(20) {
        s.truncate(rng.below(s.len() + 1));
    }
    s
}

fn zip(rng: &mut Rng) -> Bytes {
    const METHODS: [u64; 16] = [0, 0, 0, 8, 8, 8, 8, 9, 12, 14, 93, 95, 98, 99, 1, 77];
    const OUTSIDE: [u64; 4] = [0, 0, 0o100755 << 16, 0o120777 << 16];
    let mut all = Out(if rng.one_in(20) { some_noise(50, rng) } else { Bytes::new() });
    let (front, count) = (all.0.len() as u64, rng.below(8) as u64);
    let (mut directory, mut name) = (out(), b"a".to_vec());
    for _ in 0..count {
        if !rng.one_in(7) {
            name = some_name(rng);
        }
        let (data, method, at) = (some_data(rng), *rng.pick(&METHODS), all.0.len() as u64);
        let packed = match method {
            0 => data.clone(),
            8 | 9 => deflated(&data, rng),
            _ => some_noise(300, rng),
        };
        let crc = if rng.one_in(20) { rng.number() } else { crc32(0, &data).into() };
        let mut flags = if rng.one_in(3) { 0 } else { 0x800 }; // names in UTF-8
        if rng.one_in(10) {
            flags |= 8; // sizes behind the data
        }
        if rng.one_in(25) {
            flags |= 1; // encrypted
        }
        if rng.one_in(30) {
            flags |= rng.below(65536) as u64;
        }
        let mut head = out();
        head.n(flags, 2).n(method, 2).n(rng.below(1 << 31) as u64, 4);
        let mut facts = out();
        facts.n(crc, 4).n(packed.len() as u64, 4).n(data.len() as u64, 4);
        let extra = if rng.one_in(8) { some_noise(30, rng) } else { Bytes::new() };
        all.b(b"PK\x03\x04").n(20, 2).b(&head.0);
        all.b(if flags & 8 != 0 { &[0; 12] } else { &facts.0[..] });
        all.n(spoiled(name.len() as u64, 100, rng), 2).n(spoiled(extra.len() as u64, 100, rng), 2);
        all.b(if rng.one_in(30) { some_name(rng) } else { name.clone() }).b(extra).b(&packed);
        if flags & 8 != 0 {
            all.b(b"PK\x07\x08").b(facts.0);
        }
        if rng.one_in(25) {
            all.b(some_noise(60, rng));
        }

        let mut size = spoiled(data.len() as u64, 25, rng);
        let mut packed_size = spoiled(packed.len() as u64, 25, rng);
        let mut place = spoiled(at, 25, rng);
        let mut fields = out();
        if rng.one_in(12) {
            // numbers of 64 bits
            fields.n(1, 2).n(spoiled(24, 10, rng), 2).n(size, 8).n(packed_size, 8).n(place, 8);
            (size, packed_size, place) = (u64::MAX, u64::MAX, u64::MAX);
        }
        if rng.one_in(10) {
            fields.n(0x000a, 2).n(spoiled(32, 10, rng), 2).n(0, 4).n(1, 2).n(24, 2).b(noise(24, rng));
        }
        if rng.one_in(10) {
            fields.n(0x5455, 2).n(spoiled(5, 10, rng), 2).n(1, 1).b(noise(4, rng));
        }
        if rng.one_in(12) {
            let other = some_name(rng);
            fields.n(0x7075, 2).n(spoiled(5 + other.len() as u64, 25, rng), 2).n(1, 1);
            fields.n(crc32(0, &name).into(), 4).b(other);
        }
        if rng.one_in(20) {
            fields.b(some_noise(20, rng));
        }
        let made_by = if rng.one_in(3) { 3 } else { 0 };
        directory.b(b"PK\x01\x02").n(20, 1).n(made_by, 1).n(20, 2).b(&head.0);
        directory.n(crc, 4).n(packed_size, 4).n(size, 4).n(spoiled(name.len() as u64, 100, rng), 2);
        directory.n(spoiled(fields.0.len() as u64, 100, rng), 2).n(0, 2).n(spoiled(0, 100, rng), 2).n(0, 2);
        let outside = if rng.one_in(8) { rng.number() } else { *rng.pick(&OUTSIDE) };
        directory.n(outside, 4).n(place, 4).b(&name).b(fields.0);
    }
    let (at, size) = (all.0.len() as u64, directory.0.len() as u64);
    all.b(directory.0);
    if rng.one_in(8) {
        let end = all.0.len() as u64;
        all.b(b"PK\x06\x06").n(44, 8).n(45, 2).n(45, 2).n(0, 8);
        [count, count, size, at].iter().for_each(|v| _ = all.n(spoiled(*v, 25, rng), 8));
        all.b(b"PK\x06\x07").n(0, 4).n(spoiled(end, 25, rng), 8).n(1, 4);
    }
    let comment = if rng.one_in(10) { some_noise(200, rng) } else { Bytes::new() };
    all.b(b"PK\x05\x06").n(0, 4).n(spoiled(count, 50, rng), 2).n(spoiled(count, 50, rng), 2);
    let said = if rng.one_in(2) { at } else { at - front };
    all.n(spoiled(size, 50, rng), 4).n(spoiled(said, 50, rng), 4);
    all.n(spoiled(comment.len() as u64, 50, rng), 2).b(comment);
    if rng.one_in(25) {
        all.b(some_noise(100, rng));
    }
    all.0
}

fn octal(v: u64, digits: usize) -> Bytes {
    let mut s = format!("{v:0digits$o}").into_bytes();
    s.truncate(digits);
    s
}
/// `map`: of a file with holes, where its parts belong, as the header has it.
#[derive(Default)]
struct Member<'a> {
    name: &'a [u8],
    data: &'a [u8],
    kind: u8,
    link: &'a [u8],
    size: u64,
    gnu: bool,
    map: &'a [u8],
}
fn tar_member(m: Member, rng: &mut Rng) -> Bytes {
    let mut h = [0u8; 512];
    let mut put = |at: usize, s: &[u8]| h[at..at + s.len()].copy_from_slice(s);
    let cut = |s: &'_ [u8]| s[..s.len().min(100)].to_vec();
    put(0, &cut(m.name));
    put(100, &octal(if rng.one_in(5) { rng.below(1 << 21) as u64 } else { 0o755 }, 7));
    put(108, &octal(rng.below(3) as u64 * 1000, 7));
    put(116, &octal(0, 7));
    put(124, &octal(m.size, 11));
    if m.size >> 33 != 0 || rng.one_in(30) {
        // a binary number, with a mark in front
        put(128, &m.size.to_be_bytes());
        put(124, &[if rng.one_in(10) { 0xff } else { 0x80 }, 0, 0, 0]);
    }
    put(136, &octal(rng.below(1 << 33) as u64, 11));
    put(148, b"        ");
    put(156, &[m.kind]);
    put(157, &cut(m.link));
    put(257, if m.gnu { b"ustar  \0" } else { b"ustar\x0000" });
    if rng.one_in(5) {
        put(265, b"tom");
    }
    if matches!(m.kind, b'3' | b'4') {
        put(329, &octal(1, 7));
        put(337, &octal(3, 7));
    }
    put(386, m.map);
    let sum: u32 = h.iter().map(|b| u32::from(*b)).sum();
    h[148..154].copy_from_slice(&octal(u64::from(sum) + u64::from(rng.one_in(100)), 6));
    h[154] = 0;
    let mut all = [&h[..], m.data].concat();
    all.resize(all.len().next_multiple_of(512), 0);
    all
}
fn pax(key: &str, value: &[u8], rng: &mut Rng) -> Bytes {
    let rest = key.len() + value.len() + 3;
    let mut n = rest + 1;
    while n.to_string().len() + rest != n {
        n = n.to_string().len() + rest;
    }
    [format!("{} {key}=", spoiled(n as u64, 50, rng)).as_bytes(), value, b"\n"].concat()
}
fn tar(rng: &mut Rng) -> Bytes {
    const KEYS: [&str; 14] = [
        "path",
        "linkpath",
        "size",
        "mtime",
        "GNU.sparse.size",
        "GNU.sparse.numblocks",
        "GNU.sparse.map",
        "GNU.sparse.realsize",
        "GNU.sparse.major",
        "hdrcharset",
        "SCHILY.xattr.a",
        "SCHILY.fflags",
        "uid",
        "atime",
    ];
    let mut all = Bytes::new();
    let mut names = vec![b"a".to_vec()];
    let gnu = rng.one_in(2);
    // says more about the next one
    let about = |name: &[u8], data: Bytes, kind, gnu, rng: &mut Rng| {
        tar_member(Member { name, data: &data, kind, size: data.len() as u64, gnu, ..Default::default() }, rng)
    };
    for _ in 0..rng.below(10) {
        let data = some_data(rng);
        let name = if rng.one_in(5) { rng.pick(&names).clone() } else { some_name(rng) };
        names.push(name.clone());
        let other = if rng.one_in(3) { some_name(rng) } else { rng.pick(&names).clone() };
        if rng.one_in(16) {
            let facts = pax("comment", b"x", rng);
            all.extend(about(b"g", facts, b'g', gnu, rng));
        }
        if rng.one_in(7) {
            let shift = rng.below(64);
            let value = if rng.one_in(2) { some_name(rng) } else { (rng.number() >> shift).to_string().into_bytes() };
            let key = *rng.pick(&KEYS);
            // Whatever the library does not know here changes how it reads other files, behind and even after an update.
            let value = if key == "GNU.sparse.major" { rng.below(2).to_string().into_bytes() } else { value };
            let facts = pax(key, &value, rng);
            all.extend(about(b"x", facts, b'x', gnu, rng));
        }
        if rng.one_in(16) {
            let mut long = some_name(rng);
            long.resize(long.len() + rng.below(300), b'l');
            long.push(0);
            let kind = if rng.one_in(3) { b'K' } else { b'L' };
            all.extend(about(b"././@LongLink", long, kind, true, rng));
        }
        let kind = *rng.pick(b"00000\x00551123467VDMSZ");
        if kind == b'S' {
            let (mut map, mut at, mut left) = (Bytes::new(), 0, data.len());
            for n in (0..1 + rng.below(4)).rev() {
                let part = if n == 0 { left } else { rng.below(left + 1) };
                at += rng.below(100_000);
                for v in [at, part] {
                    map.extend(octal(spoiled(v as u64, 25, rng), 11));
                    map.push(0);
                }
                at += part;
                left -= part;
            }
            map.resize(97, 0);
            let end = at + rng.below(100_000);
            map.extend(octal(spoiled(end as u64, 25, rng), 11));
            let (size, link) = (data.len() as u64, &b""[..]);
            all.extend(tar_member(Member { name: &name, data: &data, kind, link, size, gnu: true, map: &map }, rng));
            continue;
        }
        let full = matches!(kind, b'0' | 0 | b'7' | b'Z') || rng.one_in(20);
        let data = if full { &data[..] } else { &[] };
        let link = if matches!(kind, b'1' | b'2') { &other[..] } else { &[] };
        let size = spoiled(data.len() as u64, 50, rng);
        all.extend(tar_member(Member { name: &name, data, kind, link, size, gnu, map: &[] }, rng));
        if rng.one_in(50) {
            all.extend(noise(512, rng));
        }
    }
    if !rng.one_in(10) {
        all.extend([0; 1024]);
    }
    if rng.one_in(25) {
        all.extend(some_noise(2000, rng));
    }
    if rng.one_in(25) {
        all.truncate(rng.below(all.len() + 1));
    }
    all
}

fn gzip(rng: &mut Rng) -> Bytes {
    let data = if rng.one_in(4) { some_data(rng) } else { tar(rng) };
    let mut all = out();
    for _ in 0..if rng.one_in(10) { 1 + rng.below(3) } else { 1 } {
        let most = if rng.one_in(10) { 256 } else { 32 };
        let flags = if rng.one_in(3) { rng.below(most) as u64 } else { 0 };
        all.b(b"\x1f\x8b\x08").n(flags, 1).b(noise(6, rng));
        if flags & 4 != 0 {
            all.b(b"\x05\0extra");
        }
        for text in [8, 16] {
            if flags & text != 0 {
                all.b(if rng.one_in(30) { &b"text"[..] } else { b"text\0" });
            }
        }
        if flags & 2 != 0 {
            all.b(noise(2, rng));
        }
        let crc = if rng.one_in(20) { rng.number() } else { crc32(0, &data).into() };
        all.b(deflated(&data, rng)).n(crc, 4).n(spoiled(data.len() as u64, 40, rng), 4);
        if rng.one_in(20) {
            all.b(vec![0; rng.below(20)]);
        }
    }
    if rng.one_in(30) {
        all.b(some_noise(20, rng));
    }
    all.0
}

/// Frames for LZ4. Where there are checksums they are right for what has been spoiled before, so that it gets as far as possible.
fn lz4(rng: &mut Rng) -> Bytes {
    let mut all = out();
    for _ in 0..1 + rng.below(3) {
        let data = if rng.one_in(3) { some_data(rng) } else { tar(rng) };
        let mut b = match rng.below(8) {
            0 => handmade::old_lz4(&data),
            1 => join(&[
                &(0x184d_2a50 + rng.below(16) as u32).to_le_bytes(),
                &spoiled(9, 5, rng).to_le_bytes()[..4],
                &noise(9, rng),
            ]),
            2 => {
                // a block of anything
                let (flags, block) =
                    (0x40 | (rng.below(16) as u8) << 2 | u8::from(rng.one_in(20)), some_noise(400, rng));
                let head = [flags, *rng.pick(&[0x40, 0x50, 0x60, 0x70, 0x70, 0xf0])];
                let mut o = out();
                o.n(handmade::LZ4.into(), 4).b(head).n(u64::from(handmade::xxh32(&head) >> 8), 1);
                o.n(spoiled(block.len() as u64, 10, rng), 4).b(&block);
                if flags & 16 != 0 {
                    o.n(handmade::xxh32(&block).into(), 4);
                }
                o.n(0, 4);
                o.0
            }
            _ => handmade::lz4(&data, Lz4 { flags: (rng.below(16) as u8) << 2, blocks: 4 + rng.below(4) as u8 }),
        };
        for _ in 0..if rng.one_in(2) { rng.below(4) } else { 0 } {
            let at = rng.below(b.len());
            b[at] ^= 1 << rng.below(8);
        }
        if rng.one_in(20) {
            b.truncate(rng.below(b.len() + 1));
        }
        all.b(b);
    }
    all.0
}

/// Now and then a few wrong bits, or something is missing at the end.
fn with_wrong_bits(mut b: Bytes, rng: &mut Rng) -> Bytes {
    for _ in 0..if rng.one_in(2) && !b.is_empty() { rng.below(4) } else { 0 } {
        // half of them in front, where it says what follows
        let most = if rng.one_in(2) { b.len() } else { b.len().min(40) };
        b[rng.below(most)] ^= 1 << rng.below(8);
    }
    if rng.one_in(20) {
        b.truncate(rng.below(b.len() + 1));
    }
    b
}
/// Files of BZIP2 or XZ, one behind the other.
fn squeezed(method: Method, rng: &mut Rng) -> Bytes {
    let mut all = out();
    for _ in 0..if rng.one_in(6) { 1 + rng.below(3) } else { 1 } {
        let data = if rng.one_in(4) { some_data(rng) } else { tar(rng) };
        let packed = pack_part(method, Level::Fast, &data, &StopToken::new()).unwrap_or_default();
        let mut b = with_wrong_bits(packed, rng);
        if method == Method::Xz && !rng.one_in(4) {
            sum_up_xz(&mut b);
        }
        all.b(b);
        if rng.one_in(10) {
            let n = rng.below(20);
            all.b(if rng.one_in(2) { vec![0; n] } else { noise(n, rng) });
        }
    }
    all.0
}
/// Makes the checksums of an .xz file right for what it says about its parts: at its beginning, in front of its first block, in the list of blocks, and at its end.
fn sum_up_xz(b: &mut Bytes) {
    let n = b.len();
    let mut sum = |from: usize, to: usize, at: usize| {
        if from < to && to <= n && at + 4 <= n {
            let sum = crc32(0, &b[from..to]);
            b[at..at + 4].copy_from_slice(&sum.to_le_bytes());
        }
    };
    if n < 32 {
        return;
    }
    sum(6, 8, 8);
    let head = |b: &Bytes| 4 * (usize::from(b[12]) + 1);
    let list = |b: &Bytes| 4 * (u32::from_le_bytes(b[n - 8..n - 4].try_into().unwrap()) as usize + 1);
    sum(n - 8, n - 2, n - 12);
    let (head, list) = (head(b), list(b));
    let mut sum = |from: usize, to: usize| {
        let sum = crc32(0, &b[from..to]);
        b[to..to + 4].copy_from_slice(&sum.to_le_bytes());
    };
    if 12 + head <= n {
        sum(12, 12 + head - 4);
    }
    if list >= 8 && list + 24 <= n {
        sum(n - 12 - list, n - 12 - 4);
    }
}
/// Frames of Zstandard, made by hand: every block is stored or one byte many times, and some say something else about themselves.
fn zstandard(rng: &mut Rng) -> Bytes {
    let mut all = out();
    for _ in 0..if rng.one_in(6) { 1 + rng.below(3) } else { 1 } {
        if rng.one_in(10) {
            let n = rng.below(30);
            all.n(0x184d_2a50 + rng.below(16) as u64, 4).n(spoiled(n as u64, 10, rng), 4).b(noise(n, rng));
        }
        let data = if rng.one_in(4) { some_data(rng) } else { tar(rng) };
        let mut o = out();
        // with its size in one segment, or with a window
        let (is_single, window) = (rng.one_in(2), if rng.one_in(10) { rng.number() & 0xff } else { 0x48 });
        o.n(0xfd2f_b528, 4).n(if is_single { 0xa0 } else { 0x80 }, 1);
        if !is_single {
            o.n(window, 1);
        }
        o.n(spoiled(data.len() as u64, 20, rng), 4);
        let most = 1 + rng.size(100_000);
        let parts: Vec<&[u8]> = if data.is_empty() { vec![&[]] } else { data.chunks(most).collect() };
        for (i, part) in parts.iter().enumerate() {
            let is_run = part.len() > 1 && part.iter().all(|b| *b == part[0]);
            let kind = if rng.one_in(60) { rng.below(4) } else { usize::from(is_run) };
            let is_last = (i + 1 == parts.len()) != rng.one_in(200);
            o.n(spoiled((part.len() << 3 | kind << 1 | usize::from(is_last)) as u64, 200, rng), 3);
            o.b(if kind == 1 { &part[..part.len().min(1)] } else { part });
        }
        all.b(with_wrong_bits(o.0, rng));
    }
    all.0
}

/// The first byte tells with its upper bits how many more there are.
fn count(v: u64, rng: &mut Rng) -> Bytes {
    let v = spoiled(v, 100, rng);
    let (mut first, mut mask, mut more) = (0, 0x80, 0);
    while more < 8 && v >= 1 << (7 * (more + 1)) {
        first |= mask;
        mask >>= 1;
        more += 1;
    }
    if more < 8 {
        first |= v >> (8 * more);
    }
    let mut all = out();
    all.n(first, 1).n(v, more);
    all.0
}
fn seven_zip(rng: &mut Rng) -> Bytes {
    let contents: Vec<Bytes> = (0..1 + rng.below(6)).map(|_| some_data(rng)).collect();
    let full = contents.iter().filter(|c| !c.is_empty()).count();
    let (mut data, mut sizes, mut sums) = (Bytes::new(), out(), out());
    let (mut names, mut attributes, mut times) = (out(), out(), out());
    names.n(0, 1);
    attributes.n(1, 2);
    times.n(1, 2);
    let (mut no_stream, mut no_folder, mut empty, mut seen) = (0u64, 0u64, 0, 0); // bits, the first one is the highest
    for (k, x) in contents.iter().enumerate() {
        data.extend(x);
        if x.is_empty() {
            no_stream |= 0x80 >> k;
            if rng.one_in(2) {
                no_folder |= 0x80 >> empty;
            }
            empty += 1;
        } else {
            seen += 1;
            if seen < full {
                sizes.b(count(x.len() as u64, rng));
            }
            sums.n(if rng.one_in(30) { rng.number() } else { crc32(0, x).into() }, 4);
        }
        some_name(rng).iter().for_each(|c| _ = names.n((*c).into(), 2));
        names.n(0, 2);
        attributes.n(if rng.one_in(3) { rng.number() } else { 0x20 }, 4);
        times.n(rng.number() >> 8, 8);
    }
    let (all, size) = (contents.len() as u64, data.len() as u64);
    let mut header = out();
    header.n(1, 1);
    if full != 0 {
        header.b(b"\x04\x06").b(count(0, rng)).b(count(1, rng)).b(b"\x09").b(count(size, rng)).b(b"\0\x07\x0b");
        header.b(count(1, rng)).n(0, 1).b(count(1, rng)).n(1, 2).b(b"\x0c").b(count(size, rng)).n(0, 1);
        header.b(b"\x08\x0d").b(count(full as u64, rng)).b(b"\x09").b(sizes.0).b(b"\x0a\x01").b(sums.0).n(0, 2);
    }
    header.b(b"\x05").b(count(all, rng));
    let property = |header: &mut Out, id: u64, b: &[u8], rng: &mut Rng| {
        header.n(id, 1).b(count(b.len() as u64, rng)).b(b);
    };
    if no_stream != 0 {
        property(&mut header, 0x0e, &[no_stream as u8], rng);
        property(&mut header, 0x0f, &[no_folder as u8], rng);
        if rng.one_in(10) {
            property(&mut header, 0x10, &[no_folder as u8], rng); // says that a file has to go
        }
    }
    property(&mut header, 0x11, &names.0, rng);
    property(&mut header, 0x14, &times.0, rng);
    property(&mut header, 0x15, &attributes.0, rng);
    let mut header = header.n(0, 2).0.clone();
    if rng.one_in(20) {
        let at = rng.below(header.len());
        header[at] ^= 1 << rng.below(8);
    }
    let mut start = out();
    start.n(spoiled(size, 100, rng), 8).n(header.len() as u64, 8).n(crc32(0, &header).into(), 4);
    let mut file = out();
    file.b(b"7z\xbc\xaf\x27\x1c\0\x04").n(crc32(0, &start.0).into(), 4).b(start.0).b(data).b(header);
    file.0
}

/// Whether something in there is packed in less than nothing: the content is stored, and the header says that this takes fewer bytes than it has. The library of the system never comes back
/// if it has to pass over a file in there, and nobody can end that. There is no such archive, unless somebody makes one up: a checksum looks after the header.
fn is_endless(file: &[u8]) -> bool {
    let number = |at: &mut usize| -> Option<u64> {
        let (first, mut value) = (*file.get(*at)?, 0);
        *at += 1;
        for k in 0..8 {
            let bit = 0x80 >> k;
            if first & bit == 0 {
                return Some(value | u64::from(first & (bit - 1)) << (8 * k));
            }
            value |= u64::from(*file.get(*at)?) << (8 * k);
            *at += 1;
        }
        Some(value)
    };
    let look = || {
        let place = u64::from_le_bytes(file.starts_with(b"7z\xbc\xaf").then_some(file.get(12..20)?)?.try_into().ok()?);
        let header = usize::try_from(place).ok()?.checked_add(32)?;
        let mut at = header + file.get(header..)?.starts_with(b"\x01\x04\x06").then_some(3)?;
        number(&mut at)?;
        number(&mut at)?;
        at += file.get(at..)?.starts_with(b"\x09").then_some(1)?;
        let packed = number(&mut at)?;
        at += file.get(at..)?.starts_with(b"\0\x07\x0b").then_some(3)?;
        number(&mut at)?;
        at += 1;
        number(&mut at)?;
        at += file.get(at..)?.starts_with(b"\x01\0\x0c").then_some(3)?;
        Some(packed < number(&mut at)?)
    };
    look() == Some(true)
}

fn has_programs(file: &Path) -> bool {
    file.extension().is_some_and(|e| e == "zpaq")
}
fn zpaq(rng: &mut Rng) -> Bytes {
    crate::zpaq::archive(rng, some_name, some_data)
}

/// The frozen drives with ext4 and NTFS. Most of them is empty.
fn frozen_drives() -> &'static [Bytes; 2] {
    static DRIVES: OnceLock<[Bytes; 2]> = OnceLock::new();
    DRIVES.get_or_init(|| {
        let frozen = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/images/drives.furl");
        let a = open_with(Path::new(frozen), "").expect("the frozen drives");
        ["ext4.img", "ntfs.img"].map(|name| {
            let i = a.entries().iter().position(|e| e.path == name).unwrap();
            a.whole(i).unwrap()
        })
    })
}
/// Something is wrong where it is not empty. Mostly at the beginning of such a place: there stands what the rest is about.
fn spoil_some(bytes: &mut Bytes, times: usize, rng: &mut Rng) {
    const STEP: usize = 512;
    let there: Vec<usize> =
        (0..bytes.len() / STEP).filter(|k| bytes[k * STEP..][..STEP].iter().any(|b| *b != 0)).collect();
    if there.is_empty() {
        return;
    }
    for _ in 0..times {
        let near = if rng.one_in(3) { STEP } else { 96 };
        let at = rng.pick(&there) * STEP + rng.below(near);
        match rng.below(4) {
            0 => bytes[at] ^= 1 << rng.below(8),
            1 => bytes[at] = rng.number() as u8,
            // a number of four bytes, whichever end comes first
            k => {
                let at = at / 4 * 4;
                let old = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
                let new = spoiled(old.into(), 1, rng) as u32;
                bytes[at..at + 4].copy_from_slice(&if k == 2 { new.to_le_bytes() } else { new.to_be_bytes() });
            }
        }
    }
}
/// As many megabytes may go to 7-Zip's library: it believes what an archive says about the size of its dictionary, and what a drive with ext4 says about the size of a folder. Both can be up to 4 GB.
const FOR_THE_LIBRARY: usize = 4200;
/// And how many megabytes it may take to read it, beside what is usual.
fn drive(rng: &mut Rng) -> (Bytes, usize) {
    let kind = rng.below(4);
    let mut drive = match kind {
        0 => frozen_drives()[0].clone(),
        1 => frozen_drives()[1].clone(),
        _ => {
            let name = |rng: &mut Rng| String::from_utf8_lossy(&some_name(rng)).replace('\0', "_");
            let files: Vec<(String, Bytes)> = (0..rng.below(6)).map(|_| (name(rng), some_data(rng))).collect();
            // what a folder holds here is little
            let fits = |x: &&(String, Bytes)| x.0.encode_utf16().count() < 200 && !x.0.split('/').any(str::is_empty);
            let files: Vec<(&str, &[u8])> =
                files.iter().filter(fits).map(|(name, data)| (&name[..], &data[..])).collect();
            disks::fat(rng.pick(&["", "FURL", "A/B"]), &files)
        }
    };
    let times = if rng.one_in(3) { 0 } else { 1 + rng.below(4) };
    spoil_some(&mut drive, times, rng);
    (drive, if kind == 0 { FOR_THE_LIBRARY } else { 0 })
}
/// Drives, tables of partitions, and the files that hold them, each of them damaged now and then. And how many megabytes it may take to read that.
fn disk(rng: &mut Rng) -> (Bytes, usize) {
    let (mut disk, mut memory) = drive(rng);
    if !rng.one_in(3) {
        let (one, (two, for_two)) = (disk, drive(rng));
        let noise = some_noise(5000, rng);
        let purposes = [disks::LINUX, disks::WINDOWS, disks::SWAP, disks::RESERVED];
        let mut parts =
            vec![disks::partition(*rng.pick(&purposes), rng.pick(&["", "a", "x/y", "Basic data partition"]), &one)];
        if rng.one_in(2) {
            parts.push(disks::partition(*rng.pick(&purposes), "two", &two));
            memory = memory.max(for_two);
        }
        if rng.one_in(2) {
            (0..1 + rng.below(3)).for_each(|_| parts.push(disks::partition(*rng.pick(&purposes), "", &noise)));
        }
        disk = match rng.below(3) {
            0 => disks::mbr(&parts),
            k => disks::gpt(&parts, if k == 1 { 512 } else { 4096 }),
        };
        if rng.one_in(3) {
            // the tables lie in front
            let mut table = disk[..34 * 512].to_vec();
            spoil_some(&mut table, 2, rng);
            disk[..34 * 512].copy_from_slice(&table);
            if rng.one_in(2) {
                disks::sum_up(&mut disk);
            }
        }
    }
    // Large files would only take time. Those that hold a disk leave out what is empty.
    if rng.one_in(8) {
        disk.resize(disk.len().next_multiple_of(512), 0);
        disk = disks::dmg(&[("disk image (Apple_HFS : 1)", &disk)]);
        if rng.one_in(2) {
            // its list stands at the end, in letters
            let from = disk.len().saturating_sub(2000);
            let mut end = disk.split_off(from);
            spoil_some(&mut end, 1 + rng.below(3), rng);
            disk.extend(end);
        }
    } else if disk.len() > 3 << 20 || rng.one_in(2) {
        disk = disks::virtual_disk(rng.pick(&disks::VIRTUAL[1..]), &disk);
        if rng.one_in(3) {
            let most = disk.len().min(3 << 16);
            let mut head = disk[..most].to_vec();
            spoil_some(&mut head, 1 + rng.below(3), rng);
            disk[..most].copy_from_slice(&head);
        }
    }
    if rng.one_in(15) {
        disk.truncate(rng.below(disk.len() + 1));
    }
    (disk, memory)
}

// ---- what the engine makes of them

/// Whether a path stays below the folder it is put into, and means nothing special to Windows.
fn is_harmless(path: &str) -> bool {
    let parts = path.split('/').all(|p| !matches!(p, "" | "." | ".."));
    parts && !path.chars().any(|c| (c as u32) < 32 || "\\:*?\"<>|".contains(c))
}
/// The content of all files, or nothing where it cannot be read.
fn contents_of(a: &dyn Archive) -> BTreeMap<String, Option<Bytes>> {
    let files = a.entries().iter().enumerate().filter(|(_, e)| !e.is_folder());
    files
        .map(|(i, e)| {
            let r = a.whole(i).ok();
            if let Some(r) = &r {
                check(r.len() as u64 == e.size, format!("{:?} has another size than it says", e.path));
            }
            (e.path.clone(), r)
        })
        .collect()
}
/// Names and sizes, and the contents. None if it cannot be opened.
type Known = Option<(Vec<(String, u64)>, BTreeMap<String, Option<Bytes>>)>;
fn list_of(a: &dyn Archive) -> Vec<(String, u64)> {
    a.entries().iter().map(|e| (e.path.clone(), e.size)).collect()
}
/// `right`: what is in there according to a disk that reads everything. `cut`: what comes out if the file ends where the disk refuses to go on, for what is packed as a whole.
fn examine(base: &Path, file: &Path, bytes: &[u8], right: &Known, cut: &Option<Files>) {
    if has_programs(file) && !crate::zpaq::ends(file) {
        return tally("a program in there never ends");
    }
    note("open");
    let a = match open_with(file, "") {
        Ok(a) => a,
        Err(e) => return note(&e),
    };
    tally("opened");
    let (mut paths, mut files, mut size) = (BTreeSet::new(), 0, 0u64);
    for e in a.entries() {
        check(is_harmless(&e.path), format!("lists {:?}", e.path));
        check(paths.insert(key_of(&e.path)), format!("lists {:?} twice", e.path));
        files += usize::from(!e.is_folder());
        size = size.saturating_add(e.size);
    }
    check(files == a.info().files as usize, "wrong number of files");
    if size > 200_000_000 {
        return; // only the time it takes would be of interest
    }
    if is_endless(bytes) {
        return tally("the system's library would never end");
    }
    note("test");
    let sound = a.check().is_ok();
    let outer = base.join("outer");
    let to = outer.join("in").join("to");
    fs::create_dir_all(&to).unwrap();
    note("extract");
    let r = a.extract_all(&to);
    let opened = Opened::whole(&outer);
    let there = files_below(&outer);
    check(there == files_below(&to), "something was written outside of the folder");
    let told = r.as_ref().is_ok_and(|r| there + r.skipped.len() >= files);
    check(told || r.is_err(), "files are missing, and nobody says so");
    check(!sound || r.is_ok(), "test() finds nothing, but extract() fails");
    if let Some(cut) = cut {
        // it comes to an end there: what is in front of the place is right, and nobody can say anything about the rest
        let there = files_in(&to);
        for (name, data) in &there {
            check(cut.get(name) == Some(data), format!("{name:?} is not what comes out of a file that ends there"));
        }
        check(there.len() == cut.len(), format!("{} files instead of {}", there.len(), cut.len()));
        tally("compared with one that is cut off");
    }
    drop(opened);
    clear(&outer);
    _ = fs::remove_dir(&outer);

    note("read");
    let before = contents_of(&*a);
    if let Some((list, right)) = right
        && list_of(&*a) == *list
    {
        for (name, data) in before.iter().filter_map(|(name, data)| Some((name, data.as_ref()?))) {
            let is_right = right.get(name).is_none_or(|x| x.as_ref().is_none_or(|x| x == data));
            check(is_right, format!("{name:?} is wrong, because the disk has not read all of it, and nobody says so"));
        }
        tally("compared with a good disk");
    }
    let can_change = a.info().can_change;
    drop(a);
    if !can_change {
        return;
    }
    note("update");
    let u = UpdateRequest { add: vec![input(base.join("more.txt"), "zz more.txt")], ..Default::default() };
    let done = change(file, &u, &CreateOptions::default());
    // a new file lies somewhere else on the disk
    repair(file);
    if done.is_err() {
        check(fs::read(file).unwrap() == bytes, "was changed although the update failed");
        return;
    }
    tally("updated");
    note("open after update");
    let b = open_with(file, "");
    if !check(b.is_ok(), "cannot be opened after an update") {
        return;
    }
    let b = b.unwrap();
    if !cfg!(windows) && b.info().damaged {
        // libarchive 3.7 cannot read what 3.8 can, such as something that is said to have holes behind a folder
        return tally("this system's library stumbles over it after an update");
    }
    let after = contents_of(&*b);
    check(after.contains_key("zz more.txt"), "what was added is missing");
    if sound {
        check(after.len() == before.len() + 1, "files came or went with an update");
        let new: Vec<_> = after.keys().filter(|name| !before.contains_key(*name)).collect();
        for (name, data) in &before {
            check(after.get(name) == Some(data), format!("an update has changed {name:?}, new names: {new:?}"));
        }
    }
}

pub fn run(seconds: f64) {
    // and how many megabytes it may take to read it, beside what is usual
    type Make = fn(&mut Rng) -> (Bytes, usize);
    const ZPAQ: Make = |rng| {
        let bytes = zpaq(rng);
        let memory = crate::zpaq::memory(&bytes);
        (bytes, memory)
    };
    const KINDS: [(&str, Make); 12] = [
        ("a.zip", |rng| (zip(rng), 0)),
        ("a.tar", |rng| (tar(rng), 0)),
        ("a.tar.gz", |rng| (gzip(rng), 0)),
        ("a.tar.lz4", |rng| (lz4(rng), 0)),
        // the library believes what these say about their dictionaries as well
        ("a.tar.bz2", |rng| (squeezed(Method::Bzip2, rng), 0)),
        ("a.tar.xz", |rng| (squeezed(Method::Xz, rng), FOR_THE_LIBRARY)),
        ("a.tar.zst", |rng| (zstandard(rng), FOR_THE_LIBRARY)),
        ("a.7z", |rng| (seven_zip(rng), FOR_THE_LIBRARY)),
        ("a.zpaq", ZPAQ),
        ("a.zpaq", ZPAQ),
        ("a.img", disk),
        ("a.vhd", disk),
    ];
    let base = literal(&options().folder).join("formats");
    fs::create_dir_all(&base).unwrap();
    save_file(&base.join("more.txt"), b"xxxxx");
    run_cases("formats", seconds, |rng| {
        let (name, make) = *rng.pick(&KINDS);
        let (bytes, memory) = make(rng);
        note(name);
        tally(name);
        allow_more_memory(memory);
        let file = base.join(name);
        save_file(&file, &bytes);
        if options().keep {
            save_file(&base.join("as it was"), &bytes);
        }
        let by_disk = rng.one_in(3) && !bytes.is_empty();
        let (mut right, mut cut) = (None, None);
        if by_disk {
            tally("on a bad disk");
            let size = |a: &dyn Archive| a.entries().iter().fold(0u64, |n, e| n.saturating_add(e.size));
            let known = |bytes: &[u8]| {
                save_file(&file, bytes);
                if has_programs(&file) && !crate::zpaq::ends(&file) {
                    return None;
                }
                let a = open_with(&file, "").ok().filter(|a| size(&**a) < 50_000_000 && !is_endless(bytes));
                a.map(|a| (list_of(&*a), contents_of(&*a)))
            };
            let places = refused(bytes.len(), 512, rng);
            right = known(&bytes);
            // what is packed as a whole comes to an end there; the engine asks for 4 KB at a time
            if name.starts_with("a.tar.") && right.is_some() {
                let end = places.iter().map(|x| x.start as usize / 4096 * 4096).min().unwrap();
                save_file(&file, &bytes[..end]);
                let to = base.join("cut");
                cut = open_with(&file, "").ok().map(|a| {
                    _ = a.extract_all(&to);
                    files_in(&to)
                });
                clear(&to);
                _ = fs::remove_dir(&to);
                save_file(&file, &bytes);
            }
            pretend_bad(BadDisk { file: file.clone(), places, code: BAD_SECTOR, ..Default::default() });
        }
        // the same where nobody has extracted it, in an archive
        let around = base.join("around.furl");
        let is_inside = !by_disk && rng.one_in(5);
        if is_inside {
            tally("in an archive");
            let options = CreateOptions { level: Level::Fast, ..Default::default() };
            check(furl_tests::make(&around, &[input(file.clone(), name)], &options).is_ok(), "cannot be packed");
        }
        begin_case();
        examine(&base, &if is_inside { around.join(name) } else { file.clone() }, &bytes, &right, &cut);
        end_case();
        repair(&file);
        if is_inside {
            fs::remove_file(&around).unwrap(); // or somebody still has it open
        }
    });
    allow_more_memory(0);
    print_tally();
}
