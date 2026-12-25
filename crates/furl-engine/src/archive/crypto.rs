//! Password protection. The ciphers themselves are those of the system.
use crate::base::Res;
use crate::base::system::crypto::{Cbc, Gcm, Sha256, stretch};

pub use crate::base::system::crypto::random;

/// Overwrites a secret before its memory goes to somebody else.
fn wipe(secret: &mut [u8]) {
    for b in secret {
        unsafe { core::ptr::write_volatile(b, 0) };
    }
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
        let key = stretch(password.as_bytes(), salt, rounds, &mut raw).and_then(|()| Gcm::new(&raw));
        wipe(&mut raw);
        Ok(Self(key?))
    }
    fn bytes_of(context: &[u64]) -> Vec<u8> {
        context.iter().flat_map(|x| x.to_le_bytes()).collect()
    }
    /// `out` takes `OVERHEAD` bytes more than `data`. `context` is authenticated along with the data.
    pub fn seal(&self, data: &[u8], context: u64, out: &mut [u8]) -> Res {
        self.seal_in(data, &[context], out)
    }
    /// The same with a longer context. No two of different length are ever the same.
    pub fn seal_in(&self, data: &[u8], context: &[u64], out: &mut [u8]) -> Res {
        assert_eq!(out.len(), data.len() + Self::OVERHEAD);
        let (nonce, rest) = out.split_first_chunk_mut::<{ Self::NONCE }>().unwrap();
        let (coded, tag) = rest.split_last_chunk_mut::<{ Self::TAG }>().unwrap();
        random(nonce)?;
        self.0.seal(nonce, &Self::bytes_of(context), data, coded, tag)
    }
    /// `out` takes `OVERHEAD` bytes less than `data`. False when the data was changed or the password is wrong.
    #[must_use]
    pub fn open(&self, data: &[u8], context: u64, out: &mut [u8]) -> bool {
        self.open_in(data, &[context], out)
    }
    #[must_use]
    pub fn open_in(&self, data: &[u8], context: &[u64], out: &mut [u8]) -> bool {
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
        let mut digest = || {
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
            hash.finish(&mut raw)
        };
        let done = digest();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_data_opens() {
        let salt = *b"0123456789abcdef";
        let c = Cipher::new("Geheim ü", &salt, 1000).unwrap();
        let data: Vec<u8> = (0..1000u32).map(|i| (i * 7) as u8).collect();
        let mut sealed = vec![0; data.len() + Cipher::OVERHEAD];
        c.seal(&data, 5, &mut sealed).unwrap();
        let mut out = vec![0; data.len()];
        assert!(c.open(&sealed, 5, &mut out) && out == data);
        assert!(!c.open(&sealed, 6, &mut out) && !c.open_in(&sealed, &[5, 0], &mut out));
        assert!(!Cipher::new("Geheim", &salt, 1000).unwrap().open(&sealed, 5, &mut out));
        sealed[500] ^= 1;
        assert!(!c.open(&sealed, 5, &mut out));
        assert!(!c.open(&sealed[..20], 5, &mut []));
    }
}
