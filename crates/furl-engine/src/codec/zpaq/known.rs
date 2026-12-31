//! What the usual programs in ZPAQ archives do, without running them. That is many times as quick.
//!
//! A program is only known if every byte of it is the same as in archives of zpaq or zpaqfranz. Whatever is unusual about its data is left to the program itself: then `undo()` says so, and has put nothing out. So nobody can tell the
//! two ways apart by what comes out, not even with archives that somebody has made up.
use super::machine::Sink;
use crate::base::heap;
use crate::base::pool::cancel_point;
use crate::base::sha256::sha256;
use crate::base::{Buffer, Fault, Res, load, store};
use crate::codec::zstd;

/// A program that somebody has seen before. `exe`: it also puts back the targets of calls and jumps in programs for x86.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Known {
    /// LZ77 with codes of any number of bits. `low`: how many bits of a distance stand by themselves, which is so in blocks of more than 16 MB.
    Bits { low: u8, exe: bool },
    /// LZ77 with whole bytes. `least`: how long the shortest copy is.
    Bytes { least: u8, exe: bool },
    /// Undoes a block sort. `small`: a program for up to 16 MB.
    Sort { small: bool, exe: bool },
    /// Only that.
    Exe,
    /// Zstandard, from zpaqfranz.
    Zstandard,
}
/// By the first half of their SHA-256.
static PROGRAMS: [(u128, Known); 22] = {
    const fn bits(low: u8, exe: bool) -> Known {
        Known::Bits { low, exe }
    }
    [
        (0x8ddc_40fe_951a_0545_c0c5_9962_2879_9498, bits(0, false)),
        (0x5a5c_56a3_e3d3_234d_c370_2696_de60_74ec, bits(1, false)),
        (0x51dc_0114_a542_108e_9d60_ffdf_6cdd_885f, bits(2, false)),
        (0x9372_32b6_d200_5c43_80ab_5da1_7d42_dfd4, bits(3, false)),
        (0x4e6d_0240_de98_4896_ae82_d7e7_a3ba_4179, bits(4, false)),
        (0x12aa_4c3c_4148_b903_8beb_ba1f_1bbf_5d55, bits(5, false)),
        (0xe562_2b1b_b9dd_ae63_7a61_661b_8090_ce07, bits(6, false)),
        (0x0b9c_5542_b6e3_dcf9_d71c_3331_a98b_e910, bits(7, false)),
        (0xfa50_1347_3a96_8a02_7300_a73a_a100_4d54, bits(0, true)),
        (0xe486_7e39_e99a_f4b6_c598_8def_930b_a941, bits(1, true)),
        (0xa91f_7332_34bc_13a6_5bd4_58e7_8c50_2c93, bits(2, true)),
        (0x8588_1102_3809_54ab_89a4_fad0_465e_adf2, bits(3, true)),
        (0xb53a_783b_9825_31e4_eb2f_c872_0315_e365, bits(4, true)),
        (0xbe7c_1b12_c975_3c2e_e630_5fdf_70bb_4c9d, bits(5, true)),
        (0xef70_3d81_5f92_20e4_5c3c_06eb_965b_e45c, bits(6, true)),
        (0x671e_1e4d_4e38_1a21_919d_dff6_c0ca_5255, bits(7, true)),
        (0x28e0_3bbd_5de7_7827_dba3_d4fd_69f7_499f, Known::Sort { small: true, exe: false }),
        (0x5202_6261_97e0_0ac5_a0ad_5afd_c961_d62c, Known::Sort { small: false, exe: false }),
        (0x0e44_2e09_78ae_04a5_673b_9d5f_ea98_09a4, Known::Sort { small: true, exe: true }),
        (0x1ba5_0092_a39b_c0b3_dfbe_d76c_24fe_ea5c, Known::Sort { small: false, exe: true }),
        (0x8ef5_6dd4_ad62_c8a7_12bb_8958_bf3c_81c7, Known::Exe),
        (0x5121_d816_92f7_e072_694d_0286_0038_6337, Known::Zstandard),
    ]
};
/// These two have the length of the shortest copy at this place. Their digests are those with a 0 there.
static WITH_A_LENGTH: [(usize, usize, u128, bool); 2] = [
    (108, 41, 0xbfde_17e7_7f1e_d0c3_532e_dd26_bffa_5444, false),
    (165, 100, 0x941a_4b3f_ebef_41e2_a3f8_2c02_13ae_3a80, true),
];
fn digest(code: &[u8]) -> u128 {
    u128::from_be_bytes(*sha256(code).first_chunk().unwrap())
}

/// The largest memory that a program may count on here. With more of it, it has to do its work itself.
const MOST_ROOM: u8 = 31;
impl Known {
    /// `h` and `m`: how large its memories are, as powers of two.
    pub fn of(code: &[u8], h: u8, m: u8) -> Option<Self> {
        for (length, place, sum, exe) in WITH_A_LENGTH {
            if code.len() == length {
                let mut code = heap::copy_of(code);
                let least = core::mem::take(&mut code[place]);
                return (digest(&code) == sum && least != 0 && m <= MOST_ROOM).then_some(Self::Bytes { least, exe });
            }
        }
        // the longest of them, so that nobody has to go through all others
        if !(80..=5481).contains(&code.len()) {
            return None;
        }
        let sum = digest(code);
        let known = PROGRAMS.iter().find(|x| x.0 == sum)?.1;
        let fits = match known {
            Self::Sort { small, .. } => h >= m && m <= if small { 24 } else { MOST_ROOM },
            Self::Zstandard => h >= 19 && m <= MOST_ROOM,
            // it counts on a memory with a single byte, which every address leads to
            Self::Exe => m == 0,
            _ => m <= MOST_ROOM,
        };
        fits.then_some(known)
    }
    /// How much input makes sense for such a memory. With more than that the program has to run.
    pub fn most(self, m: u8) -> u64 {
        match self {
            Self::Exe => 256 << 20,
            // what does not get smaller takes a little more
            _ => (1u64 << m) + (1 << m >> 4) + 1024,
        }
    }
    /// Does all of its work. False if the program has to: then nothing has been put out. `expected`: how much the archive says that comes out. The program has more memory than that, as much as for the largest blocks, and if the number is wrong it is asked for.
    pub fn undo(self, data: &mut [u8], m: u8, expected: Option<u64>, sink: Sink) -> Res<bool> {
        let room = 1usize << m;
        let less = expected.and_then(|n| usize::try_from(n).ok()).filter(|&n| n < room);
        let mut out = Buffer::new();
        let mut unpack = |data: &[u8], how: &dyn Fn(&[u8], &mut Buffer<u8>) -> Option<usize>| {
            less.into_iter().chain([room]).find_map(|room| {
                out = Buffer::with_size(room);
                how(data, &mut out)
            })
        };
        let (done, exe) = match self {
            Self::Exe => {
                undo_exe(data);
                sink(data)?;
                return Ok(true);
            }
            Self::Bits { low, exe } => (unpack(data, &|data, out| bits(data, low.into(), out)), exe),
            Self::Bytes { least, exe } => (unpack(data, &|data, out| bytes(data, least.into(), out)), exe),
            Self::Zstandard => (unpack(data, &zstd::unpack), false),
            Self::Sort { exe, .. } => {
                // the program counts letters at the end of its memory
                if data.len() + 256 > room {
                    return Ok(false);
                }
                (sort(data, &mut out)?, exe)
            }
        };
        let Some(n) = done else { return Ok(false) };
        if exe {
            undo_exe(&mut out[..n]);
        }
        if n != 0 {
            sink(&out[..n])?;
        }
        Ok(true)
    }
}

/// The targets of calls and jumps count from the beginning of the block instead of from where they stand, so that the same target is the same number.
fn undo_exe(data: &mut [u8]) {
    let mut i = 0;
    while i + 4 < data.len() {
        if data[i] & 0xfe == 0xe8 && data[i + 4].wrapping_add(1) & 0xfe == 0 {
            let there = u32::from_le_bytes([data[i + 1], data[i + 2], data[i + 3], 0]);
            data[i + 1..i + 4].copy_from_slice(&there.wrapping_sub(i as u32).to_le_bytes()[..3]);
        }
        i += 1;
    }
}

/// So many bytes are made before somebody asks whether the job goes on.
const PATIENCE: usize = 4 << 20;
/// Copies something that came before. None if it lies in front of the beginning or if there is no room.
#[inline(always)]
fn copy(out: &mut Buffer<u8>, at: &mut usize, distance: usize, n: usize) -> Option<()> {
    if distance == 0 || distance > *at || n > out.len() - *at {
        return None;
    }
    unsafe {
        let to = out.as_mut_ptr().add(*at);
        if distance >= 8 {
            // up to 7 more than wanted, and SLACK are allowed
            let mut i = 0;
            while i < n {
                store::<u64>(to.add(i), load(to.sub(distance).add(i)));
                i += 8;
            }
        } else {
            for i in 0..n {
                *to.add(i) = *to.add(i).sub(distance);
            }
        }
    }
    *at += n;
    Some(())
}

/// Bits from the lowest of the first byte on.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    now: u64,
    there: u32,
}
impl Bits<'_> {
    /// Sees to it that there are at least 56, or all that are left.
    #[inline(always)]
    fn fill(&mut self) {
        if let Some(eight) = self.data.get(self.at..self.at + 8) {
            self.now |= u64::from_le_bytes(eight.try_into().unwrap()) << self.there;
            self.at += (63 - self.there as usize) / 8;
            self.there |= 56;
        } else {
            while self.there <= 56 && self.at < self.data.len() {
                self.now |= u64::from(self.data[self.at]) << self.there;
                self.there += 8;
                self.at += 1;
            }
        }
    }
    /// At most 56 after `fill()`. None if there are not so many any more.
    #[inline(always)]
    fn take(&mut self, n: u32) -> Option<u32> {
        let x = self.now & ((1 << n) - 1);
        self.there = self.there.checked_sub(n)?;
        self.now >>= n;
        Some(x as u32)
    }
}
/// `mm mmm n ll r q`: a copy of `4 * n + ll` bytes, or `00 n` and so many bytes. A code that is not complete at the end means nothing: the program would still wait for the rest.
fn bits(data: &[u8], low: u32, out: &mut Buffer<u8>) -> Option<usize> {
    let mut bits = Bits { data, at: 0, now: 0, there: 0 };
    let (mut at, mut look) = (0, PATIENCE);
    // The program can run into numbers that it takes for others. Nobody has such lengths.
    let grown = |length: u32, by: u32, bits: u32| (length < 1 << 28).then_some((length << by) + bits);
    let mut code = || -> Option<Option<()>> {
        macro_rules! take {
            ($n:expr) => {
                match bits.take($n) {
                    Some(x) => x,
                    None => return Some(None),
                }
            };
        }
        loop {
            if at >= look {
                cancel_point();
                look = at + PATIENCE;
            }
            bits.fill();
            let kind = take!(2);
            let mut length = 1;
            if kind == 0 {
                while take!(1) == 1 {
                    length = grown(length, 1, take!(1))?;
                    bits.fill();
                }
                // Those that have been looked at already come first.
                let mut left = length as usize;
                bits.fill();
                while left != 0 && bits.there >= 8 {
                    let byte = take!(8);
                    *out.get_mut(at)? = byte as u8;
                    at += 1;
                    left -= 1;
                    if bits.there < 8 {
                        if left >= 16 {
                            // the rest lies there as it is, but not at the border of a byte
                            let whole = left.min((data.len() - bits.at).saturating_sub(8));
                            let to = out.get_mut(at..at + whole)?;
                            let shift = bits.there;
                            let mut last = bits.now;
                            for (to, &b) in to.iter_mut().zip(&data[bits.at..]) {
                                last |= u64::from(b) << shift;
                                *to = last as u8;
                                last >>= 8;
                            }
                            bits.now = last;
                            bits.at += whole;
                            at += whole;
                            left -= whole;
                        }
                        bits.fill();
                    }
                }
                if left != 0 {
                    return Some(None);
                }
            } else {
                let more = (kind - 1) * 8 + take!(3);
                loop {
                    if take!(1) == 1 {
                        length = grown(length, 1, take!(1))?;
                    } else {
                        length = grown(length, 2, take!(2))?;
                        break;
                    }
                    bits.fill();
                }
                bits.fill();
                let last = take!(low);
                let distance = ((1 << more | take!(more)) << low) + last - ((1 << low) - 1);
                copy(out, &mut at, distance as usize, length as usize)?;
            }
        }
    };
    code()?;
    Some(at)
}

/// `00xxxxxx`: so many bytes and one more. `yyxxxxxx`: a copy of so many and `least`, and `y + 1` bytes say from how far before.
fn bytes(data: &[u8], least: usize, out: &mut Buffer<u8>) -> Option<usize> {
    let (mut at, mut from, mut look) = (0, 0, PATIENCE);
    while let Some(&code) = data.get(from) {
        if at >= look {
            cancel_point();
            look = at + PATIENCE;
        }
        from += 1;
        let (kind, n) = (usize::from(code >> 6), usize::from(code & 63));
        if kind == 0 {
            // what is there of them has been put out before the program sees that something is missing
            let some = &data[from..data.len().min(from + n + 1)];
            out.get_mut(at..at + some.len())?.copy_from_slice(some);
            at += some.len();
            from += some.len();
        } else {
            let Some(bytes) = data.get(from..from + kind + 1) else { break };
            let distance = bytes.iter().fold(0, |x, &b| x << 8 | usize::from(b)) + 1;
            copy(out, &mut at, distance, n + least)?;
            from += bytes.len();
        }
    }
    Some(at)
}

/// The last letters of all rotations in their order, with a byte that means nothing where the end is, and behind them where that is.
fn sort(data: &[u8], out: &mut Buffer<u8>) -> Res<Option<usize>> {
    let Some((data, end)) = data.split_last_chunk::<4>() else { return Ok(None) };
    let end = u32::from_le_bytes(*end) as usize;
    if end >= data.len() {
        return Ok(None);
    }
    let mut counts = [0u32; 256];
    data.iter().for_each(|&b| counts[usize::from(b)] += 1);
    // The end comes first of all. The byte in its place is a 255 and counts as the last one of these, where nobody looks.
    let mut sum = 1;
    let mut place = counts.map(|n| {
        sum += n;
        sum - n
    });
    if data[end] != 255 {
        return Ok(None);
    }
    // where each letter leads, and the letter itself
    let is_small = data.len() <= 1 << 24;
    let mut next = Buffer::<u32>::with_size(data.len());
    next[0] = 0;
    for (i, &b) in data.iter().enumerate() {
        if i % PATIENCE == 0 {
            cancel_point();
        }
        if i != end {
            let to = &mut place[usize::from(b)];
            next[*to as usize] = i as u32;
            *to += 1;
        }
    }
    if is_small {
        for (next, &b) in next.iter_mut().zip(data) {
            *next = *next << 8 | u32::from(b);
        }
    }
    let mut at = end;
    out.resize(data.len());
    let mut n = 0;
    while at != 0 {
        if n % PATIENCE == 0 {
            cancel_point();
        }
        // After as many steps as there are letters this would go round and round for ever.
        if n == data.len() {
            return Err(Fault::Damaged);
        }
        out[n] = if is_small {
            at = (next[at] >> 8) as usize;
            next[at] as u8
        } else {
            at = next[at] as usize;
            data[at]
        };
        n += 1;
    }
    Ok(Some(n))
}
