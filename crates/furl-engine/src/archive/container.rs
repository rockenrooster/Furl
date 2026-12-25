//! The outside of an archive file: header, position of the index, encryption.
//!
//! ```text
//!   0  signature "FURL" 1A 0D 0A, format version
//!   8  flags: 1 = encrypted
//!  12  rounds of the password function
//!  16  position of the index     24  its size     32  its checksum
//!  40  salt (16 bytes)
//!  56  checksum of the 56 bytes before
//!  64  payload of the groups, then the index: size of its first half (4 bytes), then both halves, each packed
//! ```
//!
//! All positions count from the signature: an archive that unpacks itself lies behind a program, see `program.rs`.
use std::path::Path;

use super::crypto::Cipher;
use super::decode::{unpack_parts, unpack_small};
use super::index::{FIRST_VERSION, Group, Index, WITH_REMAKES};
use super::io::File;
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
    pub rounds: u32,
    pub index_at: u64,
    pub index_size: u64,
    pub index_check: u64,
    pub salt: [u8; Cipher::SALT],
}
impl Default for Header {
    fn default() -> Self {
        Self {
            version: FIRST_VERSION,
            encrypted: false,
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
        h[8..12].copy_from_slice(&u32::from(self.encrypted).to_le_bytes());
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
        if !(FIRST_VERSION..=WITH_REMAKES).contains(&h[7]) {
            return Err(error(Errc::UnsupportedVersion, path));
        }
        let u32_at = |i: usize| u32::from_le_bytes(h[i..i + 4].try_into().unwrap());
        let u64_at = |i: usize| u64::from_le_bytes(h[i..i + 8].try_into().unwrap());
        if u64_at(56) != hash_leaf(&h[..56], 0) {
            return Err(corrupt(path));
        }
        let flags = u32_at(8);
        if flags > 1 {
            return Err(error(Errc::UnsupportedVersion, path));
        }
        let header = Self {
            version: h[7],
            encrypted: flags & 1 != 0,
            rounds: u32_at(12),
            index_at: u64_at(16),
            index_size: u64_at(24),
            index_check: u64_at(32),
            salt: h[40..56].try_into().unwrap(),
        };
        if header.encrypted && (header.rounds == 0 || header.rounds > MOST_ROUNDS) {
            return Err(corrupt(path));
        }
        Ok(header)
    }
}

/// An archive file opened for reading.
pub struct Container {
    pub file: File,
    /// Where the archive begins in there.
    pub start: u64,
    pub header: Header,
    pub file_size: u64,
    pub cipher: Option<Cipher>,
    pub index: Index,
}
impl Container {
    pub fn open(path: &Path, password: &str, stop: &StopToken) -> Res<Self> {
        let file = File::open(path)?;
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
        let header = Header::unpack(&head[..got], path)?;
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
            cipher = Some(Cipher::new(password, &header.salt, header.rounds)?);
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
            let index = Index::parse(&unpack(groups)?, &unpack(items)?, at, packed_items, header.version)?;
            let encrypted = cipher.is_some();
            let mut end = HEADER_SIZE as u64;
            for g in &index.groups {
                if g.at < end {
                    return None;
                }
                let size = g.size.checked_add(overhead(g.blocks.len(), encrypted))?;
                let next = g.at.checked_add(size)?;
                if next > at {
                    return None;
                }
                end = next;
            }
            Some(index)
        };
        let Some(index) = parse() else { return Err(corrupt(path)) };
        Ok(Self { file, start, header, file_size, cipher, index })
    }
    /// Reads and, if needed, decrypts the payload of a block.
    pub fn read(&self, group: &Group, block: usize) -> Res<Buffer<u8>> {
        let plain_size = group.blocks[block].size as usize;
        let size = plain_size + if self.cipher.is_some() { Cipher::OVERHEAD } else { 0 };
        let mut stored = Buffer::<u8>::with_size(size);
        let at = stored_at(group, block, self.cipher.is_some());
        if self.file.read(self.start + at, &mut stored, true)? != size {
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
}

// Encrypted payloads are longer than the block says; blocks lie one behind the other.
const fn overhead(blocks: usize, encrypted: bool) -> u64 {
    if encrypted { (blocks * Cipher::OVERHEAD) as u64 } else { 0 }
}
pub fn stored_size(g: &Group, encrypted: bool) -> u64 {
    g.size + overhead(g.blocks.len(), encrypted)
}
pub fn stored_at(g: &Group, block: usize, encrypted: bool) -> u64 {
    g.at + g.blocks[block].at + overhead(block, encrypted)
}
/// Ties encrypted data to its place in the stream, so blocks cannot be swapped.
pub const fn cipher_context(group_start: u64, block: usize) -> u64 {
    group_start.wrapping_mul(65537).wrapping_add(block as u64)
}
pub const INDEX_CONTEXT: u64 = !0;
