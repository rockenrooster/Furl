//! Ciphers. Linux has none that every program can use, so these come from the crates of RustCrypto. They use the instructions of the
//! processor for them, if it has any.
use aes_gcm::aead::inout::InOutBuf;
use aes_gcm::aes::cipher::BlockCipherEncrypt;
use aes_gcm::aes::{Aes256, Block};
use aes_gcm::{AeadInOut, Aes256Gcm, KeyInit};
use sha2::{Digest, Sha512};

use crate::base::{Fault, Res, sha256};

pub fn random(out: &mut [u8]) -> Res {
    let mut done = 0;
    while done < out.len() {
        let rest = &mut out[done..];
        // glibc has a function for this only since 2.25
        let n = unsafe { libc::syscall(libc::SYS_getrandom, rest.as_mut_ptr(), rest.len(), 0) };
        if n > 0 {
            done += n as usize;
        } else if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return Err(Fault::Error(Box::new(crate::Error::new(
                crate::Errc::Unsupported,
                "This version of Linux has no random numbers for programs.",
                "",
            ))));
        }
    }
    Ok(())
}

/// AES-256 in Galois/counter mode, which can be used by several threads.
pub struct Gcm(Box<Aes256Gcm>);
impl Gcm {
    pub fn new(raw: &[u8; 32]) -> Res<Self> {
        Ok(Self(Box::new(Aes256Gcm::new(raw.into()))))
    }
    /// `context` is authenticated along with the data. `out` is as long as `data`.
    pub fn seal(&self, nonce: &[u8; 12], context: &[u8], data: &[u8], out: &mut [u8], tag: &mut [u8; 16]) -> Res {
        let both = InOutBuf::new(data, out).expect("they are as long as each other");
        // it only fails for more than 64 GB
        let made = self.0.encrypt_inout_detached(nonce.into(), context, both).map_err(|_| Fault::NoMemory)?;
        tag.copy_from_slice(&made);
        Ok(())
    }
    /// False if anything is not what it was.
    #[must_use]
    pub fn open(&self, nonce: &[u8; 12], context: &[u8], data: &[u8], out: &mut [u8], tag: &[u8; 16]) -> bool {
        let both = InOutBuf::new(data, out).expect("they are as long as each other");
        self.0.decrypt_inout_detached(nonce.into(), context, both, tag.into()).is_ok()
    }
}
/// AES-256 where every block depends on the one before (CBC).
pub struct Cbc(Box<Aes256>);
impl Cbc {
    pub fn new(raw: &[u8; 32]) -> Res<Self> {
        Ok(Self(Box::new(Aes256::new(raw.into()))))
    }
    /// `data` must be a multiple of 16 bytes. `vector` is ready for more of the same stream afterwards.
    pub fn encrypt(&self, vector: &mut [u8; 16], data: &mut [u8]) -> Res {
        let (blocks, rest) = data.as_chunks_mut::<16>();
        assert!(rest.is_empty());
        for block in blocks {
            block.iter_mut().zip(&vector[..]).for_each(|(a, b)| *a ^= b);
            self.0.encrypt_block(block.into());
            *vector = *block;
        }
        Ok(())
    }
}

/// AES-256 for each block by itself (ECB). By itself that hides little: it is there to make a stream of numbers with.
pub struct Ecb(Box<Aes256>);
impl Ecb {
    pub fn new(raw: &[u8; 32]) -> Res<Self> {
        Ok(Self(Box::new(Aes256::new(raw.into()))))
    }
    pub fn encrypt(&self, blocks: &mut [[u8; 16]]) -> Res {
        self.0.encrypt_blocks(Block::cast_slice_from_core_mut(blocks));
        Ok(())
    }
}

/// A key from a password: PBKDF2 with HMAC-SHA-512.
pub fn stretch(password: &[u8], salt: &[u8], rounds: u32, key: &mut [u8; 32]) -> Res {
    const BLOCK: usize = 128;
    let mut secret = [0; BLOCK];
    if password.len() <= BLOCK {
        secret[..password.len()].copy_from_slice(password);
    } else {
        secret[..64].copy_from_slice(&Sha512::digest(password));
    }
    // both hashes begin with the secret, which has to go through only once
    let [inner, outer] = [0x36, 0x5c].map(|pad| Sha512::new_with_prefix(secret.map(|b| b ^ pad)));
    let hmac = |parts: &[&[u8]]| {
        let mut hash = inner.clone();
        parts.iter().for_each(|part| hash.update(part));
        outer.clone().chain_update(hash.finalize()).finalize()
    };
    let mut last = hmac(&[salt, &1u32.to_be_bytes()]);
    let mut sum = last;
    for _ in 1..rounds {
        last = hmac(&[&last]);
        sum.iter_mut().zip(&last).for_each(|(a, b)| *a ^= b);
    }
    key.copy_from_slice(&sum[..32]);
    for b in &mut secret {
        unsafe { core::ptr::write_volatile(b, 0) };
    }
    Ok(())
}

/// SHA-256 of something that comes bit by bit.
pub struct Sha256(sha256::Stream);
impl Sha256 {
    pub fn new() -> Res<Self> {
        Ok(Self(sha256::Stream::new()))
    }
    pub fn add(&mut self, data: &[u8]) -> Res {
        self.0.add(data);
        Ok(())
    }
    pub fn finish(self, out: &mut [u8; 32]) -> Res {
        *out = self.0.finish();
        Ok(())
    }
}
