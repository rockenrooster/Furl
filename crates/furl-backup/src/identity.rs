//! Who a PC is: a key that only its own Windows can use, and a certificate for it that it has made itself. Others know the PC by the fingerprint of this certificate, and nothing else in there means anything: neither the name, nor the
//! dates, nor who has signed it.
//!
//! For a connection it is not this program that uses the key, but a service of Windows. So the key has to lie in the key store of Windows, under a name. There it belongs to the account that has made it, and nobody can take it out again,
//! not even this account.
use std::ptr::{from_ref, null, null_mut};

use furl_engine::base::sha256::sha256;
use furl_engine::{Errc, Error, Result};
use windows_sys::Win32::Foundation::{GetLastError, SYSTEMTIME};
use windows_sys::Win32::Security::Cryptography::*;
use windows_sys::core::w;

use crate::Fingerprint;

/// `status`: what Windows says about it, good if it's not below zero.
fn check(status: i32, what: &str) -> Result {
    if status >= 0 { Ok(()) } else { Err(Error { os_code: status as u32, ..Error::new(Errc::Io, what, "") }) }
}
fn last_error(what: &str) -> Error {
    Error { os_code: unsafe { GetLastError() }, ..Error::new(Errc::Io, what, "") }
}
/// The key store, or a key in it.
struct Handle(usize);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { NCryptFreeObject(self.0) };
    }
}
fn key_store() -> Result<Handle> {
    let mut store = 0;
    check(unsafe { NCryptOpenStorageProvider(&mut store, MS_KEY_STORAGE_PROVIDER, 0) }, "Windows has no key store.")?;
    Ok(Handle(store))
}
fn key_of(name: &str) -> Result<Handle> {
    let (store, mut key) = (key_store()?, 0);
    let found = unsafe { NCryptOpenKey(store.0, &mut key, wide(name).as_ptr(), 0, NCRYPT_SILENT_FLAG) };
    check(found, "The key of this PC is gone from Windows' key store.")?;
    Ok(Handle(key))
}
fn wide(name: &str) -> Vec<u16> {
    name.encode_utf16().chain([0]).collect()
}

/// A certificate as Windows has it.
struct Certificate(*const CERT_CONTEXT);
impl Certificate {
    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts((*self.0).pbCertEncoded, (*self.0).cbCertEncoded as usize) }
    }
}
impl Drop for Certificate {
    fn drop(&mut self) {
        unsafe { CertFreeCertificateContext(self.0) };
    }
}
/// That of the other side.
///
/// # Safety
/// Windows has just made this one for the caller, or it is null.
pub(crate) unsafe fn fingerprint_of(certificate: *const CERT_CONTEXT) -> Option<Fingerprint> {
    (!certificate.is_null()).then(|| sha256(Certificate(certificate).bytes()))
}

/// This PC, for connections.
pub struct Identity {
    certificate: Certificate,
}
// nothing in there changes any more, and Windows counts who uses it
unsafe impl Send for Identity {}
unsafe impl Sync for Identity {}
impl Identity {
    /// Makes a key with this name, and a certificate for it. An error if there is one already: those who know this PC by it would not know it any more.
    pub fn make(name: &str) -> Result<Self> {
        let store = key_store()?;
        let mut key = 0;
        let made = unsafe {
            NCryptCreatePersistedKey(store.0, &mut key, BCRYPT_ECDSA_P256_ALGORITHM, wide(name).as_ptr(), 0, 0)
        };
        check(made, "Windows didn't make a key for this PC.")?;
        let key = Handle(key);
        let nobody = 0u32.to_le_bytes(); // may take it out
        unsafe {
            let policy = NCRYPT_EXPORT_POLICY_PROPERTY;
            check(
                NCryptSetProperty(key.0, policy, nobody.as_ptr(), 4, NCRYPT_PERSIST_FLAG),
                "This key can't be kept safe.",
            )?;
            check(NCryptFinalizeKey(key.0, NCRYPT_SILENT_FLAG), "Windows didn't make a key for this PC.")?;
        }
        let made = sign(&key).and_then(|certificate| Self::open(name, certificate.bytes()));
        if made.is_err() {
            _ = Self::delete(name);
        }
        made
    }
    /// The same PC again. `certificate`: what `certificate()` has said when the key was made.
    pub fn open(name: &str, certificate: &[u8]) -> Result<Self> {
        key_of(name)?; // or nobody would hear of it before the first connection fails
        let made =
            unsafe { CertCreateCertificateContext(X509_ASN_ENCODING, certificate.as_ptr(), certificate.len() as u32) };
        if made.is_null() {
            return Err(last_error("The certificate of this PC is damaged."));
        }
        let (certificate, mut name) = (Certificate(made), wide(name));
        // where Windows finds the key for it
        let info = CRYPT_KEY_PROV_INFO {
            pwszContainerName: name.as_mut_ptr(),
            pwszProvName: MS_KEY_STORAGE_PROVIDER.cast_mut(),
            dwFlags: NCRYPT_SILENT_FLAG,
            ..Default::default()
        };
        let what = CERT_KEY_PROV_INFO_PROP_ID;
        if unsafe { CertSetCertificateContextProperty(certificate.0, what, 0, from_ref(&info).cast()) } == 0 {
            return Err(last_error("The certificate of this PC can't be used."));
        }
        Ok(Self { certificate })
    }
    /// Has to be kept, and nobody needs to hide it.
    pub fn certificate(&self) -> &[u8] {
        self.certificate.bytes()
    }
    pub fn fingerprint(&self) -> Fingerprint {
        sha256(self.certificate())
    }
    pub(crate) fn context(&self) -> *const CERT_CONTEXT {
        self.certificate.0
    }
    /// From then on nobody can say any more that he is this PC.
    pub fn delete(name: &str) -> Result {
        let key = std::mem::ManuallyDrop::new(key_of(name)?); // that takes the handle as well
        check(unsafe { NCryptDeleteKey(key.0, 0) }, "Windows didn't delete the key of this PC.")
    }
}
fn sign(key: &Handle) -> Result<Certificate> {
    // Nobody looks at the name or the dates.
    let (mut subject, mut size) = ([0; 64], 64);
    let named = unsafe {
        let (name, how) = (w!("CN=Furl Backup"), CERT_X500_NAME_STR);
        CertStrToNameW(X509_ASN_ENCODING, name, how, null(), subject.as_mut_ptr(), &mut size, null_mut())
    };
    if named == 0 {
        return Err(last_error("Windows didn't make a certificate for this PC."));
    }
    let subject = CRYPT_INTEGER_BLOB { cbData: size, pbData: subject.as_mut_ptr() };
    let how = CRYPT_ALGORITHM_IDENTIFIER { pszObjId: szOID_ECDSA_SHA256.cast_mut(), ..Default::default() };
    let end = SYSTEMTIME { wYear: 9999, wMonth: 12, wDay: 31, ..Default::default() };
    let made = unsafe {
        CertCreateSelfSignCertificate(
            key.0,
            &subject,
            CERT_CREATE_SELFSIGN_NO_KEY_INFO,
            null(),
            &how,
            null(),
            &end,
            null(),
        )
    };
    if made.is_null() {
        Err(last_error("Windows didn't make a certificate for this PC."))
    } else {
        Ok(Certificate(made))
    }
}
