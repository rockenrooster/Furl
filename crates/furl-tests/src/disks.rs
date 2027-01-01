//! Disks by hand, as the documents describe them: tables of partitions, drives with FAT, and the files in which virtual PCs keep a disk.
use std::path::Path;

use furl_engine::archive::other::crc32;
use furl_engine::archive::other::pack::{Method, pack_part};
use furl_engine::{Level, StopToken};

use crate::Typist;
use crate::handmade::adler32;

type Bytes = Vec<u8>;
const SECTOR: usize = 512;

/// What a partition is for, by its number in a GPT, as it stands there, and in an MBR.
#[derive(Clone, Copy)]
pub struct Purpose([u8; 16], u8);
pub const WINDOWS: Purpose = Purpose(*b"\xa2\xa0\xd0\xeb\xe5\xb9\x33\x44\x87\xc0\x68\xb6\xb7\x26\x99\xc7", 7);
pub const RESERVED: Purpose = Purpose(*b"\x16\xe3\xc9\xe3\x5c\x0b\xb8\x4d\x81\x7d\xf9\x2d\xf0\x02\x15\xae", 0x27);
pub const LINUX: Purpose = Purpose(*b"\xaf\x3d\xc6\x0f\x83\x84\x72\x47\x8e\x79\x3d\x69\xd8\x47\x7d\xe4", 0x83);
pub const SWAP: Purpose = Purpose(*b"\x6d\xfd\x57\x06\xab\xa4\xc4\x43\x84\xe5\x09\x33\xc8\x4b\x4f\x4f", 0x82);

pub struct Partition<'a> {
    pub purpose: Purpose,
    /// What the table calls it. An MBR has no names.
    pub name: &'a str,
    pub data: &'a [u8],
}
pub const fn partition<'a>(purpose: Purpose, name: &'a str, data: &'a [u8]) -> Partition<'a> {
    Partition { purpose, name, data }
}

/// Writes at some place of what there is.
fn put(to: &mut [u8], at: usize, what: impl AsRef<[u8]>) {
    let what = what.as_ref();
    to[at..at + what.len()].copy_from_slice(what);
}
/// Where each of them begins, with a gap in front of it, and where the last one ends.
fn places(parts: &[Partition], first: usize) -> (Vec<usize>, usize) {
    let mut at = first;
    let begins = parts
        .iter()
        .map(|p| {
            let begin = at.next_multiple_of(64) + 64;
            at = begin + p.data.len().div_ceil(SECTOR);
            begin
        })
        .collect();
    (begins, at)
}
/// A disk with a GPT. `sector`: 512, or 4096 as large disks have it.
pub fn gpt(parts: &[Partition], sector: usize) -> Bytes {
    let units = sector / SECTOR; // sectors of 512 bytes in one
    let (begins, end) = places(parts, 34 * units);
    let of_table = (128 * 128) / sector;
    let last = (end + 64).div_ceil(units) + of_table;
    let mut disk = vec![0; (last + 1) * sector];
    let mut places = Vec::new();
    for (p, begin) in parts.iter().zip(begins) {
        let at = begin.div_ceil(units) * sector;
        put(&mut disk, at, p.data);
        places.push((p.purpose, p.name, at, p.data.len()));
    }
    gpt_around(&mut disk, &places, sector);
    disk
}
/// Writes a GPT onto a disk for partitions that are there already: what each is for, its name, where it begins and how large it is, in bytes.
pub fn gpt_around(disk: &mut [u8], parts: &[(Purpose, &str, usize, usize)], sector: usize) {
    // there is room for 128 as a rule
    let most = parts.len().max(128).next_multiple_of(sector / 128);
    let (of_table, last) = ((most * 128) / sector, disk.len() / sector - 1);
    put(disk, 446, [0, 0, 2, 0, 0xee, 0xff, 0xff, 0xff, 1, 0, 0, 0]);
    put(disk, 458, (last as u32).to_le_bytes());
    put(disk, 510, [0x55, 0xaa]);
    let mut table = vec![0; most * 128];
    for (i, (purpose, name, begin, size)) in parts.iter().enumerate() {
        let (first, count) = (begin / sector, size.div_ceil(sector));
        let at = i * 128;
        put(&mut table, at, purpose.0);
        put(&mut table, at + 16, [(i as u8).wrapping_add(1); 16]);
        put(&mut table, at + 32, (first as u64).to_le_bytes());
        put(&mut table, at + 40, ((first + count - 1) as u64).to_le_bytes());
        name.encode_utf16().enumerate().for_each(|(k, c)| put(&mut table, at + 56 + 2 * k, c.to_le_bytes()));
    }
    for (itself, other, its_table) in [(1, last, 2), (last, 1, last - of_table)] {
        let mut head = [0; 92];
        put(&mut head, 0, b"EFI PART\0\0\x01\0\x5c\0\0\0");
        let first = 2 + of_table;
        for (at, n) in [(24, itself), (32, other), (40, first), (48, last - of_table - 1), (72, its_table)] {
            put(&mut head, at, (n as u64).to_le_bytes());
        }
        put(&mut head, 56, [0x77; 16]);
        put(&mut head, 80, (most as u32).to_le_bytes());
        put(&mut head, 84, 128u32.to_le_bytes());
        put(&mut head, 88, crc32(0, &table).to_le_bytes());
        let crc = crc32(0, &head);
        put(&mut head, 16, crc.to_le_bytes());
        put(disk, itself * sector, head);
        put(disk, its_table * sector, &table);
    }
}
/// Makes the checksums of a GPT right again after a change. Sectors of 512 bytes, and only the table in front.
pub fn sum_up(disk: &mut [u8]) {
    let table = crc32(0, &disk[1024..1024 + 128 * 128]);
    put(disk, 512 + 88, table.to_le_bytes());
    put(disk, 512 + 16, [0; 4]);
    let head = crc32(0, &disk[512..512 + 92]);
    put(disk, 512 + 16, head.to_le_bytes());
}
/// A disk as older PCs have it. From the fourth partition on they lie within another one.
pub fn mbr(parts: &[Partition]) -> Bytes {
    let (begins, end) = places(parts, 64);
    let mut disk = vec![0; (end + 64) * SECTOR];
    let entry = |kind: u8, from: usize, count: usize| {
        // the older way to say where it lies, with what everybody writes if the disk is too large for that
        let mut x = *b"\0\xfe\xff\xff\0\xfe\xff\xff\0\0\0\0\0\0\0\0";
        x[4] = kind;
        put(&mut x, 8, (from as u32).to_le_bytes());
        put(&mut x, 12, (count as u32).to_le_bytes());
        x
    };
    let size = |i: usize| parts[i].data.len().div_ceil(SECTOR);
    put(&mut disk, 510, [0x55, 0xaa]);
    for (i, p) in parts.iter().enumerate() {
        put(&mut disk, begins[i] * SECTOR, p.data);
        if i < 3 {
            put(&mut disk, 446 + 16 * i, entry(p.purpose.1, begins[i], size(i)));
            continue;
        }
        // a table of its own in the gap in front, which says where the next one is
        let (table, outer) = (begins[i] - 63, begins[3] - 63);
        if i == 3 {
            put(&mut disk, 446 + 48, entry(5, outer, end - outer));
        }
        put(&mut disk, table * SECTOR + 446, entry(p.purpose.1, 63, size(i)));
        if i + 1 < parts.len() {
            put(&mut disk, table * SECTOR + 462, entry(5, begins[i + 1] - 63 - outer, 63 + size(i + 1)));
        }
        put(&mut disk, table * SECTOR + 510, [0x55, 0xaa]);
    }
    disk
}

/// A drive with FAT12, or FAT16 if it has to be larger than two megabytes. Names with "/" are in folders, which come into being by themselves.
pub fn fat(label: &str, files: &[(&str, &[u8])]) -> Bytes {
    let clusters_of = |n: usize| n.div_ceil(SECTOR).max(1);
    // 16 entries of 32 bytes in a cluster: a folder gets four of them
    const OF_FOLDER: usize = 4;
    let room = |(path, data): &(&str, &[u8])| clusters_of(data.len()) + path.matches('/').count() * OF_FOLDER;
    let need: usize = files.iter().map(room).sum();
    let clusters = if need < 3800 { need + 200 } else { need.max(4200) };
    let is_large = clusters >= 4085;
    let table = if is_large { (clusters + 2) * 2 } else { (clusters + 2) * 3 / 2 + 1 }.div_ceil(SECTOR);
    const ROOT: usize = 32; // sectors
    let data_at = 1 + 2 * table + ROOT;
    let mut disk = vec![0; (data_at + clusters) * SECTOR];

    struct Folder {
        entries: Bytes,
        path: String,
    }
    let mut folders = vec![Folder { entries: Vec::new(), path: String::new() }];
    let mut next = 2; // cluster
    let mut chains: Vec<(usize, usize)> = Vec::new();
    // one entry, with as many others in front of it as the name needs
    let entry = |folder: &mut Folder, name: &str, kind: u8, first: usize, size: usize| {
        let short = format!("F{:07}BIN", folder.entries.len() / 32);
        let sum = short.bytes().fold(0u8, |sum, c| sum.rotate_right(1).wrapping_add(c));
        let mut letters: Vec<u16> = name.encode_utf16().collect();
        letters.push(0);
        letters.resize(letters.len().next_multiple_of(13), 0xffff);
        for (k, thirteen) in letters.chunks(13).enumerate().rev() {
            let is_last = (k + 1) * 13 == letters.len();
            let mut x = [0; 32];
            (x[0], x[11], x[13]) = (k as u8 + 1 | if is_last { 0x40 } else { 0 }, 0x0f, sum);
            let places = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
            places.iter().zip(thirteen).for_each(|(&at, c)| put(&mut x, at, c.to_le_bytes()));
            folder.entries.extend(x);
        }
        let mut x = [0; 32];
        put(&mut x, 0, short);
        x[11] = kind;
        put(&mut x, 22, [0, 0x60, 0x21, 0x5a]); // noon, 1 January 2025
        put(&mut x, 26, (first as u16).to_le_bytes());
        put(&mut x, 28, (size as u32).to_le_bytes());
        folder.entries.extend(x);
    };
    if !label.is_empty() {
        let mut x = [0; 32];
        put(&mut x, 0, format!("{label:11}"));
        x[11] = 8;
        folders[0].entries.extend(x);
    }
    let mut of_folders = Vec::new();
    for (path, data) in files {
        let mut parent = 0;
        let mut names: Vec<&str> = path.split('/').collect();
        let name = names.pop().unwrap();
        for folder in names {
            let path = format!("{}{folder}/", folders[parent].path);
            parent = folders.iter().position(|f| f.path == path).unwrap_or_else(|| {
                entry(&mut folders[parent], folder, 0x10, next, 0);
                chains.push((next, OF_FOLDER));
                of_folders.push(next);
                next += OF_FOLDER;
                folders.push(Folder { entries: Vec::new(), path });
                folders.len() - 1
            });
        }
        let first = if data.is_empty() { 0 } else { next };
        entry(&mut folders[parent], name, 0x20, first, data.len());
        if !data.is_empty() {
            put(&mut disk, (data_at + next - 2) * SECTOR, data);
            chains.push((next, clusters_of(data.len())));
            next += clusters_of(data.len());
        }
    }
    put(&mut disk, (1 + 2 * table) * SECTOR, &folders[0].entries);
    for (first, folder) in of_folders.iter().zip(&folders[1..]) {
        assert!(folder.entries.len() <= OF_FOLDER * SECTOR, "too much in one folder");
        put(&mut disk, (data_at + first - 2) * SECTOR, &folder.entries);
    }
    // which cluster comes after which one
    let mut links = vec![0u32; clusters + 2];
    (links[0], links[1]) = (0xfff8, 0xffff);
    for (first, count) in chains {
        (first..first + count).for_each(|k| links[k] = if k + 1 == first + count { 0xffff } else { k as u32 + 1 });
    }
    let mut bytes = vec![0; table * SECTOR];
    for (k, link) in links.iter().enumerate() {
        if is_large {
            put(&mut bytes, 2 * k, (*link as u16).to_le_bytes());
        } else {
            // three bytes for two of them
            let (at, link) = (k * 3 / 2, link & 0xfff);
            let both = u32::from(bytes[at]) | u32::from(bytes[at + 1]) << 8 | link << if k % 2 == 0 { 0 } else { 4 };
            put(&mut bytes, at, &both.to_le_bytes()[..2]);
        }
    }
    put(&mut disk, SECTOR, &bytes);
    put(&mut disk, (1 + table) * SECTOR, &bytes);

    let sectors = data_at + clusters;
    put(&mut disk, 0, b"\xeb\x3c\x90MSDOS5.0\0\x02\x01\x01\0\x02\0\x02");
    put(&mut disk, 19, if sectors < 65536 { sectors as u16 } else { 0 }.to_le_bytes());
    disk[21] = 0xf8;
    put(&mut disk, 22, (table as u16).to_le_bytes());
    put(&mut disk, 24, [63, 0, 255, 0]);
    put(&mut disk, 32, if sectors < 65536 { 0 } else { sectors as u32 }.to_le_bytes());
    put(&mut disk, 36, [0x80, 0, 0x29, 1, 2, 3, 4]);
    put(&mut disk, 43, format!("{:11}", if label.is_empty() { "NO NAME" } else { label }));
    put(&mut disk, 54, if is_large { b"FAT16   " } else { b"FAT12   " });
    put(&mut disk, 510, [0x55, 0xaa]);
    disk
}

// ---- files with a disk. All but the first one leave out what is empty.

/// How `virtual_disk` can pack it.
pub const VIRTUAL: [&str; 8] =
    ["fixed.vhd", "dynamic.vhd", "a.vhdx", "a.vdi", "a.qcow2", "packed.qcow2", "a.vmdk", "packed.vmdk"];
pub fn virtual_disk(name: &str, disk: &[u8]) -> Bytes {
    match name {
        "fixed.vhd" => [disk, &vhd_footer(disk.len(), 2)].concat(),
        "dynamic.vhd" => dynamic_vhd(disk),
        "a.vdi" => vdi(disk),
        "a.qcow2" => qcow2(disk, false),
        "packed.qcow2" => qcow2(disk, true),
        "a.vmdk" => vmdk(disk, ""),
        "a.vhdx" => vhdx(disk),
        "packed.vmdk" => packed_vmdk(disk),
        _ => panic!("nobody knows how to make {name}"),
    }
}
fn is_empty(block: &[u8]) -> bool {
    block.iter().all(|b| *b == 0)
}
fn with_sum(mut head: Bytes, at: usize) -> Bytes {
    let sum = !head.iter().fold(0u32, |sum, b| sum + u32::from(*b));
    put(&mut head, at, sum.to_be_bytes());
    head
}
fn vhd_footer(size: usize, kind: u32) -> Bytes {
    let mut x = vec![0; SECTOR];
    put(&mut x, 0, b"conectix\0\0\0\x02\0\x01\0\0");
    put(&mut x, 16, if kind == 2 { u64::MAX } else { 512 }.to_be_bytes());
    put(&mut x, 28, b"furl\0\x01\0\0Wi2k");
    put(&mut x, 40, (size as u64).to_be_bytes());
    put(&mut x, 48, (size as u64).to_be_bytes());
    put(&mut x, 56, [0, 200, 16, 63]);
    put(&mut x, 60, kind.to_be_bytes());
    put(&mut x, 68, [0x5a; 16]);
    with_sum(x, 64)
}
fn dynamic_vhd(disk: &[u8]) -> Bytes {
    const BLOCK: usize = 2 << 20;
    let blocks: Vec<&[u8]> = disk.chunks(BLOCK).collect();
    let footer = vhd_footer(disk.len(), 3);
    let mut head = vec![0; 1024];
    put(&mut head, 0, b"cxsparse");
    put(&mut head, 8, u64::MAX.to_be_bytes());
    put(&mut head, 16, 1536u64.to_be_bytes());
    put(&mut head, 24, 0x1_0000u32.to_be_bytes());
    put(&mut head, 28, (blocks.len() as u32).to_be_bytes());
    put(&mut head, 32, (BLOCK as u32).to_be_bytes());
    let mut all =
        [footer.clone(), with_sum(head, 36), vec![0xff; (blocks.len() * 4).next_multiple_of(SECTOR)]].concat();
    for (i, block) in blocks.iter().enumerate().filter(|(_, block)| !is_empty(block)) {
        let at = (all.len() / SECTOR) as u32;
        put(&mut all, 1536 + 4 * i, at.to_be_bytes());
        all.extend([0xff; SECTOR]); // which sectors are there
        all.extend(*block);
        all.resize(all.len() + BLOCK - block.len(), 0);
    }
    [all, footer].concat()
}
fn vdi(disk: &[u8]) -> Bytes {
    const BLOCK: usize = 1 << 20;
    let blocks: Vec<&[u8]> = disk.chunks(BLOCK).collect();
    let mut all = vec![0; BLOCK];
    put(&mut all, 0, b"<<< made by hand >>>\n");
    let there = blocks.iter().filter(|block| !is_empty(block)).count();
    let numbers = [
        (64, 0xbeda_107f),
        (68, 0x1_0001),
        (72, 0x190),
        (76, 1),
        (0x154, 512),
        (0x158, BLOCK),
        (0x168, 512),
        (0x178, BLOCK),
        (0x180, blocks.len()),
        (0x184, there),
    ];
    numbers.iter().for_each(|&(at, n)| put(&mut all, at, (n as u32).to_le_bytes()));
    put(&mut all, 0x170, (disk.len() as u64).to_le_bytes());
    put(&mut all, 0x188, [0x5a; 16]);
    let mut number = 0u32;
    for (i, block) in blocks.iter().enumerate() {
        put(&mut all, 512 + 4 * i, if is_empty(block) { u32::MAX } else { number }.to_le_bytes());
        if !is_empty(block) {
            number += 1;
            all.extend(*block);
            all.resize(all.len() + BLOCK - block.len(), 0);
        }
    }
    all
}
fn qcow2(disk: &[u8], packed: bool) -> Bytes {
    const CLUSTER: usize = 64 << 10;
    const LINKS: usize = CLUSTER / 8;
    let clusters: Vec<&[u8]> = disk.chunks(CLUSTER).collect();
    let tables = clusters.len().div_ceil(LINKS);
    // header, how often each one is used (two levels), and where the others are (two levels)
    let mut all = vec![0; (4 + tables) * CLUSTER];
    put(&mut all, 0, b"QFI\xfb\0\0\0\x03");
    put(&mut all, 20, 16u32.to_be_bytes());
    put(&mut all, 24, (disk.len() as u64).to_be_bytes());
    put(&mut all, 36, (tables as u32).to_be_bytes());
    put(&mut all, 40, (3 * CLUSTER as u64).to_be_bytes());
    put(&mut all, 48, (CLUSTER as u64).to_be_bytes());
    put(&mut all, 56, 1u32.to_be_bytes());
    put(&mut all, 96, 4u32.to_be_bytes());
    put(&mut all, 100, 104u32.to_be_bytes());
    put(&mut all, CLUSTER, (2 * CLUSTER as u64).to_be_bytes());
    const USED: u64 = 1 << 63;
    (0..tables).for_each(|k| put(&mut all, 3 * CLUSTER + 8 * k, (((4 + k) * CLUSTER) as u64 | USED).to_be_bytes()));
    for (i, cluster) in clusters.iter().enumerate().filter(|(_, cluster)| !is_empty(cluster)) {
        let whole = [cluster, &vec![0; CLUSTER - cluster.len()][..]].concat();
        let small = if packed { pack_part(Method::Deflate, Level::Fast, &whole, &StopToken::new()).ok() } else { None };
        let place = 4 * CLUSTER + 8 * i;
        // in sectors of 512 bytes, of which the first one may have begun
        match small.filter(|small| small.len() < CLUSTER - 1024) {
            Some(small) => {
                let at = all.len();
                let more = (at % SECTOR + small.len()).div_ceil(SECTOR) - 1;
                put(&mut all, place, (1 << 62 | (more as u64) << 54 | at as u64).to_be_bytes());
                all.extend(small);
            }
            None => {
                all.resize(all.len().next_multiple_of(CLUSTER), 0);
                let at = all.len() as u64;
                put(&mut all, place, (at | USED).to_be_bytes());
                all.extend(whole);
            }
        }
    }
    all.resize(all.len().next_multiple_of(CLUSTER), 0);
    for k in 0..all.len() / CLUSTER {
        put(&mut all, 2 * CLUSTER + 2 * k, 1u16.to_be_bytes());
    }
    all
}
/// `parent`: the number of another disk, of which this one only has the changes.
pub fn vmdk(disk: &[u8], parent: &str) -> Bytes {
    const GRAIN: usize = 64 << 10;
    const LINKS: usize = 512;
    let grains: Vec<&[u8]> = disk.chunks(GRAIN).collect();
    let tables = grains.len().div_ceil(LINKS);
    // the header, 20 sectors that describe it, the list of the tables, and these, of four sectors each
    let (list, first_table) = (21, 22);
    let mut all = vec![0; ((first_table + 4 * tables) * SECTOR).next_multiple_of(GRAIN)];
    put(&mut all, 0, b"KDMV\x01\0\0\0\x03\0\0\0");
    let sectors = disk.len().div_ceil(SECTOR);
    let numbers = [(12, sectors), (20, GRAIN / SECTOR), (28, 1), (36, 20), (56, list), (64, all.len() / SECTOR)];
    numbers.iter().for_each(|&(at, n)| put(&mut all, at, (n as u64).to_le_bytes()));
    put(&mut all, 44, (LINKS as u32).to_le_bytes());
    put(&mut all, 73, b"\n \r\n");
    let parent = if parent.is_empty() { "ffffffff" } else { parent };
    let about = format!(
        "# Disk DescriptorFile\nversion=1\nCID=12345678\nparentCID={parent}\ncreateType=\"monolithicSparse\"\n\
         # Extent description\nRW {sectors} SPARSE \"a.vmdk\"\n"
    );
    put(&mut all, SECTOR, about);
    (0..tables).for_each(|k| put(&mut all, list * SECTOR + 4 * k, ((first_table + 4 * k) as u32).to_le_bytes()));
    for (i, grain) in grains.iter().enumerate().filter(|(_, grain)| !is_empty(grain)) {
        let at = (all.len() / SECTOR) as u32;
        put(&mut all, first_table * SECTOR + 4 * i, at.to_le_bytes());
        all.extend(*grain);
        all.resize(all.len() + GRAIN - grain.len(), 0);
    }
    all
}
/// As it stands in the OVA files in which people hand on virtual PCs: every grain is packed, and the lists come behind them.
fn packed_vmdk(disk: &[u8]) -> Bytes {
    const GRAIN: usize = 64 << 10;
    const LINKS: usize = 512;
    let sectors = disk.len().div_ceil(SECTOR);
    let head = |list: u64| {
        let mut head = vec![0; SECTOR];
        put(&mut head, 0, b"KDMV\x03\0\0\0\x01\0\x03\0");
        let numbers = [(12, sectors as u64), (20, 128), (28, 1), (36, 20), (56, list), (64, 128)];
        numbers.iter().for_each(|&(at, n)| put(&mut head, at, n.to_le_bytes()));
        put(&mut head, 44, (LINKS as u32).to_le_bytes());
        put(&mut head, 73, b"\n \r\n\x01");
        head
    };
    let mark = |sectors: u64, kind: u32| {
        let mut mark = vec![0; SECTOR];
        put(&mut mark, 0, sectors.to_le_bytes());
        put(&mut mark, 12, kind.to_le_bytes());
        mark
    };
    let mut all = head(u64::MAX);
    all.extend(
        format!(
            "# Disk DescriptorFile\nversion=1\nCID=12345678\nparentCID=ffffffff\ncreateType=\"streamOptimized\"\n\
         # Extent description\nRW {sectors} SPARSE \"a.vmdk\"\n"
        )
        .bytes(),
    );
    all.resize(128 * SECTOR, 0);
    let mut list = Bytes::new();
    for (k, grains) in disk.chunks(GRAIN * LINKS).enumerate() {
        let mut table = vec![0; 4 * LINKS];
        for (i, grain) in grains.chunks(GRAIN).enumerate().filter(|(_, grain)| !is_empty(grain)) {
            let whole = [grain, &vec![0; GRAIN - grain.len()][..]].concat();
            let data = pack_part(Method::Deflate, Level::Fast, &whole, &StopToken::new()).unwrap();
            let zlib = [b"\x78\x01", &data[..], &adler32(&whole).to_be_bytes()].concat();
            put(&mut table, 4 * i, ((all.len() / SECTOR) as u32).to_le_bytes());
            all.extend((((k * LINKS + i) * GRAIN / SECTOR) as u64).to_le_bytes());
            all.extend((zlib.len() as u32).to_le_bytes());
            all.extend(zlib);
            all.resize(all.len().next_multiple_of(SECTOR), 0);
        }
        all.extend(mark(4, 1));
        list.extend(((all.len() / SECTOR) as u32).to_le_bytes());
        all.extend(table);
    }
    all.extend(mark(1, 2));
    let at = (all.len() / SECTOR) as u64;
    all.extend(list);
    all.resize(all.len().next_multiple_of(SECTOR), 0);
    [all, mark(1, 3), head(at), vec![0; SECTOR]].concat()
}
/// What people download for a Mac: partitions with their names, packed with BZIP2, and a list of them at the end.
pub fn dmg(parts: &[(&str, &[u8])]) -> Bytes {
    const CHUNK: usize = 256 << 10;
    // a kind of checksum, its size in bits, and room for 128 bytes
    let sum = |data: &[u8]| {
        [&2u32.to_be_bytes()[..], &32u32.to_be_bytes(), &crc32(0, data).to_be_bytes(), &[0; 124]].concat()
    };
    let (mut all, mut list, mut sector) = (Bytes::new(), String::new(), 0u64);
    for (name, data) in parts {
        assert!(data.len().is_multiple_of(SECTOR));
        let mut chunks = Bytes::new();
        let mut chunk = |kind: u32, first: usize, sectors: usize, at: usize, size: usize| {
            chunks.extend([kind.to_be_bytes(), [0; 4]].concat());
            [first, sectors, at, size].iter().for_each(|n| chunks.extend((*n as u64).to_be_bytes()));
        };
        for (i, raw) in data.chunks(CHUNK).enumerate() {
            let (first, sectors, at) = (i * CHUNK / SECTOR, raw.len() / SECTOR, all.len());
            if is_empty(raw) {
                chunk(2, first, sectors, at, 0);
            } else {
                all.extend(pack_part(Method::Bzip2, Level::Fast, raw, &StopToken::new()).unwrap());
                chunk(0x8000_0006, first, sectors, at, all.len() - at);
            }
        }
        chunk(0xffff_ffff, data.len() / SECTOR, 0, all.len(), 0);
        let count = (chunks.len() / 40) as u32;
        let head =
            [&b"mish\0\0\0\x01"[..], &sector.to_be_bytes(), &((data.len() / SECTOR) as u64).to_be_bytes(), &[0; 8]];
        let table = [&head.concat()[..], &520u32.to_be_bytes(), &[0; 28], &sum(data), &count.to_be_bytes(), &chunks];
        let letters = String::from_utf8(Typist::of_mail().set(&table.concat())).unwrap();
        list += &format!(
            "<dict><key>Attributes</key><string>0x0050</string><key>CFName</key><string>{name}</string><key>Data</key><data>\n\
             {letters}\n</data><key>ID</key><string>0</string><key>Name</key><string>{name}</string></dict>\n"
        );
        sector += (data.len() / SECTOR) as u64;
    }
    let list = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple Computer//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict><key>resource-fork</key><dict>\
         <key>blkx</key><array>\n{list}</array></dict></dict>\n</plist>\n"
    );
    let mut end = vec![0; SECTOR];
    put(&mut end, 0, b"koly\0\0\0\x04\0\0\x02\0\0\0\0\x01");
    put(&mut end, 32, (all.len() as u64).to_be_bytes());
    put(&mut end, 56, [0, 0, 0, 1, 0, 0, 0, 1]);
    put(&mut end, 64, [0x5a; 16]);
    put(&mut end, 80, sum(&all));
    put(&mut end, 216, (all.len() as u64).to_be_bytes());
    put(&mut end, 224, (list.len() as u64).to_be_bytes());
    put(&mut end, 488, 1u32.to_be_bytes());
    put(&mut end, 492, sector.to_be_bytes());
    [&all[..], list.as_bytes(), &end].concat()
}
/// Puts the checksum of a part of a VHDX file into it, a CRC-32C.
fn sum_up_vhdx(part: &mut [u8]) {
    put(part, 4, [0; 4]);
    let sum = !part.iter().fold(!0u32, |sum, b| {
        (0..8).fold(sum ^ u32::from(*b), |x, _| x >> 1 ^ if x & 1 == 1 { 0x82f6_3b78 } else { 0 })
    });
    put(part, 4, sum.to_le_bytes());
}
/// Moves the facts about the disk to the end of a VHDX file, and turns their order around. Only its lists say where anything is.
pub fn move_facts(vhdx: &mut Bytes) {
    const MB: usize = 1 << 20;
    let place = vhdx.len();
    assert!(place.is_multiple_of(MB) && vhdx[2 * MB..].starts_with(b"metadata"));
    vhdx.extend_from_within(2 * MB..3 * MB);
    vhdx[2 * MB..3 * MB].fill(0x77);
    let count = usize::from(vhdx[place + 10]);
    let entries: Vec<Bytes> = vhdx[place + 32..][..32 * count].chunks(32).rev().map(<[u8]>::to_vec).collect();
    put(vhdx, place + 32, entries.concat());
    for at in [192 << 10, 256 << 10] {
        let list = &mut vhdx[at..at + (64 << 10)];
        put(list, 32 + 32, (place as u64).to_le_bytes());
        sum_up_vhdx(list);
    }
}
/// Says in both headers of a VHDX file that the last changes only stand in its log, as they do as long as somebody uses the disk.
pub fn leave_open(vhdx: &mut [u8]) {
    for at in [64 << 10, 128 << 10] {
        let head = &mut vhdx[at..at + 4096];
        assert!(head.starts_with(b"head"));
        put(head, 48, [0x66; 16]);
        sum_up_vhdx(head);
    }
}
fn vhdx(disk: &[u8]) -> Bytes {
    const MB: usize = 1 << 20;
    let id = |first: u32, rest: &[u8; 12]| [&first.to_le_bytes()[..], rest].concat();
    let mut all = vec![0; 4 * MB];
    put(&mut all, 0, b"vhdxfile");
    for (at, number) in [(64 << 10, 1u64), (128 << 10, 2)] {
        let head = &mut all[at..at + 4096];
        put(head, 0, b"head");
        put(head, 8, number.to_le_bytes());
        put(head, 16, [0x5a; 32]);
        put(head, 66, 1u16.to_le_bytes());
        put(head, 68, (MB as u32).to_le_bytes());
        put(head, 72, (MB as u64).to_le_bytes());
        sum_up_vhdx(head);
    }
    let facts = id(0x8b7c_a206, b"\x90\x47\x9a\x4b\xb8\xfe\x57\x5f\x05\x0f\x88\x6e");
    let table = id(0x2dc2_7766, b"\x23\xf6\x00\x42\x9d\x64\x11\x5e\x9b\xfd\x4a\x08");
    for at in [192 << 10, 256 << 10] {
        let list = &mut all[at..at + (64 << 10)];
        put(list, 0, b"regi");
        put(list, 8, 2u32.to_le_bytes());
        for (i, (name, place)) in [(&table, 3), (&facts, 2)].into_iter().enumerate() {
            put(list, 16 + 32 * i, name);
            put(list, 32 + 32 * i, ((place * MB) as u64).to_le_bytes());
            put(list, 40 + 32 * i, (MB as u32).to_le_bytes());
            put(list, 44 + 32 * i, 1u32.to_le_bytes());
        }
        sum_up_vhdx(list);
    }
    let size = disk.len() as u64;
    assert!(size.is_multiple_of(SECTOR as u64));
    let items = [
        (
            id(0xcaa1_6737, b"\x36\xfa\x43\x4d\xb3\xb6\x33\xf0\xaa\x44\xe7\x6b"),
            (MB as u64).to_le_bytes().to_vec(),
            4u32,
        ),
        (id(0x2fa5_4224, b"\x1b\xcd\x76\x48\xb2\x11\x5d\xbe\xd8\x3b\xf4\xb8"), size.to_le_bytes().to_vec(), 6),
        (id(0xbeca_12ab, b"\xe6\xb2\x23\x45\x93\xef\xc3\x09\xe0\x00\xc7\x46"), vec![0x5a; 16], 6),
        (id(0x8141_bf1d, b"\x6f\xa9\x09\x47\xba\x47\xf2\x33\xa8\xfa\xab\x5f"), 512u32.to_le_bytes().to_vec(), 6),
        (id(0xcda3_48c7, b"\x5d\x44\x71\x44\x9c\xc9\xe9\x88\x52\x51\xc5\x56"), 512u32.to_le_bytes().to_vec(), 6),
    ];
    put(&mut all, 2 * MB, b"metadata");
    put(&mut all, 2 * MB + 10, (items.len() as u16).to_le_bytes());
    for (i, (name, fact, flags)) in items.iter().enumerate() {
        let (entry, place) = (2 * MB + 32 + 32 * i, (64 << 10) + 16 * i);
        put(&mut all, entry, name);
        put(&mut all, entry + 16, (place as u32).to_le_bytes());
        put(&mut all, entry + 20, (fact.len() as u32).to_le_bytes());
        put(&mut all, entry + 24, flags.to_le_bytes());
        put(&mut all, 2 * MB + place, fact);
    }
    for (i, block) in disk.chunks(MB).enumerate().filter(|(_, block)| !is_empty(block)) {
        let at = (all.len() / MB) as u64;
        put(&mut all, 3 * MB + 8 * i, (at << 20 | 6).to_le_bytes());
        all.extend(block);
        all.resize(all.len().next_multiple_of(MB), 0);
    }
    all
}
/// What is on a virtual disk, and how large its sectors are. By the documents, and not by the engine.
pub fn contents_of(disk: &Path) -> (Bytes, usize) {
    let f = crate::load(disk);
    let u32_at = |at: usize| u32::from_le_bytes(f[at..at + 4].try_into().unwrap()) as usize;
    let u64_at = |at: usize| u64::from_le_bytes(f[at..at + 8].try_into().unwrap()) as usize;
    assert!(&f[..8] == b"vhdxfile" && &f[192 << 10..][..4] == b"regi" && f.len() % (1 << 20) == 0);
    // both lists begin with the first bytes of the numbers that name what is in them
    let find = |list: usize, count: usize, name: u32| {
        (0..count)
            .map(|i| list + 32 * i)
            .find(|&at| u32_at(at) == name as usize)
            .unwrap_or_else(|| panic!("no {name:x}"))
    };
    let regions = (192 << 10) + 16;
    let count = u32_at((192 << 10) + 8);
    let table = u64_at(find(regions, count, 0x2DC2_7766) + 16);
    let facts = u64_at(find(regions, count, 0x8B7C_A206) + 16);
    let count = usize::from(f[facts + 10]);
    let fact = |name| facts + u32_at(find(facts + 32, count, name) + 16);
    let (block, size, sector) = (u32_at(fact(0xCAA1_6737)), u64_at(fact(0x2FA5_4224)), u32_at(fact(0x8141_BF1D)));
    let ratio = (sector << 23) / block;
    let mut data = vec![0; size];
    for (i, to) in data.chunks_mut(block).enumerate() {
        let entry = u64_at(table + 8 * (i + i / ratio));
        if entry & 7 == 6 {
            let n = to.len();
            to.copy_from_slice(&f[entry >> 20 << 20..][..n]);
        }
    }
    (data, sector)
}
