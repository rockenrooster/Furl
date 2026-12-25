//! Password protection, all of it from Windows CNG.
use core::ptr::{from_ref, null, null_mut};

use windows_sys::Win32::Security::Cryptography::*;

use crate::base::{Fault, Res};

/// Map CNG NTSTATUS failures to Fault variants, distinguishing out-of-memory from other errors.
fn check(status: i32) -> Res {
    if status >= 0 {
        Ok(())
    } else if matches!(status, -1073741801 | -1073741670) {
        // STATUS_NO_MEMORY (0xC000_0017), STATUS_INSUFFICIENT_RESOURCES (0xC000_009A)
        Err(Fault::NoMemory)
    } else {
        Err(Fault::from(crate::Errc::Io))
    }
}
struct Wiped(Vec<u8>);
impl Drop for Wiped {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}
/// Overwrites a secret before its memory goes to somebody else.
fn wipe(secret: &mut [u8]) {
    for b in secret {
        unsafe { core::ptr::write_volatile(b, 0) };
    }
}
pub fn random(out: &mut [u8]) -> Res {
    let n = u32::try_from(out.len()).map_err(|_| Fault::NoMemory)?;
    check(unsafe { BCryptGenRandom(null_mut(), out.as_mut_ptr(), n, BCRYPT_USE_SYSTEM_PREFERRED_RNG) })
}

struct Algorithm(BCRYPT_ALG_HANDLE);
impl Algorithm {
    fn open(name: windows_sys::core::PCWSTR, flags: BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS) -> Res<Self> {
        let mut a = Self(null_mut());
        check(unsafe { BCryptOpenAlgorithmProvider(&mut a.0, name, null(), flags) })?;
        Ok(a)
    }
}
impl Drop for Algorithm {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { BCryptCloseAlgorithmProvider(self.0, 0) };
        }
    }
}
struct Hash(BCRYPT_HASH_HANDLE);
impl Drop for Hash {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { BCryptDestroyHash(self.0) };
        }
    }
}

/// An AES key and the algorithm that it belongs to.
struct Key {
    key: BCRYPT_KEY_HANDLE,
    _algorithm: Algorithm, // goes after the key
}
// CNG allows the use of keys from several threads.
unsafe impl Send for Key {}
unsafe impl Sync for Key {}
impl Key {
    fn new(raw: &[u8; 32], gcm: bool) -> Res<Self> {
        // chaining blocks (CBC) is what CNG does unless it is told otherwise
        let algorithm = Algorithm::open(BCRYPT_AES_ALGORITHM, 0)?;
        let mut key = null_mut();
        unsafe {
            if gcm {
                let mode: Vec<u16> = "ChainingModeGCM\0".encode_utf16().collect();
                let size = size_of_val(&mode[..]) as u32;
                check(BCryptSetProperty(algorithm.0, BCRYPT_CHAINING_MODE, mode.as_ptr().cast(), size, 0))?;
            }
            check(BCryptGenerateSymmetricKey(algorithm.0, &mut key, null_mut(), 0, raw.as_ptr(), raw.len() as u32, 0))?;
        }
        Ok(Self { key, _algorithm: algorithm })
    }
}
impl Drop for Key {
    fn drop(&mut self) {
        unsafe { BCryptDestroyKey(self.key) };
    }
}

/// Of Furl's own archives: AES-256-GCM per block with a key stretched from the password.
pub struct Cipher(Key);
impl Cipher {
    const NONCE: usize = 12;
    const TAG: usize = 16;
    /// Nonce in front, tag behind.
    pub const OVERHEAD: usize = Self::NONCE + Self::TAG;
    pub const SALT: usize = 16;

    /// Slow on purpose (about a quarter of a second).
    pub fn new(password: &str, salt: &[u8; Self::SALT], rounds: u32) -> Res<Self> {
        let hmac = Algorithm::open(BCRYPT_SHA512_ALGORITHM, BCRYPT_ALG_HANDLE_HMAC_FLAG)?;
        let mut raw = [0; 32];
        let (secret, size) = (password.as_ptr(), u32::try_from(password.len()).map_err(|_| Fault::NoMemory)?);
        let salt_size = salt.len() as u32;
        let status = unsafe {
            BCryptDeriveKeyPBKDF2(
                hmac.0,
                secret,
                size,
                salt.as_ptr(),
                salt_size,
                rounds.into(),
                raw.as_mut_ptr(),
                raw.len() as u32,
                0,
            )
        };
        let key = check(status).and_then(|()| Key::new(&raw, true));
        wipe(&mut raw);
        Ok(Self(key?))
    }
    fn info(nonce: *const u8, tag: *const u8, context: &u64) -> BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO {
        BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO {
            cbSize: size_of::<BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO>() as u32,
            dwInfoVersion: BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO_VERSION,
            pbNonce: nonce.cast_mut(),
            cbNonce: Self::NONCE as u32,
            pbAuthData: from_ref(context).cast_mut().cast(),
            cbAuthData: size_of_val(context) as u32,
            pbTag: tag.cast_mut(),
            cbTag: Self::TAG as u32,
            ..Default::default()
        }
    }
    /// `out` takes `OVERHEAD` bytes more than `data`. `context` is authenticated along with the data.
    pub fn seal(&self, data: &[u8], context: u64, out: &mut [u8]) -> Res {
        assert_eq!(out.len(), data.len() + Self::OVERHEAD);
        let (nonce, rest) = out.split_at_mut(Self::NONCE);
        let (coded, tag) = rest.split_at_mut(data.len());
        random(nonce)?;
        let info = Self::info(nonce.as_ptr(), tag.as_mut_ptr(), &context);
        let n = u32::try_from(data.len()).map_err(|_| Fault::NoMemory)?;
        let mut done = 0;
        check(unsafe {
            BCryptEncrypt(
                self.0.key,
                data.as_ptr(),
                n,
                (&raw const info).cast(),
                null_mut(),
                0,
                coded.as_mut_ptr(),
                n,
                &mut done,
                0,
            )
        })?;
        if done != n {
            return Err(Fault::from(crate::Errc::Io));
        }
        Ok(())
    }
    /// `out` takes `OVERHEAD` bytes less than `data`. False when the data was changed or the password is wrong.
    #[must_use]
    pub fn open(&self, data: &[u8], context: u64, out: &mut [u8]) -> bool {
        if data.len() < Self::OVERHEAD {
            return false;
        }
        assert_eq!(out.len(), data.len() - Self::OVERHEAD);
        let (nonce, rest) = data.split_at(Self::NONCE);
        let (coded, tag) = rest.split_at(out.len());
        let info = Self::info(nonce.as_ptr(), tag.as_ptr(), &context);
        let Ok(n) = u32::try_from(out.len()) else {
            return false;
        };
        let mut done = 0;
        let status = unsafe {
            BCryptDecrypt(
                self.0.key,
                coded.as_ptr(),
                n,
                (&raw const info).cast(),
                null_mut(),
                0,
                out.as_mut_ptr(),
                n,
                &mut done,
                0,
            )
        };
        status >= 0 && done == n
    }
}

/// The encryption of 7z archives: AES-256 in CBC mode, with a key from 2^19 rounds of SHA-256.
pub struct SevenZipCipher {
    key: Key,
    vector: [u8; 16],
}
impl SevenZipCipher {
    /// As a power of two.
    pub const ROUNDS: u32 = 19;

    pub fn new(password: &str) -> Res<Self> {
        // the password in UTF-16 and a counter of eight bytes, again and again
        let letters = password.encode_utf16().count() * 2;
        let step = letters + 8;
        let mut one = Vec::with_capacity(step);
        for u in password.encode_utf16() {
            one.extend_from_slice(&u.to_le_bytes());
        }
        one.resize(step, 0);
        let one = Wiped(one);
        let mut text = Wiped(one.0.repeat(4096 / step + 1));
        drop(one);
        let mut raw = [0; 32];
        let mut digest = || {
            let sha = Algorithm::open(BCRYPT_SHA256_ALGORITHM, 0)?;
            let mut hash = Hash(null_mut());
            check(unsafe { BCryptCreateHash(sha.0, &mut hash.0, null_mut(), 0, null(), 0, 0) })?;
            let mut round = 0u64;
            while round < 1 << Self::ROUNDS {
                let mut n = 0;
                for part in text.0.chunks_exact_mut(step) {
                    if round == 1 << Self::ROUNDS {
                        break;
                    }
                    part[letters..].copy_from_slice(&round.to_le_bytes());
                    round += 1;
                    n += step;
                }
                check(unsafe { BCryptHashData(hash.0, text.0.as_ptr(), n as u32, 0) })?;
            }
            check(unsafe { BCryptFinishHash(hash.0, raw.as_mut_ptr(), raw.len() as u32, 0) })
        };
        let done = digest();
        drop(text);
        let key = done.and_then(|()| Key::new(&raw, false));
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
        for part in data.chunks_mut(1 << 30) {
            let (n, mut done) = (part.len() as u32, 0);
            let p = part.as_mut_ptr();
            let vector = self.vector.as_mut_ptr();
            check(unsafe { BCryptEncrypt(self.key.key, p, n, null(), vector, 16, p, n, &mut done, 0) })?;
            if done != n {
                return Err(Fault::NoMemory);
            }
        }
        Ok(())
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
        assert!(!c.open(&sealed, 6, &mut out));
        assert!(!Cipher::new("Geheim", &salt, 1000).unwrap().open(&sealed, 5, &mut out));
        sealed[500] ^= 1;
        assert!(!c.open(&sealed, 5, &mut out));
        assert!(!c.open(&sealed[..20], 5, &mut []));
    }
}
