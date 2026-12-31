//! Ciphers from Windows (CNG).
use core::ptr::{null, null_mut};

use windows_sys::Win32::Security::Cryptography::*;

use crate::base::{Fault, Res};

/// Nothing here says what went wrong, and there is nothing that could: only when the system has no memory left.
fn check(status: i32) -> Res {
    if status >= 0 { Ok(()) } else { Err(Fault::NoMemory) }
}
pub fn random(out: &mut [u8]) -> Res {
    check(unsafe { BCryptGenRandom(null_mut(), out.as_mut_ptr(), out.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) })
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
    /// `mode`: how blocks depend on each other. Chaining them (CBC) is what CNG does unless it is told otherwise.
    fn new(raw: &[u8; 32], mode: Option<&str>) -> Res<Self> {
        let algorithm = Algorithm::open(BCRYPT_AES_ALGORITHM, 0)?;
        let mut key = null_mut();
        unsafe {
            if let Some(mode) = mode {
                let mode: Vec<u16> = mode.encode_utf16().chain([0]).collect();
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

/// AES-256 in Galois/counter mode, which can be used by several threads.
pub struct Gcm(Key);
impl Gcm {
    pub fn new(raw: &[u8; 32]) -> Res<Self> {
        Key::new(raw, Some("ChainingModeGCM")).map(Self)
    }
    fn info(nonce: *const u8, tag: *const u8, context: &[u8]) -> BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO {
        BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO {
            cbSize: size_of::<BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO>() as u32,
            dwInfoVersion: BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO_VERSION,
            pbNonce: nonce.cast_mut(),
            cbNonce: 12,
            pbAuthData: context.as_ptr().cast_mut(),
            cbAuthData: context.len() as u32,
            pbTag: tag.cast_mut(),
            cbTag: 16,
            ..Default::default()
        }
    }
    /// `context` is authenticated along with the data. `out` is as long as `data`.
    pub fn seal(&self, nonce: &[u8; 12], context: &[u8], data: &[u8], out: &mut [u8], tag: &mut [u8; 16]) -> Res {
        assert_eq!(data.len(), out.len());
        let info = Self::info(nonce.as_ptr(), tag.as_mut_ptr(), context);
        // so much at once is more than CNG takes, and half of it must not pass for all
        let (n, mut done) = (u32::try_from(data.len()).map_err(|_| Fault::NoMemory)?, 0);
        check(unsafe {
            BCryptEncrypt(
                self.0.key,
                data.as_ptr(),
                n,
                (&raw const info).cast(),
                null_mut(),
                0,
                out.as_mut_ptr(),
                n,
                &mut done,
                0,
            )
        })
    }
    /// False if anything is not what it was.
    #[must_use]
    pub fn open(&self, nonce: &[u8; 12], context: &[u8], data: &[u8], out: &mut [u8], tag: &[u8; 16]) -> bool {
        assert_eq!(data.len(), out.len());
        let info = Self::info(nonce.as_ptr(), tag.as_ptr(), context);
        let Ok(n) = u32::try_from(data.len()) else { return false };
        let mut done = 0;
        let status = unsafe {
            BCryptDecrypt(
                self.0.key,
                data.as_ptr(),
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
        status >= 0
    }
}
/// AES-256 where every block depends on the one before (CBC).
pub struct Cbc(Key);
impl Cbc {
    pub fn new(raw: &[u8; 32]) -> Res<Self> {
        Key::new(raw, None).map(Self)
    }
    /// `data` must be a multiple of 16 bytes. `vector` is ready for more of the same stream afterwards.
    pub fn encrypt(&self, vector: &mut [u8; 16], data: &mut [u8]) -> Res {
        for part in data.chunks_mut(1 << 30) {
            let (n, mut done) = (part.len() as u32, 0);
            let p = part.as_mut_ptr();
            check(unsafe { BCryptEncrypt(self.0.key, p, n, null(), vector.as_mut_ptr(), 16, p, n, &mut done, 0) })?;
            if done != n {
                return Err(Fault::NoMemory);
            }
        }
        Ok(())
    }
}

/// AES-256 for each block by itself (ECB). By itself that hides little: it is there to make a stream of numbers with.
pub struct Ecb(Key);
impl Ecb {
    pub fn new(raw: &[u8; 32]) -> Res<Self> {
        Key::new(raw, Some("ChainingModeECB")).map(Self)
    }
    pub fn encrypt(&self, blocks: &mut [[u8; 16]]) -> Res {
        for part in blocks.as_flattened_mut().chunks_mut(1 << 30) {
            let (n, mut done) = (part.len() as u32, 0);
            let p = part.as_mut_ptr();
            check(unsafe { BCryptEncrypt(self.0.key, p, n, null(), null_mut(), 0, p, n, &mut done, 0) })?;
            if done != n {
                return Err(Fault::NoMemory);
            }
        }
        Ok(())
    }
}

/// A key from a password: PBKDF2 with HMAC-SHA-512.
pub fn stretch(password: &[u8], salt: &[u8], rounds: u32, key: &mut [u8; 32]) -> Res {
    let hmac = Algorithm::open(BCRYPT_SHA512_ALGORITHM, BCRYPT_ALG_HANDLE_HMAC_FLAG)?;
    let (secret, size) = (password.as_ptr(), password.len() as u32);
    check(unsafe {
        BCryptDeriveKeyPBKDF2(
            hmac.0,
            secret,
            size,
            salt.as_ptr(),
            salt.len() as u32,
            rounds.into(),
            key.as_mut_ptr(),
            key.len() as u32,
            0,
        )
    })
}

/// SHA-256 of something that comes bit by bit.
pub struct Sha256 {
    hash: Hash,
    _algorithm: Algorithm, // goes after it
}
impl Sha256 {
    pub fn new() -> Res<Self> {
        let algorithm = Algorithm::open(BCRYPT_SHA256_ALGORITHM, 0)?;
        let mut hash = Hash(null_mut());
        check(unsafe { BCryptCreateHash(algorithm.0, &mut hash.0, null_mut(), 0, null(), 0, 0) })?;
        Ok(Self { hash, _algorithm: algorithm })
    }
    pub fn add(&mut self, data: &[u8]) -> Res {
        data.chunks(1 << 30)
            .try_for_each(|part| check(unsafe { BCryptHashData(self.hash.0, part.as_ptr(), part.len() as u32, 0) }))
    }
    pub fn finish(self, out: &mut [u8; 32]) -> Res {
        check(unsafe { BCryptFinishHash(self.hash.0, out.as_mut_ptr(), out.len() as u32, 0) })
    }
}
