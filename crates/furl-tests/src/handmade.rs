//! Archives put together by hand, with everything that can be unusual, old or broken about them.
use furl_engine::archive::other::crc32;
use furl_engine::base::system::{decoded, old_code_pages};

/// The lowest `bytes` of a number, little-endian.
pub fn number(v: u64, bytes: usize) -> Vec<u8> {
    v.to_le_bytes()[..bytes].to_vec()
}
fn crc(data: &[u8]) -> Vec<u8> {
    crc32(0, data).to_le_bytes().to_vec()
}
/// What old programs meant with these bytes, as far as this PC is concerned.
pub fn in_old_letters(s: &[u8]) -> String {
    decoded(s, old_code_pages()[1]).unwrap()
}
/// Everything one behind the other.
pub fn join(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}
const WHEN: u32 = 1_735_732_800; // 2025-01-01 12:00

/// Of a ZIP file.
#[derive(Clone, Default)]
pub struct Member {
    pub name: Vec<u8>,
    pub data: Vec<u8>,
    pub flags: u16,
    pub method: u16,
    /// Attributes.
    pub outside: u32,
    pub made_by: u8,
    /// In the directory.
    pub extra: Vec<u8>,
    /// Of the data, if it is another one.
    pub name_in_front: Option<Vec<u8>>,
    /// Where the directory says that it lies.
    pub at: Option<u64>,
}
/// Its name is in UTF-8, and says so.
pub fn member(name: impl AsRef<[u8]>, data: impl AsRef<[u8]>) -> Member {
    Member { name: name.as_ref().to_vec(), data: data.as_ref().to_vec(), flags: 0x800, ..Default::default() }
}
#[derive(Clone, Default)]
pub struct Zip {
    pub front: Vec<u8>,
    pub behind: Vec<u8>,
    pub comment: Vec<u8>,
    /// The numbers in the archive do not know what is in front of it.
    pub front_unknown: bool,
    pub sizes_behind: bool,
    pub large: bool,
    pub count: Option<u16>,
}
impl Zip {
    pub fn make(&self, members: &[Member]) -> Vec<u8> {
        let (mut out, mut directory) = (Vec::new(), Vec::new());
        let shift = if self.front_unknown { 0 } else { self.front.len() as u64 };
        let small = |v: u64| number(if self.large { u64::MAX } else { v }, 4);
        for m in members {
            let flags = number(u64::from(m.flags | if self.sizes_behind { 8 } else { 0 }), 2);
            let (at, size) = (m.at.unwrap_or(shift + out.len() as u64), m.data.len() as u64);
            let front_name = m.name_in_front.as_ref().unwrap_or(&m.name);
            let when = [number(0x6000, 2), number(0x5a21, 2)].concat();
            let method = number(m.method.into(), 2);
            let facts = [crc(&m.data), number(size, 4), number(size, 4)].concat();
            let nothing = vec![0; 12];
            let in_front = if self.sizes_behind { &nothing } else { &facts };
            out.extend(join(&[b"PK\x03\x04", &number(20, 2), &flags, &method, &when, in_front]));
            out.extend(join(&[&number(front_name.len() as u64, 2), &number(0, 2), front_name, &m.data]));
            if self.sizes_behind {
                out.extend(join(&[b"PK\x07\x08", &facts]));
            }
            let mut extra = m.extra.clone();
            if self.large {
                extra.extend([number(1, 2), number(24, 2), number(size, 8), number(size, 8), number(at, 8)].concat());
            }
            directory.extend(join(&[b"PK\x01\x02", &[20, m.made_by], &number(20, 2), &flags, &method, &when]));
            directory.extend([crc(&m.data), small(size), small(size), number(m.name.len() as u64, 2)].concat());
            directory.extend([number(extra.len() as u64, 2), vec![0; 6], number(m.outside.into(), 4)].concat());
            directory.extend([&small(at)[..], &m.name, &extra].concat());
        }
        let (at, all) = (shift + out.len() as u64, members.len() as u64);
        out.extend(&directory);
        let size = directory.len() as u64;
        if self.large {
            let end = shift + out.len() as u64;
            out.extend(join(&[b"PK\x06\x06", &number(44, 8), &number(45, 2), &number(45, 2), &[0; 8]]));
            out.extend([number(all, 8), number(all, 8), number(size, 8), number(at, 8)].concat());
            out.extend(join(&[b"PK\x06\x07", &[0; 4], &number(end, 8), &number(1, 4)]));
        }
        let said = number(if self.large { 0xffff } else { self.count.map_or(all, u64::from) }, 2);
        out.extend(join(&[b"PK\x05\x06", &[0; 4], &said, &said, &small(size), &small(at)]));
        out.extend(join(&[&number(self.comment.len() as u64, 2), &self.comment]));
        join(&[&self.front, &out, &self.behind])
    }
}
/// The files of a ZIP archive without its directory, each as some programs write it: how large it is stands in front of it, and not behind.
pub fn with_sizes_in_front(zip: &[u8]) -> Vec<Vec<u8>> {
    let read = |at: usize, bytes: usize| (0..bytes).fold(0, |n, i| n | usize::from(zip[at + i]) << (8 * i));
    let end = zip.len() - 22;
    let mut record = read(end + 16, 4);
    let one = |_| {
        let (sizes, packed, at) = (&zip[record + 16..record + 28], read(record + 20, 4), read(record + 42, 4));
        record += 46 + read(record + 28, 2) + read(record + 30, 2) + read(record + 32, 2);
        let data = at + 30 + read(at + 26, 2) + read(at + 28, 2);
        let flags = number(read(at + 6, 2) as u64 & !8, 2);
        [&zip[at..at + 6], &flags, &zip[at + 8..at + 14], sizes, &zip[at + 26..data], &zip[data..data + packed]]
            .concat()
    };
    (0..read(end + 10, 2)).map(one).collect()
}
pub fn zip(members: &[Member]) -> Vec<u8> {
    Zip::default().make(members)
}

#[derive(Clone, Default)]
pub struct TarMember {
    pub name: Vec<u8>,
    pub data: Vec<u8>,
    pub kind: u8,
    /// Rights, 0o644 if there are none.
    pub mode: u32,
    pub link: Vec<u8>,
    /// That it claims to have.
    pub size: Option<u64>,
    /// Of kind 'S': where its parts belong, as the header has it.
    pub map: Vec<u8>,
}
pub fn entry(name: impl AsRef<[u8]>, data: impl AsRef<[u8]>) -> TarMember {
    special(b'0', name, data)
}
pub fn special(kind: u8, name: impl AsRef<[u8]>, data: impl AsRef<[u8]>) -> TarMember {
    TarMember { name: name.as_ref().to_vec(), data: data.as_ref().to_vec(), kind, ..Default::default() }
}
/// '1' is another name of a file, '2' a link.
pub fn link(kind: u8, name: &str, to: &str) -> TarMember {
    TarMember { link: to.into(), ..special(kind, name, "") }
}
/// Without its end, so that something can follow.
pub fn tar_part(members: &[TarMember]) -> Vec<u8> {
    let mut out = Vec::new();
    for m in members {
        let mut h = [0u8; 512];
        let mut put = |at: usize, s: &[u8]| h[at..at + s.len()].copy_from_slice(s);
        put(0, &m.name[..m.name.len().min(100)]);
        put(100, format!("{:07o}", if m.mode == 0 { 0o644 } else { m.mode }).as_bytes());
        put(108, b"0000000");
        put(116, b"0000000");
        put(124, format!("{:011o}", m.size.unwrap_or(m.data.len() as u64)).as_bytes());
        put(136, format!("{WHEN:011o}").as_bytes());
        put(148, b"        ");
        put(156, &[m.kind]);
        put(157, &m.link[..m.link.len().min(100)]);
        // the first of these is GNU's
        put(257, if m.kind == b'S' { b"ustar  \0" } else { b"ustar\x0000" });
        put(386, &m.map);
        let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
        h[148..154].copy_from_slice(format!("{sum:06o}").as_bytes());
        h[154] = 0;
        out.extend(h);
        out.extend(&m.data);
        out.resize(out.len().next_multiple_of(512), 0);
    }
    out
}
pub fn tar(members: &[TarMember]) -> Vec<u8> {
    [tar_part(members), vec![0; 1024]].concat()
}
/// The contents of an entry that says more about the next one.
pub fn pax(facts: &[(&str, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (key, value) in facts {
        let rest = key.len() + value.len() + 3;
        let mut n = rest + 1;
        while n.to_string().len() + rest != n {
            n = n.to_string().len() + rest;
        }
        out.extend(format!("{n} {key}={value}\n").bytes());
    }
    out
}

/// A 7z archive in which nothing is packed. The last member may not be empty.
pub fn seven_zip(members: &[Member]) -> Vec<u8> {
    let count = |v: usize| [vec![0xff], number(v as u64, 8)].concat();
    let (mut data, mut sizes, mut sums) = (Vec::new(), Vec::new(), Vec::new());
    let (mut names, mut attributes) = (vec![0u8], vec![1u8, 0]);
    for (i, m) in members.iter().enumerate() {
        if !m.data.is_empty() {
            data.extend(&m.data);
            if i + 1 < members.len() {
                sizes.extend(count(m.data.len()));
            }
            sums.extend(crc(&m.data));
        }
        for c in String::from_utf8_lossy(&m.name).encode_utf16().chain([0]) {
            names.extend(c.to_le_bytes());
        }
        attributes.extend(m.outside.to_le_bytes());
    }
    // which have no content, and that they are files all the same
    let byte = |x: &[bool]| (0..).zip(x).fold(0, |b, (i, &on)| b | u8::from(on) << (7 - i));
    let empty: Vec<bool> = members.iter().map(|m| m.data.is_empty()).collect();
    let with_bits =
        |id: u8, all: &[bool]| [vec![id], count(all.len().div_ceil(8)), all.chunks(8).map(byte).collect()].concat();
    let gone = empty.iter().filter(|e| **e).count();
    let empties =
        if gone == 0 { Vec::new() } else { [with_bits(14, &empty), with_bits(15, &vec![true; gone])].concat() };
    let (n, filled, all) = (count(members.len()), count(members.len() - gone), count(data.len()));
    let header = [
        &b"\x01\x04\x06"[..],
        &count(0),
        &count(1),
        b"\x09",
        &all,
        b"\0\x07\x0b",
        &count(1),
        b"\0",
        &count(1),
        b"\x01\0\x0c",
        &all,
        b"\0\x08\x0d",
        &filled,
        b"\x09",
        &sizes,
        b"\x0a\x01",
        &sums,
        b"\0\0\x05",
        &n,
        &empties,
        b"\x11",
        &count(names.len()),
        &names,
        b"\x15",
        &count(attributes.len()),
        &attributes,
        b"\0\0",
    ]
    .concat();
    let start = [number(data.len() as u64, 8), number(header.len() as u64, 8), crc(&header)].concat();
    join(&[b"7z\xbc\xaf\x27\x1c\0\x04", &crc(&start), &start, &data, &header])
}

/// The checksum behind the streams of zlib.
pub fn adler32(data: &[u8]) -> u32 {
    let (a, b) = data.iter().fold((1, 0), |(a, b), x| ((a + u32::from(*x)) % 65521, (b + a + u32::from(*x)) % 65521));
    b << 16 | a
}
/// One member of a GZIP file; the data is not packed.
pub fn gzip_with(data: &[u8], flags: u8) -> Vec<u8> {
    let mut out = join(&[b"\x1f\x8b\x08", &[flags], b"\0\0\0\0\0\x0b"]);
    for (flag, field) in [(4, &b"\x05\0extra"[..]), (8, b"name\0"), (16, b"comment\0")] {
        if flags & flag != 0 {
            out.extend(field);
        }
    }
    if flags & 2 != 0 {
        out.extend(&crc(&out)[..2]);
    }
    let mut rest = data;
    loop {
        let part = rest.split_off(..rest.len().min(65535)).unwrap();
        let size = part.len() as u16;
        out.push(rest.is_empty().into());
        out.extend(size.to_le_bytes());
        out.extend((!size).to_le_bytes());
        out.extend(part);
        if rest.is_empty() {
            break;
        }
    }
    join(&[&out, &crc(data), &number(data.len() as u64, 4)])
}
pub fn gzip(data: impl AsRef<[u8]>) -> Vec<u8> {
    gzip_with(data.as_ref(), 0)
}

/// How a file for LZ4 is made: the bits of its header that say which checksums and sizes there are, and how large its blocks are (4 to 7).
#[derive(Clone, Copy)]
pub struct Lz4 {
    pub flags: u8,
    pub blocks: u8,
}
/// One block. `from`: where it begins in the data. `back`: how much of what is in front of it may be copied.
fn lz4_block(data: &[u8], from: usize, end: usize, back: usize) -> Vec<u8> {
    let (mut out, mut known) = (Vec::new(), std::collections::HashMap::new());
    let begin = from.saturating_sub(back);
    let long = |out: &mut Vec<u8>, n: usize| {
        if n >= 15 {
            out.resize(out.len() + (n - 15) / 255, 255);
            out.push(((n - 15) % 255) as u8);
        }
    };
    let (mut at, mut last) = (begin, from);
    // the last five are never copied, and no copy begins in the last twelve
    while at + 12 < end {
        let before = known.insert(&data[at..at + 4], at);
        let same = before.filter(|&b| at >= from && at - b < 65_536);
        let Some(there) = same else {
            at += 1;
            continue;
        };
        let n = (4..end - 5 - at).find(|&n| data[there + n] != data[at + n]).unwrap_or(end - 5 - at);
        out.push(((at - last).min(15) << 4 | (n - 4).min(15)) as u8);
        long(&mut out, at - last);
        out.extend(&data[last..at]);
        out.extend(((at - there) as u16).to_le_bytes());
        long(&mut out, n - 4);
        at += n;
        last = at;
    }
    out.push(((end - last).min(15) << 4) as u8);
    long(&mut out, end - last);
    out.extend(&data[last..end]);
    out
}
/// A frame of a file for LZ4, with everything that the header says.
pub fn lz4(data: &[u8], how: Lz4) -> Vec<u8> {
    let has = |bit: u8| how.flags & bit != 0;
    let mut head = vec![0x40 | how.flags, how.blocks << 4];
    if has(8) {
        head.extend((data.len() as u64).to_le_bytes());
    }
    let check = (xxh32(&head) >> 8) as u8;
    let mut out = join(&[&LZ4.to_le_bytes(), &head, &[check]]);
    let size = 1 << (2 * how.blocks + 8);
    for from in (0..data.len()).step_by(size) {
        let end = data.len().min(from + size);
        let packed = lz4_block(data, from, end, if has(0x20) { 0 } else { 65_536 });
        let (stored, mark) = if packed.len() < end - from { (&packed[..], 0) } else { (&data[from..end], 1 << 31) };
        out.extend((stored.len() as u32 | mark).to_le_bytes());
        out.extend(stored);
        if has(0x10) {
            out.extend(xxh32(stored).to_le_bytes());
        }
    }
    out.extend([0; 4]);
    if has(4) {
        out.extend(xxh32(data).to_le_bytes());
    }
    out
}
pub const LZ4: u32 = 0x184d_2204;
/// The kind from before there were frames.
pub fn old_lz4(data: &[u8]) -> Vec<u8> {
    let mut out = 0x184c_2102u32.to_le_bytes().to_vec();
    for from in (0..data.len()).step_by(8 << 20) {
        let packed = lz4_block(data, from, data.len().min(from + (8 << 20)), 0);
        out.extend((packed.len() as u32).to_le_bytes());
        out.extend(packed);
    }
    out
}
/// The checksum of LZ4, as its description has it.
pub fn xxh32(data: &[u8]) -> u32 {
    const P: [u32; 5] = [0x9e37_79b1, 0x85eb_ca77, 0xc2b2_ae3d, 0x27d4_eb2f, 0x1656_67b1];
    let word = |x: &[u8]| u32::from_le_bytes(x[..4].try_into().unwrap());
    let (stripes, mut rest) = data.split_at(data.len() / 16 * 16);
    let mut h = P[4];
    if !stripes.is_empty() {
        let mut lanes = [P[0].wrapping_add(P[1]), P[1], 0, 0u32.wrapping_sub(P[0])];
        for (i, x) in stripes.chunks(4).enumerate() {
            let sum = lanes[i % 4].wrapping_add(word(x).wrapping_mul(P[1]));
            lanes[i % 4] = sum.rotate_left(13).wrapping_mul(P[0]);
        }
        h = (0..4).fold(0, |h: u32, i| h.wrapping_add(lanes[i].rotate_left([1, 7, 12, 18][i])));
    }
    h = h.wrapping_add(data.len() as u32);
    while rest.len() >= 4 {
        h = h.wrapping_add(word(rest).wrapping_mul(P[2])).rotate_left(17).wrapping_mul(P[3]);
        rest = &rest[4..];
    }
    for &b in rest {
        h = h.wrapping_add(u32::from(b).wrapping_mul(P[4])).rotate_left(11).wrapping_mul(P[0]);
    }
    h = (h ^ h >> 15).wrapping_mul(P[1]);
    h = (h ^ h >> 13).wrapping_mul(P[2]);
    h ^ h >> 16
}

/// RAR 5 with files that are just stored. More than that only WinRAR may make.
pub fn rar(files: &[(&str, &[u8])]) -> Vec<u8> {
    let put = |mut v: usize| {
        let mut s = Vec::new();
        while v >= 0x80 {
            s.push(v as u8 | 0x80);
            v >>= 7;
        }
        s.push(v as u8);
        s
    };
    let header = |body: Vec<u8>| {
        let all = [put(body.len()), body].concat();
        [crc(&all), all].concat()
    };
    let mut out = [b"Rar!\x1a\x07\x01\0".to_vec(), header(vec![1, 0, 0])].concat();
    for (name, data) in files {
        // a file with data behind it, with time and checksum, from Windows
        let mut body = [vec![2, 2], put(data.len()), vec![2 | 4], put(data.len()), vec![0x20]].concat();
        body.extend([WHEN.to_le_bytes().to_vec(), crc(data), vec![0, 0], put(name.len())].concat());
        body.extend(name.bytes());
        out.extend(header(body));
        out.extend(*data);
    }
    out.extend(header(vec![5, 0, 0]));
    out
}

/// An image of a CD with some files and no folders, in the oldest manner.
pub fn iso(files: &[(&str, &[u8])]) -> Vec<u8> {
    const SECTOR: usize = 2048;
    let both = |v: usize| [(v as u32).to_le_bytes(), (v as u32).to_be_bytes()].concat();
    let both_short = |v: u16| [v.to_le_bytes(), v.to_be_bytes()].concat();
    let full = |mut x: Vec<u8>| {
        x.resize(x.len().next_multiple_of(SECTOR), 0);
        x
    };
    let record = |name: &[u8], at: usize, size: usize, kind: u8| {
        let mut r = [&[0, 0][..], &both(at), &both(size), &[126, 1, 1, 0, 0, 0, 0, kind, 0, 0]].concat();
        r.extend([&both_short(1)[..], &[name.len() as u8], name].concat());
        r.resize(r.len().next_multiple_of(2), 0);
        r[0] = r.len() as u8;
        r
    };
    const ROOT: usize = 20;
    let (mut root, mut contents) =
        ([record(&[0], ROOT, SECTOR, 2), record(&[1], ROOT, SECTOR, 2)].concat(), Vec::new());
    for (name, data) in files {
        let at = ROOT + 1 + contents.len() / SECTOR;
        root.extend(record(format!("{name};1").as_bytes(), at, data.len(), 0));
        contents.extend(full(data.to_vec()));
    }
    assert!(root.len() <= SECTOR);
    let paths = |at: [u8; 4], above: [u8; 2]| full([&[1, 0][..], &at, &above, &[0, 0]].concat());
    let all = ROOT + 1 + contents.len() / SECTOR;
    let mut head = [&b"\x01CD001\x01\0"[..], &[b' '; 64], &[0; 8], &both(all), &[0; 32]].concat();
    head.extend([both_short(1), both_short(1), both_short(SECTOR as u16), both(10)].concat());
    head.extend([18u32.to_le_bytes(), [0; 4], 19u32.to_be_bytes(), [0; 4]].concat());
    head.extend(record(&[0], ROOT, SECTOR, 2));
    head.extend([b' '; 128 * 4 + 37 * 3]);
    head.extend([&[b'0'; 16][..], &[0]].concat().repeat(4));
    head.push(1);
    let end = full(b"\xffCD001\x01".to_vec());
    let lists = [paths(20u32.to_le_bytes(), 1u16.to_le_bytes()), paths(20u32.to_be_bytes(), 1u16.to_be_bytes())];
    [vec![0; 16 * SECTOR], full(head), end, lists.concat(), full(root), contents].concat()
}
/// CAB, as Windows itself makes them, but stored: what is in one folder is cut into blocks, each with a checksum.
pub fn cab(folders: &[&[(&str, &[u8])]]) -> Vec<u8> {
    const MOST: usize = 0x8000; // of a block
    // of whole numbers of four bytes, and what is left over the other way round
    let sum = |data: &[u8]| {
        let (whole, rest) = data.as_chunks::<4>();
        let last = rest.iter().fold(0u32, |n, b| n << 8 | u32::from(*b));
        whole.iter().fold(last, |n, x| n ^ u32::from_le_bytes(*x))
    };
    let (mut list, mut all) = (Vec::new(), Vec::new());
    let mut places = Vec::new();
    for (n, folder) in folders.iter().enumerate() {
        let content = folder.iter().map(|x| x.1).collect::<Vec<_>>().concat();
        let mut at = 0u32;
        for (name, data) in *folder {
            list.extend([data.len() as u32, at].map(u32::to_le_bytes).as_flattened());
            list.extend([n as u16, 0x5a21, 0x5a21, 0x20].map(u16::to_le_bytes).as_flattened());
            list.extend([name.as_bytes(), b"\0"].concat());
            at += data.len() as u32;
        }
        places.push((all.len(), content.len().div_ceil(MOST)));
        for block in content.chunks(MOST) {
            let sizes = [block.len() as u16; 2].map(u16::to_le_bytes);
            all.extend((sum(block) ^ sum(sizes.as_flattened())).to_le_bytes());
            all.extend(sizes.as_flattened());
            all.extend(block);
        }
    }
    let begin = 36 + 8 * folders.len();
    let mut b = b"MSCF\0\0\0\0".to_vec();
    b.extend([(begin + list.len() + all.len()) as u32, 0, begin as u32, 0].map(u32::to_le_bytes).as_flattened());
    let files = folders.iter().map(|x| x.len()).sum::<usize>();
    b.extend([0x0103, folders.len() as u16, files as u16, 0, 7, 0].map(u16::to_le_bytes).as_flattened());
    for (at, blocks) in places {
        b.extend(((begin + list.len() + at) as u32).to_le_bytes());
        b.extend([blocks as u16, 0].map(u16::to_le_bytes).as_flattened());
    }
    [b, list, all].concat()
}
/// CPIO, as Linux begins with.
pub fn cpio(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    for (i, (name, data)) in files.iter().chain([&("TRAILER!!!", &b""[..])]).enumerate() {
        let mode = if data.is_empty() { 0 } else { 0o100644 };
        let numbers = [i + 1, mode, 0, 0, 1, 1_700_000_000, data.len(), 0, 0, 0, 0, name.len() + 1, 0];
        out.extend(b"070701");
        numbers.iter().for_each(|n| out.extend(format!("{n:08x}").bytes()));
        out.extend(name.bytes());
        out.push(0);
        out.resize(out.len().next_multiple_of(4), 0);
        out.extend(*data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}
/// The image of a disk for virtual PCs that has its whole size.
pub fn vhd(data: &[u8]) -> Vec<u8> {
    assert!(data.len().is_multiple_of(512));
    let size = (data.len() as u64).to_be_bytes();
    let mut end =
        [&b"conectix\0\0\0\x02\0\x01\0\0"[..], &[0xff; 8], &[0; 4], b"win \0\x06\0\x01Wi2k", &size, &size].concat();
    end.extend([0, 1, 4, 17, 0, 0, 0, 2]);
    let sum = !end.iter().map(|&b| u32::from(b)).sum::<u32>();
    end.extend(sum.to_be_bytes());
    end.resize(512, 0);
    [data, &end].concat()
}

/// Something that looks like a program for Windows of this size, with some text in it. Nobody could start it.
pub fn program(size: usize, text: &str) -> Vec<u8> {
    let mut p = vec![0x90u8; size];
    p[..0x200].fill(0);
    p[..2].copy_from_slice(b"MZ");
    p[60] = 128;
    p[128..132].copy_from_slice(b"PE\0\0");
    p[132..134].copy_from_slice(&number(0x8664, 2));
    p[134..136].copy_from_slice(&number(1, 2));
    p[148..150].copy_from_slice(&number(240, 2));
    p[152..154].copy_from_slice(&number(0x20b, 2));
    let section = 152 + 240;
    p[section..section + 5].copy_from_slice(b".text");
    p[section + 16..section + 20].copy_from_slice(&number(size as u64 - 0x200, 4));
    p[section + 20..section + 24].copy_from_slice(&number(0x200, 4));
    p[0x300..0x300 + text.len()].copy_from_slice(text.as_bytes());
    p
}
