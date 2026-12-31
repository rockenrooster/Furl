//! Password protection. The ciphers themselves are those of the system.
use std::collections::HashMap;
use std::sync::Mutex;

use crate::base::heap::RoomyTable;
use crate::base::pool::lock;
use crate::base::sha256::{self, sha256};
use crate::base::system::crypto::{Cbc, Ecb, Gcm, Sha256, stretch};
use crate::base::{Buffer, Res};

pub use crate::base::system::crypto::random;

/// Overwrites a secret before its memory goes to somebody else.
fn wipe(secret: &mut [u8]) {
    for b in secret {
        unsafe { core::ptr::write_volatile(b, 0) };
    }
}

/// Keys that have been made already, by password, salt and rounds. Only tests keep them: they open the same few archives thousands of times, and every key takes a while on purpose.
static KEYS: Mutex<Option<HashMap<(String, Vec<u8>, u32), [u8; 32]>>> = Mutex::new(None);
/// For tests, see `KEYS`.
pub fn remember_keys() {
    lock(&KEYS).get_or_insert_default();
}
/// `make` writes the key, unless it is known.
fn make_key(
    password: &str, salt: &[u8], rounds: u32, key: &mut [u8; 32], make: impl FnOnce(&mut [u8; 32]) -> Res,
) -> Res {
    let of = || (password.to_string(), salt.to_vec(), rounds);
    if let Some(known) = lock(&KEYS).as_ref().and_then(|all| all.get(&of())) {
        *key = *known;
        return Ok(());
    }
    make(key)?;
    if let Some(all) = &mut *lock(&KEYS) {
        all.make_room();
        all.insert(of(), *key);
    }
    Ok(())
}

/// Of Furl's own archives: AES-256-GCM per block with a key stretched from the password.
pub struct Cipher(Gcm);
impl Cipher {
    const NONCE: usize = 12;
    const TAG: usize = 16;
    /// Nonce in front, tag behind.
    pub const OVERHEAD: usize = Self::NONCE + Self::TAG;
    pub const SALT: usize = 16;

    /// Slow on purpose (about a quarter of a second).
    pub fn new(password: &str, salt: &[u8; Self::SALT], rounds: u32) -> Res<Self> {
        let mut raw = [0; 32];
        let make = |key: &mut _| stretch(password.as_bytes(), salt, rounds, key);
        let key = make_key(password, salt, rounds, &mut raw, make).and_then(|()| Gcm::new(&raw));
        wipe(&mut raw);
        Ok(Self(key?))
    }
    fn bytes_of(context: &[u64]) -> Vec<u8> {
        context.iter().flat_map(|x| x.to_le_bytes()).collect()
    }
    /// `out` takes `OVERHEAD` bytes more than `data`. `context` is authenticated along with the data. No two of different length are ever the same.
    pub fn seal(&self, data: &[u8], context: &[u64], out: &mut [u8]) -> Res {
        assert_eq!(out.len(), data.len() + Self::OVERHEAD);
        let (nonce, rest) = out.split_first_chunk_mut::<{ Self::NONCE }>().unwrap();
        let (coded, tag) = rest.split_last_chunk_mut::<{ Self::TAG }>().unwrap();
        random(nonce)?;
        self.0.seal(nonce, &Self::bytes_of(context), data, coded, tag)
    }
    /// `out` takes `OVERHEAD` bytes less than `data`. False when the data was changed or the password is wrong.
    #[must_use]
    pub fn open(&self, data: &[u8], context: &[u64], out: &mut [u8]) -> bool {
        if data.len() < Self::OVERHEAD {
            return false;
        }
        assert_eq!(out.len(), data.len() - Self::OVERHEAD);
        let (nonce, rest) = data.split_first_chunk::<{ Self::NONCE }>().unwrap();
        let (coded, tag) = rest.split_last_chunk::<{ Self::TAG }>().unwrap();
        self.0.open(nonce, &Self::bytes_of(context), coded, out, tag)
    }
}

/// The encryption of 7z archives: AES-256 in CBC mode, with a key from 2^19 rounds of SHA-256.
pub struct SevenZipCipher {
    key: Cbc,
    vector: [u8; 16],
}
impl SevenZipCipher {
    /// As a power of two.
    pub const ROUNDS: u32 = 19;

    pub fn new(password: &str) -> Res<Self> {
        // the password in UTF-16 and a counter of eight bytes, again and again
        let mut one: Vec<u8> = password.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let letters = one.len();
        one.resize(letters + 8, 0);
        let step = one.len();
        let mut text = one.repeat(4096 / step + 1);
        wipe(&mut one);
        let mut raw = [0; 32];
        let digest = |key: &mut _| {
            let mut hash = Sha256::new()?;
            let mut round = 0u64;
            while round < 1 << Self::ROUNDS {
                let mut n = 0;
                for part in text.chunks_exact_mut(step) {
                    if round == 1 << Self::ROUNDS {
                        break;
                    }
                    part[letters..].copy_from_slice(&round.to_le_bytes());
                    round += 1;
                    n += step;
                }
                hash.add(&text[..n])?;
            }
            hash.finish(key)
        };
        let done = make_key(password, &[], Self::ROUNDS, &mut raw, digest);
        wipe(&mut text);
        let key = done.and_then(|()| Cbc::new(&raw));
        wipe(&mut raw);
        Ok(Self { key: key?, vector: [0; 16] })
    }
    /// Begins another stream with a new random vector, of which this is the beginning. The rest is zero.
    pub fn begin(&mut self) -> Res<[u8; 8]> {
        let mut start = [0; 8];
        random(&mut start)?;
        self.vector = [0; 16];
        self.vector[..8].copy_from_slice(&start);
        Ok(start)
    }
    /// Goes on with it. `data` must be a multiple of 16 bytes.
    pub fn encrypt(&mut self, data: &mut [u8]) -> Res {
        self.key.encrypt(&mut self.vector, data)
    }
}

/// The encryption of ZPAQ archives: AES-256 makes a stream of numbers out of the places in the file, with a key from scrypt. Nothing tells whether somebody has changed something.
pub struct ZpaqCipher {
    key: Ecb,
    salt: [u8; 8],
}
impl ZpaqCipher {
    /// Stands in front of the archive, and its places are counted along.
    pub const SALT: usize = 32;

    pub fn new(password: &str, salt: &[u8; Self::SALT]) -> Res<Self> {
        let mut raw = [0; 32];
        let make = |key: &mut _| {
            let mut secret = sha256(password.as_bytes());
            scrypt(&secret, salt, key);
            wipe(&mut secret);
            Ok(())
        };
        let key = make_key(password, salt, 0, &mut raw, make).and_then(|()| Ecb::new(&raw));
        wipe(&mut raw);
        Ok(Self { key: key?, salt: *salt.first_chunk().unwrap() })
    }
    /// Encrypts what stands from `at` on, or makes it readable again: both is the same.
    pub fn apply(&self, mut at: u64, mut data: &mut [u8]) -> Res {
        let mut blocks = [[0; 16]; 256];
        while !data.is_empty() {
            let skip = (at % 16) as usize;
            let n = data.len().min(blocks.as_flattened().len() - skip);
            let blocks = &mut blocks[..(skip + n).div_ceil(16)];
            for (block, number) in blocks.iter_mut().zip(at / 16..) {
                block[..8].copy_from_slice(&self.salt);
                block[8..].copy_from_slice(&number.to_be_bytes());
            }
            self.key.encrypt(blocks)?;
            let (now, later) = data.split_at_mut(n);
            now.iter_mut().zip(&blocks.as_flattened()[skip..]).for_each(|(a, b)| *a ^= b);
            (at, data) = (at + n as u64, later);
        }
        Ok(())
    }
}
/// RFC 7914 with N = 16384, r = 8 and p = 1, which takes 16 MB: whoever tries passwords needs that for each of them.
fn scrypt(password: &[u8; 32], salt: &[u8], key: &mut [u8; 32]) {
    const ROUNDS: usize = 1 << 14;
    /// Of 16 numbers.
    const BLOCKS: usize = 16;
    type Mixed = [[u32; 16]; BLOCKS];
    // PBKDF2 with HMAC-SHA-256 and a single round
    let derive = |salt: &[u8], out: &mut [u8]| {
        for (part, number) in out.chunks_mut(32).zip(1u32..) {
            let hash = |pad: u8, parts: &[&[u8]]| {
                let mut first = [pad; 64];
                first.iter_mut().zip(password).for_each(|(a, b)| *a ^= b);
                let mut all = sha256::Stream::new();
                all.add(&first);
                parts.iter().for_each(|x| all.add(x));
                all.finish()
            };
            let inner = hash(0x36, &[salt, &number.to_be_bytes()]);
            part.copy_from_slice(&hash(0x5c, &[&inner]));
        }
    };
    fn mix(x: &Mixed) -> Mixed {
        let (mut last, mut out) = (x[BLOCKS - 1], [[0; 16]; BLOCKS]);
        for (i, block) in x.iter().enumerate() {
            last.iter_mut().zip(block).for_each(|(a, b)| *a ^= b);
            last = salsa(last);
            out[i / 2 + i % 2 * (BLOCKS / 2)] = last;
        }
        out
    }
    let mut bytes = [0; 64 * BLOCKS];
    derive(salt, &mut bytes);
    let mut x: Mixed = [[0; 16]; BLOCKS];
    for (to, b) in x.as_flattened_mut().iter_mut().zip(bytes.as_chunks().0) {
        *to = u32::from_le_bytes(*b);
    }
    let mut all = Buffer::<[u32; 16 * BLOCKS]>::with_size(ROUNDS);
    for to in all.iter_mut() {
        to.copy_from_slice(x.as_flattened());
        x = mix(&x);
    }
    for _ in 0..ROUNDS {
        let from = &all[x[BLOCKS - 1][0] as usize % ROUNDS];
        x.as_flattened_mut().iter_mut().zip(from).for_each(|(a, b)| *a ^= b);
        x = mix(&x);
    }
    for (to, x) in bytes.as_chunks_mut().0.iter_mut().zip(x.as_flattened()) {
        *to = x.to_le_bytes();
    }
    derive(&bytes, key);
    wipe(&mut bytes);
}
/// Salsa20 with 8 rounds.
fn salsa(x: [u32; 16]) -> [u32; 16] {
    let mut y = x;
    for _ in 0..4 {
        for by_rows in [false, true] {
            for i in 0..4 {
                // each begins on the diagonal and goes down, or to the right
                let at = |k: usize| if by_rows { 4 * i + (i + k) % 4 } else { (5 * i + 4 * k) % 16 };
                let [a, b, c, d] = [at(0), at(1), at(2), at(3)];
                y[b] ^= y[a].wrapping_add(y[d]).rotate_left(7);
                y[c] ^= y[b].wrapping_add(y[a]).rotate_left(9);
                y[d] ^= y[c].wrapping_add(y[b]).rotate_left(13);
                y[a] ^= y[d].wrapping_add(y[c]).rotate_left(18);
            }
        }
    }
    core::array::from_fn(|i| x[i].wrapping_add(y[i]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(hex: &str) -> Vec<u8> {
        let hex: Vec<u8> = hex.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        hex.chunks(2).map(|b| u8::from_str_radix(core::str::from_utf8(b).unwrap(), 16).unwrap()).collect()
    }
    /// From RFC 7914, and the example at the end of the specification of ZPAQ.
    #[test]
    fn encryption_of_zpaq() {
        let x = bytes(
            "7e879a214f3ec9867ca940e641718f26 baee555b8c61c1b50df846116dcd3b1d
             ee24f319df9b3d8514121e4b5ac5aa32 76021d2909c74829edebc68db8b8c25e",
        );
        let numbers = |b: &[u8]| -> [u32; 16] {
            core::array::from_fn(|i| u32::from_le_bytes(b[4 * i..][..4].try_into().unwrap()))
        };
        let mixed = bytes(
            "a41f859c6608cc993b81cacb020cef05 044b2181a2fd337dfd7b1c6396682f29
             b4393168e3c9e6bcfe6bc5b7a06d96ba e424cc102c91745c24ad673dc7618f81",
        );
        assert_eq!(salsa(numbers(&x)), numbers(&mixed));

        let secret = bytes(
            "d37741c56aa0f9cf6411972e270e7aae 09b19e87efb882793e18a113e61df53f a14175c0b51b9bef1683a6bdc31d349e
             088427ee777fed95251ccf26a5",
        );
        let plain = bytes("7a505102010700000000000000000100 0000000000010000000000feff");
        let c = ZpaqCipher::new("abc", secret.first_chunk().unwrap()).unwrap();
        let mut all = secret.clone();
        c.apply(32, &mut all[32..]).unwrap();
        assert_eq!(all[32..], plain);
        // from any place on, and for more than one step
        let mut long = vec![0; 10_000];
        c.apply(0, &mut long).unwrap();
        for at in [0, 1, 15, 16, 4095, 4096, 5000] {
            let mut part = vec![0; 4200];
            c.apply(at as u64, &mut part).unwrap();
            assert!(part == long[at..at + 4200], "from {at} on");
        }
        let mut other = secret[32..].to_vec();
        ZpaqCipher::new("abd", secret.first_chunk().unwrap()).unwrap().apply(32, &mut other).unwrap();
        assert_ne!(other, plain);
    }

    #[test]
    fn sealed_data_opens() {
        let salt = *b"0123456789abcdef";
        let c = Cipher::new("Geheim ü", &salt, 1000).unwrap();
        let data: Vec<u8> = (0..1000u32).map(|i| (i * 7) as u8).collect();
        let mut sealed = vec![0; data.len() + Cipher::OVERHEAD];
        c.seal(&data, &[5], &mut sealed).unwrap();
        let mut out = vec![0; data.len()];
        assert!(c.open(&sealed, &[5], &mut out) && out == data);
        assert!(!c.open(&sealed, &[6], &mut out) && !c.open(&sealed, &[5, 0], &mut out));
        assert!(!Cipher::new("Geheim", &salt, 1000).unwrap().open(&sealed, &[5], &mut out));
        sealed[500] ^= 1;
        assert!(!c.open(&sealed, &[5], &mut out));
        assert!(!c.open(&sealed[..20], &[5], &mut []));
    }
}
