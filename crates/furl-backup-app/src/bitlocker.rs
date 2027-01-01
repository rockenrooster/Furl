//! Drives that are locked with BitLocker, in the recovery environment. WMI unlocks them, as it does for Windows' own tools, so a password is in no command line.
use std::path::Path;

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, CoUninitialize,
    EOAC_NONE, RPC_C_AUTHN_LEVEL_PKT_PRIVACY, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Variant::{VARIANT, VariantToInt32};
use windows::Win32::System::Wmi::{IWbemLocator, IWbemServices, WBEM_FLAG_FORWARD_ONLY, WBEM_INFINITE, WbemLocator};
use windows::core::{BSTR, PCWSTR, w};

/// What Windows says about everything on such a drive (FVE_E_LOCKED_VOLUME).
const LOCKED: u32 = 0x8031_0000;
/// (FVE_E_FAILED_AUTHENTICATION)
const WRONG: u32 = 0x8031_0027;
/// It has no password at all, or none of the kind (FVE_E_PROTECTOR_NOT_FOUND).
const NO_SUCH: u32 = 0x8031_0033;

/// `root`: "E:\"
pub fn is_locked(root: &Path) -> bool {
    std::fs::read_dir(root).err().and_then(|e| e.raw_os_error()) == Some(LOCKED as i32)
}

/// What somebody has typed: a recovery key has 48 digits, in groups of six, and everything else is a password.
#[derive(PartialEq, Eq, Debug)]
enum Secret {
    Key(String),
    Password(String),
}
fn read(typed: &str) -> Secret {
    let digits: Vec<char> = typed.chars().filter(|c| c.is_ascii_digit()).collect();
    let is_key = digits.len() == 48 && typed.chars().all(|c| c.is_ascii_digit() || c == '-' || c.is_whitespace());
    if !is_key {
        return Secret::Password(typed.into());
    }
    Secret::Key(digits.chunks(6).map(|x| x.iter().collect::<String>()).collect::<Vec<_>>().join("-"))
}

/// `letter`: "E:". `typed`: the password, or the recovery key. An error is in words for people.
pub fn unlock(letter: &str, typed: &str) -> Result<(), String> {
    // it goes into a question to WMI
    if !matches!(letter.as_bytes(), [b'A'..=b'Z', b':']) {
        return Err(format!("There is no drive {letter}."));
    }
    let secret = read(typed);
    let (method, name, value) = match &secret {
        Secret::Key(key) => (w!("UnlockWithNumericalPassword"), w!("NumericalPassword"), key),
        Secret::Password(password) => (w!("UnlockWithPassphrase"), w!("Passphrase"), password),
    };
    let begun = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let said = unsafe { ask(letter, method, name, value) };
    if begun.is_ok() {
        unsafe { CoUninitialize() };
    }
    match said {
        Ok(Some(0)) => Ok(()),
        Ok(Some(WRONG)) => Err("The password or the recovery key isn't right.".into()),
        Ok(Some(NO_SUCH)) if matches!(secret, Secret::Password(_)) => {
            Err("This drive has no password. Type its recovery key, which has 48 digits.".into())
        }
        Ok(Some(error)) => Err(format!("Windows couldn't unlock this drive (error {error:08X}).")),
        Ok(None) => Err(format!("There is no drive {letter} any more.")),
        Err(e) => Err(format!("Windows couldn't unlock this drive: {}", e.message())),
    }
}
/// What the method returns. None: there is no such volume.
unsafe fn ask(letter: &str, method: PCWSTR, name: PCWSTR, value: &str) -> windows::core::Result<Option<u32>> {
    unsafe {
        let none = BSTR::new();
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
        let place = BSTR::from(r"ROOT\CIMV2\Security\MicrosoftVolumeEncryption");
        let wmi: IWbemServices = locator.ConnectServer(&place, &none, &none, &none, 0, &none, None)?;
        let (level, as_whom) = (RPC_C_AUTHN_LEVEL_PKT_PRIVACY, RPC_C_IMP_LEVEL_IMPERSONATE);
        CoSetProxyBlanket(&wmi, RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE, None, level, as_whom, None, EOAC_NONE)?;
        let query = format!("SELECT * FROM Win32_EncryptableVolume WHERE DriveLetter = '{letter}'");
        let all = wmi.ExecQuery(&BSTR::from("WQL"), &BSTR::from(query), WBEM_FLAG_FORWARD_ONLY, None)?;
        CoSetProxyBlanket(&all, RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE, None, level, as_whom, None, EOAC_NONE)?;
        let (mut found, mut n) = ([None], 0);
        _ = all.Next(WBEM_INFINITE, &mut found, &mut n);
        let Some(volume) = found[0].take() else { return Ok(None) };
        let mut path = VARIANT::default();
        volume.Get(w!("__PATH"), 0, &mut path, None, None)?;
        let path = BSTR::try_from(&path)?;
        let mut class = None;
        wmi.GetObject(&BSTR::from("Win32_EncryptableVolume"), Default::default(), None, Some(&mut class), None)?;
        let mut form = None;
        class.ok_or_else(windows::core::Error::empty)?.GetMethod(method, 0, &mut form, &mut None)?;
        let form = form.ok_or_else(windows::core::Error::empty)?.SpawnInstance(0)?;
        form.Put(name, 0, &VARIANT::from(BSTR::from(value)), 0)?;
        let mut answer = None;
        let method = BSTR::from_wide(method.as_wide());
        wmi.ExecMethod(&path, &method, Default::default(), None, &form, Some(&mut answer), None)?;
        let mut said = VARIANT::default();
        answer.ok_or_else(windows::core::Error::empty)?.Get(w!("ReturnValue"), 0, &mut said, None, None)?;
        Ok(Some(VariantToInt32(&said)? as u32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_somebody_types() {
        let key = "111111-222222-333333-444444-555555-666666-000000-123456";
        let typed = ["111111 222222 333333 444444 555555 666666 000000 123456", &key.replace('-', ""), key];
        typed.iter().for_each(|x| assert_eq!(read(x), Secret::Key(key.into())));
        // a password may be digits as well, and nothing of it is changed
        for password in ["12345678", " two words ", &format!("{key}1"), &format!("x{key}")] {
            assert_eq!(read(password), Secret::Password(password.into()));
        }
        // what goes into the question to WMI can only be a letter
        for letter in ["E:' OR DriveLetter = 'F:", "e:", "E", ""] {
            assert_eq!(unlock(letter, "x"), Err(format!("There is no drive {letter}.")));
        }
        assert!(!is_locked(&std::env::temp_dir()) && !is_locked(Path::new("no such folder")));
    }
}
