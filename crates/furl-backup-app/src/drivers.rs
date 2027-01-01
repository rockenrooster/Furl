//! The drivers that the recovery environment needs to see the drives and the network of this PC. They lie in Windows' own store, each with all its files.
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_ALLCLASSES, DIGCF_PRESENT, SETUP_DI_REGISTRY_PROPERTY, SP_DEVINFO_DATA, SPDRP_CLASS, SPDRP_DRIVER,
    SPDRP_ENUMERATOR_NAME, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
    SetupDiGetDeviceRegistryPropertyW, SetupGetInfDriverStoreLocationW,
};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};

/// What kinds of devices it is about, as Windows calls them in every language.
const CLASSES: [&str; 3] = ["Net", "SCSIAdapter", "HDC"];
/// Real ones. Programs make others, such as a VPN, and these need more than a driver.
const PLACES: [&str; 2] = ["PCI", "USB"];

/// Of the devices that are in this PC now, the drivers that aren't in `open` already, which is a system that lies open in a folder. Paths of `.inf` files.
pub fn needed(open: &Path) -> Vec<PathBuf> {
    let there = open.join(r"Windows\INF");
    // those of the makers are "oem12.inf" in each system, and another one in each
    let is_there = |inf: &str| !inf.starts_with("oem") && there.join(inf).is_file();
    infs().into_iter().filter(|x| !is_there(x)).filter_map(|x| in_store(&x)).collect()
}
/// "oem12.inf" or "e1d.inf", each once.
fn infs() -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    unsafe {
        let all = SetupDiGetClassDevsW(null(), null(), null_mut(), DIGCF_ALLCLASSES | DIGCF_PRESENT);
        let mut device = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
        for i in 0.. {
            if SetupDiEnumDeviceInfo(all, i, &mut device) == 0 {
                break;
            }
            let says = |what: SETUP_DI_REGISTRY_PROPERTY| {
                let mut text = [0u16; 260];
                let to = text.as_mut_ptr().cast();
                let done = SetupDiGetDeviceRegistryPropertyW(all, &device, what, null_mut(), to, 518, null_mut());
                if done == 0 { String::new() } else { text_of(&text) }
            };
            if is_wanted(&says(SPDRP_CLASS), &says(SPDRP_ENUMERATOR_NAME)) {
                found.extend(inf_of(&says(SPDRP_DRIVER)));
            }
        }
        SetupDiDestroyDeviceInfoList(all);
    }
    found
}
fn is_wanted(class: &str, place: &str) -> bool {
    let is_one = |all: &[&str], x: &str| all.iter().any(|a| a.eq_ignore_ascii_case(x));
    is_one(&CLASSES, class) && is_one(&PLACES, place)
}
/// `driver`: "{4d36e972-...}\0001", where Windows has written down which one it uses.
fn inf_of(driver: &str) -> Option<String> {
    if driver.is_empty() {
        return None;
    }
    text_in(&format!(r"SYSTEM\CurrentControlSet\Control\Class\{driver}"), "InfPath").map(|x| x.to_ascii_lowercase())
}
/// Out of the registry of this PC. None if it isn't there, or has nothing in it.
pub fn text_in(key: &str, name: &str) -> Option<String> {
    let (key, name) = (wide(key), wide(name));
    let (mut text, mut size) = ([0u16; 260], 518);
    let to = text.as_mut_ptr().cast();
    let said = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, null_mut(), to, &mut size)
    };
    let text = text_of(&text);
    (said == 0 && !text.is_empty()).then_some(text)
}
fn in_store(inf: &str) -> Option<PathBuf> {
    let (name, mut path) = (wide(inf), [0u16; 600]);
    let found =
        unsafe { SetupGetInfDriverStoreLocationW(name.as_ptr(), null(), null(), path.as_mut_ptr(), 600, null_mut()) };
    let end = path.iter().position(|c| *c == 0)?;
    (found != 0).then(|| OsString::from_wide(&path[..end]).into())
}
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
fn text_of(text: &[u16]) -> String {
    String::from_utf16_lossy(&text[..text.iter().position(|c| *c == 0).unwrap_or(0)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn which_ones() {
        assert!(is_wanted("Net", "PCI") && is_wanted("SCSIAdapter", "PCI") && is_wanted("net", "usb"));
        assert!(!is_wanted("Net", "ROOT") && !is_wanted("Display", "PCI") && !is_wanted("", ""));
        // every Windows is in some time zone
        assert!(text_in(r"SYSTEM\CurrentControlSet\Control\TimeZoneInformation", "TimeZoneKeyName").is_some());
        assert!(
            text_in(r"SYSTEM\CurrentControlSet\Control\No such thing", "TimeZoneKeyName").is_none()
                && inf_of("").is_none()
        );
        // whatever is in this PC, each of them is there with its files
        let empty = std::env::temp_dir().join("no such system");
        for inf in needed(&empty) {
            assert!(inf.is_file() && inf.to_string_lossy().contains("FileRepository"), "{}", inf.display());
        }
    }
}
