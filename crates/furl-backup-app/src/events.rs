//! What Windows says about its own starts: their number in the registry, and entries in the system log.
use core::ffi::c_void;
use std::ptr::null_mut;
use std::sync::OnceLock;

use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};

use crate::changes::{Event, Since};

/// Which start of Windows this is. None if Windows doesn't count them.
pub fn number_of_this_start() -> Option<u32> {
    let key = wide(r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters");
    let (name, mut number, mut size) = (wide("BootId"), 0u32, 4u32);
    let to = (&raw mut number).cast();
    let said = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, null_mut(), to, &mut size)
    };
    (said == 0 && size == 4).then_some(number)
}
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
/// What reads the log. It's loaded when somebody needs it: this program runs in the recovery environment as well, and nobody promises that the library is there.
struct Library {
    query: unsafe extern "system" fn(isize, *const u16, *const u16, u32) -> isize,
    next: unsafe extern "system" fn(isize, u32, *mut isize, u32, u32, *mut u32) -> i32,
    render: unsafe extern "system" fn(isize, isize, u32, u32, *mut c_void, *mut u32, *mut u32) -> i32,
    close: unsafe extern "system" fn(isize) -> i32,
}
fn library() -> Option<&'static Library> {
    static IT: OnceLock<Option<Library>> = OnceLock::new();
    let load = || unsafe {
        let all = LoadLibraryExW(wide("wevtapi.dll").as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if all.is_null() {
            return None;
        }
        // that is what Windows has under these names since Vista
        Some(Library {
            query: core::mem::transmute::<unsafe extern "system" fn() -> isize, _>(GetProcAddress(
                all,
                c"EvtQuery".as_ptr().cast(),
            )?),
            next: core::mem::transmute::<unsafe extern "system" fn() -> isize, _>(GetProcAddress(
                all,
                c"EvtNext".as_ptr().cast(),
            )?),
            render: core::mem::transmute::<unsafe extern "system" fn() -> isize, _>(GetProcAddress(
                all,
                c"EvtRender".as_ptr().cast(),
            )?),
            close: core::mem::transmute::<unsafe extern "system" fn() -> isize, _>(GetProcAddress(
                all,
                c"EvtClose".as_ptr().cast(),
            )?),
        })
    };
    IT.get_or_init(load).as_ref()
}
struct Handle(isize, &'static Library);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { (self.1.close)(self.0) };
    }
}
/// The first entries of the system log that fit, as XML. None if it can't be read.
fn entries(which: &str, newest_first: bool, most: usize) -> Option<Vec<String>> {
    /// `EvtQueryChannelPath`, `EvtQueryForwardDirection` and `EvtQueryReverseDirection`
    const BY_NAME: u32 = 1;
    const FORWARD: u32 = 0x100;
    const REVERSE: u32 = 0x200;
    let library = library()?;
    let (log, which) = (wide("System"), wide(which));
    let how = BY_NAME | if newest_first { REVERSE } else { FORWARD };
    let all = unsafe { (library.query)(0, log.as_ptr(), which.as_ptr(), how) };
    if all == 0 {
        return None;
    }
    let (all, mut found) = (Handle(all, library), Vec::new());
    while found.len() < most {
        let (mut one, mut count) = (0, 0);
        if unsafe { (library.next)(all.0, 1, &mut one, 5000, 0, &mut count) } == 0 {
            const NO_MORE: i32 = 259;
            // anything else means that there may be more, and nobody knows what
            return (std::io::Error::last_os_error().raw_os_error() == Some(NO_MORE)).then_some(found);
        }
        found.push(text_of(&Handle(one, library))?);
    }
    Some(found)
}
fn text_of(event: &Handle) -> Option<String> {
    /// `EvtRenderEventXml`
    const XML: u32 = 1;
    let (mut used, mut parts, render) = (0, 0, event.1.render);
    unsafe { render(0, event.0, XML, 0, null_mut(), &mut used, &mut parts) };
    let mut text = vec![0u16; (used as usize).div_ceil(2)];
    let (size, to) = (text.len() as u32 * 2, text.as_mut_ptr().cast());
    let done = unsafe { render(0, event.0, XML, size, to, &mut used, &mut parts) };
    (done != 0).then(|| String::from_utf16_lossy(&text).trim_end_matches('\0').to_string())
}
fn between<'a>(text: &'a str, before: &str, after: char) -> Option<&'a str> {
    let rest = &text[text.find(before)? + before.len()..];
    Some(&rest[..rest.find(after)?])
}
fn event_of(xml: &str) -> Option<Event> {
    let number = between(xml, "<EventRecordID>", '<')?.parse().ok()?;
    Some(Event { number, time: between(xml, "SystemTime='", '\'')?.into() })
}
/// The newest entry.
pub fn newest() -> Option<Event> {
    event_of(entries("*", true, 1)?.first()?)
}
/// Whether anything went wrong since then.
pub fn since(event: &Event) -> Since {
    // All of them are from Windows itself: that it started without a proper shutdown, that the last one was unexpected, and in which way it has started.
    let troubles = format!(
        "*[System[(EventRecordID > {}) and ((Provider[@Name='Microsoft-Windows-Kernel-Power'] and EventID=41) or (Provider[@Name='EventLog'] and EventID=6008) or (Provider[@Name='Microsoft-Windows-Kernel-Boot'] and EventID=27))]]",
        event.number
    );
    let same = entries(&format!("*[System[EventRecordID = {}]]", event.number), false, 1);
    if same.and_then(|x| event_of(x.first()?)).as_ref() != Some(event) {
        return Since::Unknown;
    }
    entries(&troubles, false, 1000).map_or(Since::Unknown, |all| judge(&all))
}
fn judge(all: &[String]) -> Since {
    let is_start = |x: &&String| between(x, "<EventID", '/').is_some_and(|x| x.trim_end_matches('<').ends_with(">27"));
    let (starts, bad): (Vec<&String>, Vec<&String>) = all.iter().partition(is_start);
    if !bad.is_empty() {
        return Since::Bad;
    }
    // 0: from the beginning. 1: Fast Startup. 2: out of hibernation
    let is_whole = |x: &&String| {
        let kind = between(x, "<Data Name='BootType'>", '<');
        kind.is_some_and(|x| x.trim_start_matches("0x").parse() == Ok(0))
    };
    if starts.iter().all(is_whole) { Since::Good } else { Since::FastStartup }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As Windows writes them.
    #[test]
    fn entries_of_the_log() {
        let entry = |provider: &str, id: u32, data: &str| {
            format!(
                "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='{provider}'/><EventID Qualifiers='0'>{id}</EventID><TimeCreated SystemTime='2027-01-01T09:30:00.1234567Z'/><EventRecordID>4711</EventRecordID></System><EventData>{data}</EventData></Event>"
            )
        };
        let start =
            |kind: &str| entry("Microsoft-Windows-Kernel-Boot", 27, &format!("<Data Name='BootType'>{kind}</Data>"));
        let expected = Event { number: 4711, time: "2027-01-01T09:30:00.1234567Z".into() };
        assert_eq!(event_of(&start("0")), Some(expected));
        assert_eq!(judge(&[]), Since::Good);
        assert_eq!(judge(&[start("0x0"), start("0")]), Since::Good);
        assert_eq!(judge(&[start("0x0"), start("0x1")]), Since::FastStartup);
        assert_eq!(judge(&[start("2")]), Since::FastStartup);
        assert_eq!(judge(&[start("")]), Since::FastStartup, "nobody knows");
        for (provider, id) in [("Microsoft-Windows-Kernel-Power", 41), ("EventLog", 6008)] {
            assert_eq!(judge(&[start("0"), entry(provider, id, "")]), Since::Bad);
        }
    }
    /// Only reads. What comes out depends on the PC: `cargo test -p furl-backup-app -- --ignored --nocapture the_log_of_this_pc`
    #[test]
    #[ignore = "looks at the PC that it runs on"]
    fn the_log_of_this_pc() {
        let newest = newest().unwrap();
        assert_eq!(since(&newest), Since::Good, "nothing comes after the newest one");
        assert_eq!(since(&Event { time: "another".into(), ..newest.clone() }), Since::Unknown);
        let oldest = event_of(&entries("*", false, 1).unwrap()[0]).unwrap();
        println!("start {:?}, {} to {}: {:?}", number_of_this_start(), oldest.number, newest.number, since(&oldest));
    }
}
