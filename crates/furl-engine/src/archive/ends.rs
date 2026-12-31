//! Whether an archive ends before it should, going by what it says itself. That is what interrupted downloads and copies look like. Nobody can repair them, the rest has to be fetched again. So people hear that, and not just that the
//! archive is damaged. Only asked when something is known to be wrong already, and what cannot be told for certain counts as no.
use std::path::Path;

use super::container::{HEADER_SIZE, Header, SIGNATURE, has_room_for_index};
use super::io::File;
use super::ledger::Ledger;
use super::other::{ends_with_another_zip, gzip_ends_early, skipped_in_front};
use super::tar;
use crate::StopToken;
use crate::base::heap;
use crate::base::pool::attempt;
use crate::base::{Fault, Res};

/// Such a file has to be unpacked once more to find that out, and nobody waits for that if it is larger.
const MOST_GZIP: u64 = 256 << 20;
/// What to say then, behind the sentence that says what is wrong.
pub const END_IS_MISSING: &str = "The end of the archive is missing. Download or copy it again.";

pub fn ends_early(path: &Path, stop: &StopToken) -> bool {
    let look = || {
        let file = File::open(path)?;
        let a = Look { size: file.size()?, file, stop };
        a.ends_early()
    };
    attempt(look).unwrap_or(false)
}

struct Look<'a> {
    file: File,
    size: u64,
    stop: &'a StopToken,
}
impl Look<'_> {
    /// None if the file ends before that.
    fn bytes<const N: usize>(&self, at: u64) -> Res<Option<[u8; N]>> {
        if self.stop.stopped() {
            return Err(Fault::Cancelled);
        }
        let mut b = [0; N];
        Ok((self.file.read_at(at, &mut b)? == N).then_some(b))
    }
    fn number(&self, at: u64) -> Res<Option<u32>> {
        Ok(self.bytes(at)?.map(u32::from_le_bytes))
    }
    fn ends_early(&self) -> Res<bool> {
        let mut head = [0; 512];
        let there = self.file.read_at(0, &mut head)?;
        let head = &head[..there];
        let begins = |with: &[u8]| head.starts_with(with);
        match () {
            () if begins(&SIGNATURE) => self.own(),
            () if begins(b"PK\x03\x04") => self.zip(),
            () if begins(b"7z\xbc\xaf\x27\x1c") => self.seven_zip(),
            () if begins(b"\xfd7zXZ\0") => self.xz(),
            () if begins(b"BZh") => self.bzip2(),
            () if begins(b"\x1f\x8b") => Ok(self.size <= MOST_GZIP && gzip_ends_early(self.file.path(), self.stop)?),
            () if tar::begins(head) => self.tar(),
            () => {
                let at = skipped_in_front(|at, to| Ok(self.file.read_at(at, to)?))?;
                match self.number(at)? {
                    Some(0xfd2f_b528) => self.zstandard(at),
                    Some(0x184d_2204) => self.lz4(at),
                    _ => Ok(false),
                }
            }
        }
    }
    fn own(&self) -> Res<bool> {
        let Some(head) = self.bytes::<HEADER_SIZE>(0)? else { return Ok(true) };
        let header = Header::unpack(&head, self.file.path())?;
        if header.keeps_versions {
            Ledger::ends_early(&self.file, &header)
        } else {
            Ok(!has_room_for_index(&header, self.size))
        }
    }
    /// What a ZIP file ends with says where everything else is. Without it, there is only what comes before. If a ZIP file lies in there as the last thing that is left, that has an end of its own.
    fn zip(&self) -> Res<bool> {
        const END: usize = 22;
        const MOST: u64 = END as u64 + 0xffff;
        if ends_with_another_zip(&self.file) {
            return Ok(true);
        }
        let from = self.size.saturating_sub(MOST);
        let mut tail = heap::filled(0, (self.size - from) as usize);
        self.file.read_at(from, &mut tail)?;
        // the last two bytes say how long the comment behind it is
        let is_whole = |at: usize| {
            let end = &tail[at..at + END];
            end.starts_with(b"PK\x05\x06")
                && at + END + usize::from(u16::from_le_bytes([end[20], end[21]])) <= tail.len()
        };
        Ok(!(0..(tail.len() + 1).saturating_sub(END)).any(is_whole))
    }
    fn seven_zip(&self) -> Res<bool> {
        let Some(head) = self.bytes::<32>(0)? else { return Ok(true) };
        let number = |i: usize| u64::from_le_bytes(head[i..i + 8].try_into().unwrap());
        let end = number(12).saturating_add(number(20)).saturating_add(32);
        // Not if this number is wrong itself. No archive is a thousand times as large as what there is of it.
        Ok(end > self.size && end / 1000 <= self.size)
    }
    /// The last two bytes are always the same, with zeros behind them if somebody has put some there. One cut in 65,536 has them by chance, so the two in front of them count as well: a zero, and which checksum it has.
    fn xz(&self) -> Res<bool> {
        let from = self.size.saturating_sub(4096);
        let mut tail = heap::filled(0, (self.size - from) as usize);
        self.file.read_at(from, &mut tail)?;
        let end = tail.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
        Ok(!matches!(tail[..end], [.., 0, 0..=15, b'Y', b'Z']))
    }
    fn tar(&self) -> Res<bool> {
        let mut at = 0u64;
        while let Some(head) = self.bytes::<{ tar::BLOCK }>(at)? {
            let Some(size) = tar::size_of_member(&head) else { return Ok(false) }; // its end, or damage
            let end = at.saturating_add(tar::BLOCK as u64).saturating_add(size);
            if end > self.size {
                return Ok(true);
            }
            at = end.next_multiple_of(tar::BLOCK as u64);
        }
        // Many programs leave out what says that this is the end. So only a part of a header makes it certain.
        Ok(at < self.size)
    }
    /// The last block is followed by a mark, 48 bits that can begin at any bit, and by a checksum of 32.
    fn bzip2(&self) -> Res<bool> {
        let Some(from) = self.size.checked_sub(12) else { return Ok(true) };
        let Some(tail) = self.bytes::<12>(from)? else { return Ok(false) };
        let all = tail.iter().fold(0u128, |all, b| all << 8 | u128::from(*b));
        Ok(!(0..8).any(|behind| all >> (behind + 32) & 0xffff_ffff_ffff == 0x1772_4538_5090))
    }
    /// Frames of blocks, each of which says how long it is.
    fn zstandard(&self, mut at: u64) -> Res<bool> {
        while at < self.size {
            at += skipped_in_front(|from, to| Ok(self.file.read_at(at + from, to)?))?;
            if at >= self.size {
                break;
            }
            let Some([a, b, c, d, how]) = self.bytes(at)? else { return Ok(true) };
            if [a, b, c, d] != [0x28, 0xb5, 0x2f, 0xfd] {
                return Ok(false);
            }
            let (is_single, checks) = (how >> 5 & 1 != 0, how >> 2 & 1 != 0);
            let dictionary = [0, 1, 2, 4][usize::from(how & 3)];
            let content = [u64::from(is_single), 2, 4, 8][usize::from(how >> 6)];
            at += 5 + u64::from(!is_single) + dictionary + content;
            loop {
                let Some([a, b, c]) = self.bytes(at)? else { return Ok(true) };
                let block = u32::from_le_bytes([a, b, c, 0]);
                let (is_last, kind, size) = (block & 1 != 0, block >> 1 & 3, u64::from(block >> 3));
                if kind == 3 {
                    return Ok(false);
                }
                at += 3 + if kind == 1 { 1 } else { size };
                if is_last {
                    break;
                }
            }
            at += if checks { 4 } else { 0 };
        }
        Ok(at > self.size)
    }
    fn lz4(&self, mut at: u64) -> Res<bool> {
        while at < self.size {
            at += skipped_in_front(|from, to| Ok(self.file.read_at(at + from, to)?))?;
            if at >= self.size {
                break;
            }
            let Some([a, b, c, d, how]) = self.bytes(at)? else { return Ok(true) };
            if u32::from_le_bytes([a, b, c, d]) != 0x184d_2204 {
                return Ok(false);
            }
            let has = |bit: u8| u64::from(how & bit != 0);
            at += 7 + 8 * has(8) + 4 * has(1);
            loop {
                let Some(size) = self.number(at)? else { return Ok(true) };
                at += 4;
                if size == 0 {
                    break;
                }
                at += u64::from(size & 0x7fff_ffff) + 4 * has(16);
            }
            at += 4 * has(4);
        }
        Ok(at > self.size)
    }
}
