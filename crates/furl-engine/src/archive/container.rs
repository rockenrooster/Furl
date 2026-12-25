//! The outside of an archive file: header, position of the index, encryption.
//!
//! ```text
//!   0  signature "FURL" 1A 0D 0A, format version
//!   8  flags: 1 = encrypted, 2 = keeps versions, see `ledger.rs`: then there is something else behind the header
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

use super::crypto::Cipher;
use super::decode::{unpack_parts, unpack_small};
use super::index::{FIRST_VERSION, Group, Index, Item, LATEST_VERSION};
use super::io::{File, IN_USE, error_of};
use super::ledger::{Book, VERSIONS, is_book, pieces_of};
use super::program::archive_behind;
use crate::base::hash::hash_leaf;
use crate::base::{Buffer, Fault, Res};
use crate::{Errc, Error, StopToken};

pub const HEADER_SIZE: usize = 64;
/// PBKDF2-HMAC-SHA512
const PASSWORD_ROUNDS: u32 = 210_000;
/// A few seconds, which nobody can cancel.
const MOST_ROUNDS: u32 = 10_000_000;
pub const SIGNATURE: [u8; 7] = *b"FURL\x1a\x0d\x0a";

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
            rounds: PASSWORD_ROUNDS,
            index_at: 0,
            index_size: 0,
            index_check: 0,
            salt: [0; Cipher::SALT],
        }
    }
}
impl Header {
    pub fn pack(&self) -> [u8; HEADER_SIZE] {
        let mut h = [0; HEADER_SIZE];
        h[..7].copy_from_slice(&SIGNATURE);
        h[7] = self.version;
        h[8..12].copy_from_slice(&(u32::from(self.encrypted) | u32::from(self.keeps_versions) << 1).to_le_bytes());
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
        let flags = u32_at(8);
        if flags > if h[7] < LATEST_VERSION { 1 } else { 3 } {
            return Err(error(Errc::UnsupportedVersion, path));
        }
        let header = Self {
            version: h[7],
            encrypted: flags & 1 != 0,
            keeps_versions: flags & 2 != 0,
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
}

/// How to read an archive that keeps versions. Whoever opens one says so, because then programs that never have to do with one do not
/// have all of that inside: those in front of self-extracting archives.
pub struct Versions {
    /// `Container::open_book`
    pub open: fn(&mut Container, Option<u32>) -> Res,
    /// `Container::all_files`
    pub all_files: fn(&Container) -> Res<Vec<Item>>,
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
}
impl Container {
    pub fn open(path: &Path, password: &str, stop: &StopToken) -> Res<Self> {
        Self::of(File::open(path)?, password, None, Some(&VERSIONS), stop)
    }
    /// `which`: a version, if it keeps several. The latest one if there is no number.
    pub fn of(
        file: File, password: &str, which: Option<u32>, versions: Option<&'static Versions>, stop: &StopToken,
    ) -> Res<Self> {
        let file = Arc::new(file);
        let path = file.path();
        let file_size = file.size()?;
        let mut head = [0; HEADER_SIZE];
        let mut got = file.read_at(0, &mut head)?;
        let mut start = 0;
        if head.starts_with(b"MZ")
            && let Some(behind) = archive_behind(&file)?.filter(|b| b.own)
        {
            start = behind.start;
            got = file.read_at(start, &mut head)?;
        }
        let mut header = Header::unpack(&head[..got], path)?;
        if header.keeps_versions {
            if !file.held() {
                return Err(error_of(IN_USE[0], path).into());
            }
            // somebody may have moved things until now
            got = file.read_at(start, &mut head)?;
            header = Header::unpack(&head[..got], path)?;
        }
        let (at, size) = (header.index_at, header.index_size);
        let there = file_size.saturating_sub(start);
        if at < HEADER_SIZE as u64 || at > there || size > there - at || size > 1 << 31 {
            return Err(corrupt(path));
        }
        let mut cipher = None;
        if header.encrypted {
            if password.is_empty() {
                return Err(error(Errc::PasswordRequired, path));
            }
            cipher = Some(Arc::new(Cipher::new(password, &header.salt, header.rounds)?));
        }
        if header.keeps_versions {
            let Some(how) = versions else {
                let detail = "This archive keeps versions. It takes Furl itself to open it.";
                return Err(Error::new(Errc::Unsupported, detail, path).into());
            };
            let index = Index::default();
            let mut c = Self { start, header, file_size, cipher, index, book: None, versions, file: file.clone() };
            (how.open)(&mut c, which)?;
            return Ok(c);
        }
        if let Some(n) = which {
            let detail = format!("There is no version {n}: this archive does not keep any.");
            return Err(Error::new(Errc::InvalidArgument, detail, path).into());
        }
        // the checksum covers the stored bytes, so damage and a wrong password can be told apart
        let mut packed = Buffer::<u8>::with_size(size as usize);
        let n = file.read_at(start + at, &mut packed)?;
        if n != packed.len() || hash_leaf(&packed, 0) != header.index_check {
            return Err(corrupt(path));
        }
        if let Some(cipher) = &cipher {
            let Some(plain_size) = n.checked_sub(Cipher::OVERHEAD) else { return Err(corrupt(path)) };
            let mut plain = Buffer::<u8>::with_size(plain_size);
            if !cipher.open(&packed, INDEX_CONTEXT, &mut plain) {
                return Err(error(Errc::WrongPassword, path));
            }
            packed = plain;
        }
        if stop.stopped() {
            return Err(Fault::Cancelled);
        }
        let parse = || {
            let (first, rest) = packed.split_first_chunk::<4>()?;
            let (groups, items) = rest.split_at_checked(u32::from_le_bytes(*first) as usize)?;
            let packed_items = items.len() as u64;
            let unpack = if header.version == FIRST_VERSION { unpack_small } else { unpack_parts };
            Index::parse(&unpack(groups)?, &unpack(items)?, at, packed_items, header.version)
        };
        let Some(index) = parse() else { return Err(corrupt(path)) };
        Ok(Self { start, header, file_size, cipher, index, book: None, versions, file: file.clone() })
    }
    /// Nothing but groups, whose payloads nobody asks for.
    #[cfg(test)]
    pub fn for_tests(groups: Vec<Group>) -> Self {
        let file = Arc::new(File::open(&std::env::current_exe().unwrap()).unwrap());
        let index = Index { groups, ..Default::default() };
        let (header, versions) = (Header::default(), None);
        Self { file, start: 0, header, file_size: 0, cipher: None, index, book: None, versions }
    }
    /// Reads and, if needed, decrypts the payload of a block.
    pub fn read(&self, group: &Group, block: usize) -> Res<Buffer<u8>> {
        let plain_size = group.blocks[block].size as usize;
        let size = plain_size + if self.cipher.is_some() { Cipher::OVERHEAD } else { 0 };
        let mut stored = Buffer::<u8>::with_size(size);
        if !self.read_payload(group, stored_from(group, block, self.cipher.is_some()), &mut stored)? {
            return Err(corrupt(self.file.path()));
        }
        if let Some(cipher) = &self.cipher {
            let mut plain = Buffer::<u8>::with_size(plain_size);
            if !cipher.open(&stored, cipher_context(group.start, block), &mut plain) {
                return Err(corrupt(self.file.path()));
            }
            stored = plain;
        }
        stored.clear_slack();
        Ok(stored)
    }
    /// Bytes of a group's payload as they are stored, from one of them on. False if not all of them are there.
    pub fn read_payload(&self, g: &Group, from: u64, to: &mut [u8]) -> Res<bool> {
        if g.cuts.is_empty() {
            return Ok(self.file.read(self.start + g.at + from, to, true)? == to.len());
        }
        let mut done = 0;
        for p in pieces_of(g, self.cipher.is_some()) {
            let skip = (from + done as u64).saturating_sub(p.from);
            if skip >= p.size || done == to.len() {
                continue;
            }
            let n = (to.len() - done).min((p.size - skip) as usize);
            if self.file.read(self.start + p.at + skip, &mut to[done..done + n], true)? != n {
                return Ok(false);
            }
            done += n;
        }
        Ok(done == to.len())
    }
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
/// Ties encrypted data to its place in the stream, so blocks cannot be swapped.
pub const fn cipher_context(group_start: u64, block: usize) -> u64 {
    group_start.wrapping_mul(65537).wrapping_add(block as u64)
}
pub const INDEX_CONTEXT: u64 = !0;
