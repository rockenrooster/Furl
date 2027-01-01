//! The outside of an archive file: header, position of the index, encryption.
//!
//! ```text
//!   0  signature "FURL" 1A 0D 0A, format version
//!   8  flags: 1 = encrypted, 2 = keeps versions, see `ledger.rs`: then there is something else behind the header
//!   9  from version 5 of the format on: which Furl has written this, 0 6 1 for 1.6.0
//!  12  rounds of the password function
//!  16  position of the index     24  its size     32  its checksum
//!  40  salt (16 bytes)
//!  56  checksum of the 56 bytes before
//!  64  payload of the groups, then the index: size of its first half (4 bytes), then both halves, each packed
//! ```
//!
//! All positions count from the signature: an archive that unpacks itself lies behind a program, see `program.rs`.
use std::path::Path;
use std::sync::Arc;

use super::crypto::{Cipher, random};
use super::decode::{unpack_parts, unpack_small};
use super::index::{
    Codec, FIRST_VERSION, Group, Index, Item, LATEST_VERSION, Vintage, WITH_FORETELLING, WITH_VINTAGES,
};
use super::io::{File, IN_USE, Refused, error_of, is_refusal};
use super::ledger::{Book, VERSIONS, copy_of_header, is_book, pieces_of};
use super::program::archive_behind;
use super::same::{Content, Same};
use crate::base::bytes::{ByteReader, ByteWriter};
use crate::base::hash::hash_leaf;
use crate::base::{Buffer, Fault, Res};
use crate::{Errc, Error, StopToken, VERSION_NUMBER};

pub const HEADER_SIZE: usize = 64;
/// PBKDF2-HMAC-SHA512
const PASSWORD_ROUNDS: u32 = 210_000;
/// A few seconds, which nobody can cancel.
const MOST_ROUNDS: u32 = 10_000_000;
pub const SIGNATURE: [u8; 7] = *b"FURL\x1a\x0d\x0a";

/// What `VERSION_NUMBER` is for people: "1.6.0". Nothing if nobody knows.
pub fn name_of_program(program: u32) -> String {
    let [_, major, minor, patch] = program.to_be_bytes();
    if program == 0 { String::new() } else { format!("{major}.{minor}.{patch}") }
}

fn error(code: Errc, path: &Path) -> Fault {
    Error { code, path: path.to_path_buf(), ..Default::default() }.into()
}
pub fn corrupt(path: &Path) -> Fault {
    Error::new(Errc::Corrupt, "The archive is damaged.", path).into()
}

#[derive(Clone, Debug)]
pub struct Header {
    pub version: u8,
    pub encrypted: bool,
    pub keeps_versions: bool,
    /// Which Furl has written it, like `VERSION_NUMBER`. 0: one that did not say so, up to 1.5. If a mistake of a certain one comes to light, a later one knows where to look for it. It is no reason to refuse anything.
    pub program: u32,
    pub rounds: u32,
    pub index_at: u64,
    pub index_size: u64,
    pub index_check: u64,
    pub salt: [u8; Cipher::SALT],
}
impl Default for Header {
    fn default() -> Self {
        Self {
            version: LATEST_VERSION,
            encrypted: false,
            keeps_versions: false,
            program: VERSION_NUMBER,
            rounds: PASSWORD_ROUNDS,
            index_at: 0,
            index_size: 0,
            index_check: 0,
            salt: [0; Cipher::SALT],
        }
    }
}
impl Header {
    /// That of a new archive, and what encrypts it if there is a password.
    pub fn for_new(password: &str) -> Res<(Self, Option<Arc<Cipher>>)> {
        let mut header = Self { encrypted: !password.is_empty(), ..Default::default() };
        if header.encrypted {
            random(&mut header.salt)?;
        }
        let cipher = header.cipher(password)?;
        Ok((header, cipher))
    }
    /// None if the archive is not encrypted.
    pub fn cipher(&self, password: &str) -> Res<Option<Arc<Cipher>>> {
        self.encrypted.then(|| Cipher::new(password, &self.salt, self.rounds).map(Arc::new)).transpose()
    }
    pub fn pack(&self) -> [u8; HEADER_SIZE] {
        let mut h = [0; HEADER_SIZE];
        h[..7].copy_from_slice(&SIGNATURE);
        h[7] = self.version;
        let program = if self.version < WITH_FORETELLING { 0 } else { self.program };
        let flags = u32::from(self.encrypted) | u32::from(self.keeps_versions) << 1 | program << 8;
        h[8..12].copy_from_slice(&flags.to_le_bytes());
        h[12..16].copy_from_slice(&self.rounds.to_le_bytes());
        h[16..24].copy_from_slice(&self.index_at.to_le_bytes());
        h[24..32].copy_from_slice(&self.index_size.to_le_bytes());
        h[32..40].copy_from_slice(&self.index_check.to_le_bytes());
        h[40..56].copy_from_slice(&self.salt);
        let check = hash_leaf(&h[..56], 0);
        h[56..].copy_from_slice(&check.to_le_bytes());
        h
    }
    /// `path`: for what is said when it does not work.
    pub fn unpack(h: &[u8], path: &Path) -> Res<Self> {
        if !h.starts_with(&SIGNATURE) {
            return Err(error(Errc::NotAnArchive, path));
        }
        let Some(h) = h.first_chunk::<HEADER_SIZE>() else { return Err(corrupt(path)) };
        if !(FIRST_VERSION..=LATEST_VERSION).contains(&h[7]) {
            return Err(error(Errc::UnsupportedVersion, path));
        }
        let u32_at = |i: usize| u32::from_le_bytes(h[i..i + 4].try_into().unwrap());
        let u64_at = |i: usize| u64::from_le_bytes(h[i..i + 8].try_into().unwrap());
        if u64_at(56) != hash_leaf(&h[..56], 0) {
            return Err(corrupt(path));
        }
        let all = u32_at(8);
        let (flags, program) = if h[7] < WITH_FORETELLING { (all, 0) } else { (all & 0xff, all >> 8) };
        if flags > if h[7] < WITH_VINTAGES { 1 } else { 3 } {
            return Err(error(Errc::UnsupportedVersion, path));
        }
        let header = Self {
            version: h[7],
            encrypted: flags & 1 != 0,
            keeps_versions: flags & 2 != 0,
            program,
            rounds: u32_at(12),
            index_at: u64_at(16),
            index_size: u64_at(24),
            index_check: u64_at(32),
            salt: h[40..56].try_into().unwrap(),
        };
        if header.encrypted && (header.rounds == 0 || header.rounds > MOST_ROUNDS) {
            return Err(corrupt(path));
        }
        if header.keeps_versions && !is_book(&header) {
            return Err(corrupt(path));
        }
        Ok(header)
    }
    /// What of it is authenticated along with something that is encrypted, from version 5 on: all but the checksums.
    pub fn context(h: &[u8; HEADER_SIZE]) -> [u64; 6] {
        [0, 1, 2, 3, 5, 6].map(|i| u64::from_le_bytes(h[8 * i..8 * i + 8].try_into().unwrap()))
    }
    /// Whether these bytes are as somebody has written them, whatever version that was.
    pub fn is_whole(h: &[u8; HEADER_SIZE]) -> bool {
        h.starts_with(&SIGNATURE) && h[56..] == hash_leaf(&h[..56], 0).to_le_bytes()
    }
    /// The one that stands there in a file. An archive that keeps versions has copies of it, and if the beginning of the file cannot be used, one of these counts. But not if it is as it should be, only of a
    /// version that nobody here knows.
    pub fn read(file: &File, start: u64, refused: &Refused) -> Res<Self> {
        let mut h = [0; HEADER_SIZE];
        let read = file.read_at(start, &mut h);
        if let Err(e) = &read
            && is_refusal(e.os_code)
        {
            refused.note(start..start + HEADER_SIZE as u64, e.clone())?;
        }
        match read.map_err(Fault::from).and_then(|n| Self::unpack(&h[..n], file.path())) {
            Err(Fault::Error(e)) if start == 0 && !Self::is_whole(&h) => {
                copy_of_header(file, refused).unwrap_or(Err(Fault::Error(e)))
            }
            header => header,
        }
    }
}

/// How to read an archive that keeps versions. Whoever opens one says so, because then programs that never have to do with one do not
/// have all of that inside: those in front of self-extracting archives.
pub struct Versions {
    /// `Container::open_book`
    pub open: fn(&mut Container, Option<u32>) -> Res,
    /// `Container::all_files`
    pub all_files: fn(&Container) -> Res<Vec<Item>>,
    /// `same::among`
    pub same: fn(&Container, Vec<Content>, &StopToken) -> Res<Same>,
}

/// An archive file opened for reading.
pub struct Container {
    pub file: Arc<File>,
    /// Where the archive begins in there.
    pub start: u64,
    pub header: Header,
    pub file_size: u64,
    pub cipher: Option<Arc<Cipher>>,
    pub index: Index,
    /// If it keeps versions.
    pub book: Option<Box<Book>>,
    pub versions: Option<&'static Versions>,
    /// What its disk does not read, as far as somebody has met it who wants all that is left.
    pub refused: Refused,
}
impl Container {
    pub fn open(path: &Path, password: &str, stop: &StopToken) -> Res<Self> {
        Self::of(File::open(path)?, password, None, Some(&VERSIONS), stop)
    }
    /// `which`: a version, if it keeps several. The latest one if there is no number.
    pub fn of(
        file: File, password: &str, which: Option<u32>, versions: Option<&'static Versions>, stop: &StopToken,
    ) -> Res<Self> {
        Self::with(file, password, which, versions, Refused::together(), stop)
    }
    /// For whoever is going to change it where it lies. There the first thing that the disk refuses is the end. It may read it tomorrow, perhaps the newest version, and nobody must have written over that by
    /// then because he took it for lost.
    pub fn to_change(file: File, password: &str, stop: &StopToken) -> Res<Self> {
        Self::with(file, password, None, Some(&VERSIONS), Refused::strict(), stop)
    }
    fn with(
        file: File, password: &str, which: Option<u32>, versions: Option<&'static Versions>, refused: Refused,
        stop: &StopToken,
    ) -> Res<Self> {
        let file = Arc::new(file);
        let path = file.path();
        let file_size = file.size()?;
        let (mut head, mut start) = ([0; 2], 0);
        if file.read_at(0, &mut head).is_ok()
            && head == *b"MZ"
            && let Some(behind) = archive_behind(&*file)?.filter(|b| b.own)
        {
            start = behind.start;
        }
        let mut header = Header::read(&file, start, &refused)?;
        if header.keeps_versions {
            if !file.held() {
                return Err(error_of(IN_USE[0], path).into());
            }
            // somebody may have moved things until now
            header = Header::read(&file, start, &refused)?;
        }
        if !has_room_for_index(&header, file_size.saturating_sub(start)) {
            return Err(corrupt(path));
        }
        if header.encrypted && password.is_empty() {
            return Err(error(Errc::PasswordRequired, path));
        }
        let cipher = header.cipher(password)?;
        if header.keeps_versions {
            let Some(how) = versions else {
                let detail = "This archive keeps versions. It takes Furl itself to open it.";
                return Err(Error::new(Errc::Unsupported, detail, path).into());
            };
            let index = Index::default();
            let (file, book) = (file.clone(), None);
            let mut c = Self { start, header, file_size, cipher, index, book, versions, file, refused };
            (how.open)(&mut c, which)?;
            return Ok(c);
        }
        if let Some(n) = which {
            let detail = format!("Can't open version {n}. This archive has no version history.");
            return Err(Error::new(Errc::InvalidArgument, detail, path).into());
        }
        let index = read_index(&file, start, &header, cipher.as_deref(), true, stop)?;
        refused.has_read(start + header.index_at);
        let (file, book) = (file.clone(), None);
        Ok(Self { start, header, file_size, cipher, index, book, versions, file, refused })
    }
    /// Nothing but groups, whose payloads nobody asks for.
    #[cfg(test)]
    pub fn for_tests(groups: Vec<Group>) -> Self {
        let file = Arc::new(File::open(&std::env::current_exe().unwrap()).unwrap());
        let index = Index { groups, ..Default::default() };
        let (header, versions, refused) = (Header::default(), None, Refused::together());
        Self { file, start: 0, header, file_size: 0, cipher: None, index, book: None, versions, refused }
    }
    /// Reads and, if needed, decrypts the payload of a block.
    pub fn read(&self, group: &Group, block: usize) -> Res<Buffer<u8>> {
        self.load(group, block, None)
    }
    /// The same for whoever wants all that is left of an archive: what the disk does not read is damage like any other.
    pub fn read_what_is_left(&self, group: &Group, block: usize, stop: &StopToken) -> Res<Buffer<u8>> {
        self.load(group, block, Some(stop))
    }
    /// Whether a block is still what was stored there. It is only read, and not unpacked. `careful`: what the disk does not read is damage as well, as in `read_what_is_left`.
    pub fn is_good(&self, group: &Group, block: usize, careful: Option<&StopToken>) -> Res<bool> {
        match self.load(group, block, careful) {
            Err(e) if e.is_damage() => Ok(false),
            payload => Ok(group.blocks[block].is(&payload?)),
        }
    }
    fn load(&self, group: &Group, block: usize, careful: Option<&StopToken>) -> Res<Buffer<u8>> {
        let plain_size = group.blocks[block].size as usize;
        let size = plain_size + if self.cipher.is_some() { Cipher::OVERHEAD } else { 0 };
        let mut stored = Buffer::<u8>::with_size(size);
        // Only stored bytes do not need each other.
        let whole = self.cipher.is_some() || group.blocks[block].codec != Codec::Stored;
        let from = stored_from(group, block, self.cipher.is_some());
        if !self.read_payload(group, from, &mut stored, careful.map(|stop| (whole, stop)))? {
            return Err(corrupt(self.file.path()));
        }
        if let Some(cipher) = &self.cipher {
            let mut plain = Buffer::<u8>::with_size(plain_size);
            if !cipher.open(&stored, &block_context(group.vintage, group.start, block), &mut plain) {
                return Err(corrupt(self.file.path()));
            }
            stored = plain;
        }
        stored.clear_slack();
        Ok(stored)
    }
    /// Bytes of a group's payload as they are stored, from one of them on. False if not all of them are there. `careful`: see `Refused::read`.
    fn read_payload(&self, g: &Group, from: u64, to: &mut [u8], careful: Option<(bool, &StopToken)>) -> Res<bool> {
        let read = |at: u64, to: &mut [u8]| match careful {
            Some((whole, stop)) => self.refused.read(&self.file, self.start + at, to, whole, stop),
            None => Ok(self.file.read_lasting(self.start + at, to)?),
        };
        if g.cuts.is_empty() {
            return Ok(read(g.at + from, to)? == to.len());
        }
        let mut done = 0;
        for p in pieces_of(g, self.cipher.is_some()) {
            let skip = (from + done as u64).saturating_sub(p.from);
            if skip >= p.size || done == to.len() {
                continue;
            }
            let n = (to.len() - done).min((p.size - skip) as usize);
            if read(p.at + skip, &mut to[done..done + n])? != n {
                return Ok(false);
            }
            done += n;
        }
        Ok(done == to.len())
    }
}

/// An index consists of the groups and the items, each packed on its own, with the size of the first one in front.
pub fn join_halves(groups: &[u8], items: &[u8], version: u8) -> Vec<u8> {
    let mut w = ByteWriter::new();
    if version < WITH_FORETELLING {
        // that was enough for some 40 TB
        w.bytes(&(groups.len() as u32).to_le_bytes());
    } else {
        w.number(groups.len() as u64);
    }
    [groups, items].iter().for_each(|half| w.bytes(half));
    w.into_data()
}
fn halves_of(packed: &[u8], version: u8) -> Option<(&[u8], &[u8])> {
    let mut r = ByteReader::new(packed);
    let size = if version < WITH_FORETELLING {
        r.bytes(4).try_into().map_or(0, u32::from_le_bytes).into()
    } else {
        r.number()
    };
    let groups = r.bytes(size);
    r.ok().then(|| (groups, r.rest()))
}
/// Whether the index can lie where the header says, in an archive of so many bytes. There is no other limit for its size: a large archive has a large one, and whoever claims that has to have a file as large as that.
pub fn has_room_for_index(header: &Header, archive_size: u64) -> bool {
    let (at, size) = (header.index_at, header.index_size);
    at >= HEADER_SIZE as u64 && at <= archive_size && size <= archive_size - at
}
/// The index of an archive that keeps no versions, with everything that whoever opens it looks at. `start`: of the archive in the file. `overlaps`: see
/// `Index::parse`.
pub fn read_index(
    file: &File, start: u64, header: &Header, cipher: Option<&Cipher>, overlaps: bool, stop: &StopToken,
) -> Res<Index> {
    let path = file.path();
    if !has_room_for_index(header, file.size()?.saturating_sub(start)) {
        return Err(corrupt(path));
    }
    // the checksum covers the stored bytes, so damage and a wrong password can be told apart
    let mut packed = Buffer::<u8>::with_size(header.index_size as usize);
    let n = file.read_at(start + header.index_at, &mut packed)?;
    if n != packed.len() || hash_leaf(&packed, 0) != header.index_check {
        return Err(corrupt(path));
    }
    if let Some(cipher) = cipher {
        let Some(plain_size) = n.checked_sub(Cipher::OVERHEAD) else { return Err(corrupt(path)) };
        let mut plain = Buffer::<u8>::with_size(plain_size);
        if !cipher.open(&packed, &index_context(header), &mut plain) {
            return Err(error(Errc::WrongPassword, path));
        }
        packed = plain;
    }
    if stop.stopped() {
        return Err(Fault::Cancelled);
    }
    let parse = || {
        let (groups, items) = halves_of(&packed, header.version).ok_or(Fault::Damaged)?;
        let packed_items = items.len() as u64;
        let unpack: fn(&[u8]) -> Res<Vec<u8>> = match header.version {
            FIRST_VERSION => |packed| unpack_small(packed).ok_or(Fault::Damaged),
            _ => unpack_parts,
        };
        Index::parse(&unpack(groups)?, &unpack(items)?, header.index_at, packed_items, header.version, overlaps)
    };
    parse().map_err(|e| if e.is_damage() { corrupt(path) } else { e })
}

// Encrypted payloads are longer than the block says; blocks lie one behind the other.
const fn overhead(blocks: usize, encrypted: bool) -> u64 {
    if encrypted { (blocks * Cipher::OVERHEAD) as u64 } else { 0 }
}
pub fn stored_size(g: &Group, encrypted: bool) -> u64 {
    g.size + overhead(g.blocks.len(), encrypted)
}
/// Where a block begins in the payload of its group as it is stored.
pub fn stored_from(g: &Group, block: usize, encrypted: bool) -> u64 {
    g.blocks[block].at + overhead(block, encrypted)
}

// What is authenticated along with something that is encrypted. The first number says what it is, so that nothing can be used for something else. Up to
// version 4 blocks and the index had a single number, which none of these is as long as.
pub const FOR_PAGES: u64 = 1;
pub const FOR_SHEETS: u64 = 2;
const FOR_BLOCKS: u64 = 3;
const FOR_INDEX: u64 = 4;
/// What stands on a page behind the rest, see `Ledger::scattered`.
pub const FOR_MORE: u64 = 5;
/// Ties a block to its place in the stream, so blocks cannot be swapped. An update keeps old groups as they are, so their vintage says how that was done.
pub fn block_context(vintage: Vintage, group_start: u64, block: usize) -> Vec<u64> {
    match vintage {
        Vintage::First | Vintage::Second => vec![group_start.wrapping_mul(65537).wrapping_add(block as u64)],
        Vintage::Latest => vec![FOR_BLOCKS, group_start, block as u64],
    }
}
/// Ties the index to the header, which nobody can change without the password then. The checksum of the index is not in there: it is only made when that is encrypted.
pub fn index_context(header: &Header) -> Vec<u64> {
    if header.version < WITH_FORETELLING {
        return vec![!0];
    }
    [&[FOR_INDEX][..], &Header::context(&header.pack())].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With a single number, block 65,537 of one group had the same context as the first one of a group that begins a byte later.
    #[test]
    fn every_block_has_a_context_of_its_own() {
        let of = |vintage, at: (u64, usize)| block_context(vintage, at.0, at.1);
        let (a, b) = ((0, 65537), (1, 0));
        assert_eq!(of(Vintage::Second, a), of(Vintage::Second, b));
        assert_ne!(of(Vintage::Latest, a), of(Vintage::Latest, b));
        assert_eq!(of(Vintage::First, (7, 3)), [7 * 65537 + 3]);
    }

    /// Up to version 4 of the format there is no room for it, and those numbers are flags. Nobody minds one that is higher than his own.
    #[test]
    fn who_has_written_a_header() {
        assert_eq!(name_of_program(VERSION_NUMBER), crate::VERSION);
        assert_eq!((name_of_program(0x0a_0b_0c), name_of_program(0)), ("10.11.12".into(), String::new()));
        let open = |mut h: [u8; HEADER_SIZE]| {
            let check = hash_leaf(&h[..56], 0);
            h[56..].copy_from_slice(&check.to_le_bytes());
            match Header::unpack(&h, Path::new("")) {
                Ok(x) => Some((x.program, x.encrypted, x.keeps_versions)),
                Err(e) => {
                    assert!(matches!(e, Fault::Error(e) if e.code == Errc::UnsupportedVersion));
                    None
                }
            }
        };
        for (version, program, there) in
            [(5, VERSION_NUMBER, VERSION_NUMBER), (5, 0xff_ff_ff, 0xff_ff_ff), (5, 0, 0), (4, VERSION_NUMBER, 0)]
        {
            let h = Header { version, program, encrypted: true, ..Default::default() }.pack();
            assert_eq!(open(h), Some((there, true, false)), "{version}, {program}");
            // flags that nobody knows
            for bit in 2..32 {
                let mut other = h;
                other[8 + bit / 8] ^= 1 << (bit % 8);
                assert_eq!(open(other).is_some(), version == 5 && bit >= 8, "{version}, bit {bit}");
            }
        }
    }

    /// Archives of more than a hundred million files have an index of several gigabytes. Until 1.5.7 everybody refused one of more than two, and nobody had told whoever packed it.
    #[test]
    fn an_index_may_be_as_large_as_the_file() {
        let fits = |index_at, index_size, archive| {
            has_room_for_index(&Header { index_at, index_size, ..Default::default() }, archive)
        };
        for size in [0, 1, 2 << 30, (2 << 30) + 1, 90 << 30] {
            assert!(fits(64, size, 64 + size) && fits(1 << 40, size, (1 << 40) + size), "{size}");
            assert!(!fits(64, size + 1, 64 + size) && !fits(65, size, 64 + size), "{size}");
        }
        assert!(!fits(63, 1, 1000) && !fits(0, 0, 1000) && !fits(1001, 0, 1000));
        assert!(!fits(u64::MAX, 1, 1000) && !fits(64, u64::MAX, 1000) && !fits(u64::MAX, u64::MAX, u64::MAX - 1));
    }

    #[test]
    fn both_halves_come_back() {
        for (groups, items) in [(0, 0), (0, 9), (9, 0), (127, 5), (128, 5), (70_000, 100_000)] {
            let (groups, items) = (vec![1; groups], vec![2; items]);
            for version in FIRST_VERSION..=LATEST_VERSION {
                let packed = join_halves(&groups, &items, version);
                assert_eq!(halves_of(&packed, version), Some((&groups[..], &items[..])), "version {version}");
                let short = &packed[..packed.len() - items.len()];
                assert!(groups.is_empty() || halves_of(&short[..short.len() - 1], version).is_none());
            }
        }
        // no size may lead beyond the end, whatever it is
        for size in [1u64, 1 << 31, 1 << 40, u64::MAX] {
            let mut w = ByteWriter::new();
            w.number(size);
            assert!(halves_of(w.data(), LATEST_VERSION).is_none());
            assert!(halves_of(&(size as u32).to_le_bytes(), 4).is_none_or(|x| x == (&[][..], &[][..])));
        }
    }

    /// All that stands in the header counts, but for the checksums.
    #[test]
    fn the_index_knows_its_header() {
        let header =
            Header { encrypted: true, index_at: 1000, index_size: 500, salt: [7; Cipher::SALT], ..Default::default() };
        let own = index_context(&header);
        let others = [
            Header { version: 4, ..header.clone() },
            Header { encrypted: false, ..header.clone() },
            Header { keeps_versions: true, ..header.clone() },
            Header { rounds: 1, ..header.clone() },
            Header { program: VERSION_NUMBER + 1, ..header.clone() },
            Header { index_at: 1001, ..header.clone() },
            Header { index_size: 501, ..header.clone() },
            Header { salt: [8; Cipher::SALT], ..header.clone() },
        ];
        assert!(others.iter().all(|h| index_context(h) != own));
        assert_eq!(index_context(&Header { index_check: 5, ..header.clone() }), own);
        assert_eq!(index_context(&others[0]), [!0]);
    }
}
