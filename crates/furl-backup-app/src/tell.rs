//! A word from the service to whoever is signed in. A service has no desktop, so it starts this program once more in the name of that person, and only for as long as the message is there.
//!
//! Windows shows it at the edge of the screen, and keeps it for later: for somebody who plays, gives a talk, or is away for a while.
use std::ffi::OsString;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::RemoteDesktop::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::w;

pub const TELL: &str = "--tell";
/// Windows takes it away long before that.
const LONGEST: Duration = Duration::from_secs(60);
const CLICKED: u32 = WM_APP + 1;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
/// As one word of a command line, as Windows takes these apart.
fn in_quotes(text: &str) -> String {
    let (mut all, mut slashes) = (String::from("\""), 0);
    for c in text.chars() {
        // those in front of a quotation mark count double
        if c == '"' {
            all.extend(std::iter::repeat_n('\\', slashes + 1));
        }
        slashes = if c == '\\' { slashes + 1 } else { 0 };
        all.push(c);
    }
    all.extend(std::iter::repeat_n('\\', slashes));
    all + "\""
}

// ---- in the service

/// Says it to everybody who sits at this PC just now, or works on it from elsewhere. Whoever isn't there sees in the window what is wrong.
pub fn tell(text: &str) {
    for session in sessions() {
        _ = start_in(session, &format!("{TELL} {}", in_quotes(text)));
    }
}
/// Whoever has locked the screen isn't there: the message would be gone when he comes back.
pub fn sessions() -> Vec<u32> {
    sessions_that(|x| x.State == WTSActive && !is_locked(x.SessionId))
}
/// Everybody who is signed in, also those who aren't there just now.
pub fn signed_in() -> Vec<u32> {
    sessions_that(|x| x.State == WTSActive || x.State == WTSDisconnected)
}
fn sessions_that(fits: impl Fn(&WTS_SESSION_INFOW) -> bool) -> Vec<u32> {
    let (mut all, mut count) = (null_mut(), 0);
    unsafe {
        if WTSEnumerateSessionsW(WTS_CURRENT_SERVER_HANDLE, 0, 1, &mut all, &mut count) == 0 {
            return Vec::new();
        }
        let sessions = std::slice::from_raw_parts(all, count as usize);
        let fitting = sessions.iter().filter(|x| fits(x)).map(|x| x.SessionId).collect();
        WTSFreeMemory(all.cast());
        fitting
    }
}
/// False if nobody knows.
fn is_locked(session: u32) -> bool {
    let (mut facts, mut size) = (null_mut(), 0);
    unsafe {
        let what = WTSSessionInfoEx;
        if WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, session, what, &mut facts, &mut size) == 0 {
            return false;
        }
        let known = facts.cast::<WTSINFOEXW>();
        let is_locked = size as usize >= size_of::<WTSINFOEXW>()
            && (*known).Level == 1
            && (*known).Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_LOCK as i32;
        WTSFreeMemory(facts.cast());
        is_locked
    }
}
/// This program once more, in the name and with the rights of whoever is signed in there.
pub fn start_in(session: u32, arguments: &str) -> io::Result<()> {
    let check = |done: i32| if done == 0 { Err(io::Error::last_os_error()) } else { Ok(()) };
    let program = std::env::current_exe()?;
    let mut line = wide(&format!("{} {arguments}", in_quotes(&program.to_string_lossy())));
    let program = wide(&program.to_string_lossy());
    unsafe {
        let (mut token, mut surroundings) = (null_mut(), null_mut());
        check(WTSQueryUserToken(session, &mut token))?;
        let token = OwnedHandle::from_raw_handle(token);
        check(CreateEnvironmentBlock(&mut surroundings, token.as_raw_handle(), 0))?;
        let mut desktop = wide(r"winsta0\default");
        let how = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: desktop.as_mut_ptr(),
            ..Default::default()
        };
        let mut its = PROCESS_INFORMATION::default();
        let started = check(CreateProcessAsUserW(
            token.as_raw_handle(),
            program.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_UNICODE_ENVIRONMENT,
            surroundings,
            null(),
            &how,
            &mut its,
        ));
        DestroyEnvironmentBlock(surroundings);
        started?;
        CloseHandle(its.hThread);
        CloseHandle(its.hProcess);
        Ok(())
    }
}

// ---- in the name of whoever is signed in

/// So that people find it later as well, in the notification centre. If Windows doesn't want that, beside the clock.
pub fn show(text: &str) -> io::Result<()> {
    let icon = std::env::current_exe().map(|x| x.with_file_name("Furl.png")).ok();
    if furl_app::shell::notice::show("Furl.Backup", "Furl Backup", icon.as_deref(), "Furl Backup", text).is_ok() {
        // Windows takes it over within a moment, and a program that is gone by then is none for it
        std::thread::sleep(Duration::from_secs(5));
        return Ok(());
    }
    show_beside_the_clock(text)
}
/// Shows it until somebody has clicked it, or Windows has taken it away.
fn show_beside_the_clock(text: &str) -> io::Result<()> {
    unsafe {
        let (module, class) = (GetModuleHandleW(null()), w!("Furl Backup message"));
        let kind =
            WNDCLASSW { lpfnWndProc: Some(window), hInstance: module, lpszClassName: class, ..Default::default() };
        RegisterClassW(&kind);
        let (none, name) = (null_mut(), w!("Furl Backup"));
        // nobody ever sees this one
        let window = CreateWindowExW(0, class, name, 0, 0, 0, 0, 0, none, none, module, null());
        if window.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut message = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: window,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_INFO,
            uCallbackMessage: CLICKED,
            hIcon: LoadIconW(module, 1 as _),
            dwInfoFlags: NIIF_WARNING | NIIF_RESPECT_QUIET_TIME,
            ..Default::default()
        };
        if message.hIcon.is_null() {
            message.hIcon = LoadIconW(null_mut(), IDI_WARNING);
        }
        put(&mut message.szTip, "Furl Backup");
        put(&mut message.szInfoTitle, "Furl Backup");
        put(&mut message.szInfo, text);
        if Shell_NotifyIconW(NIM_ADD, &message) == 0 {
            return Err(io::Error::other("Windows shows no messages now."));
        }
        let (until, mut next) = (Instant::now() + LONGEST, MSG::default());
        SetTimer(window, 1, LONGEST.as_millis() as u32, None);
        while Instant::now() < until && GetMessageW(&mut next, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&next);
        }
        Shell_NotifyIconW(NIM_DELETE, &message);
    }
    Ok(())
}
unsafe extern "system" fn window(window: HWND, message: u32, a: WPARAM, b: LPARAM) -> LRESULT {
    match (message, b as u32 & 0xffff) {
        (CLICKED, NIN_BALLOONUSERCLICK | WM_LBUTTONUP) => {
            _ = std::env::current_exe().and_then(|x| std::process::Command::new(x).spawn());
            unsafe { PostQuitMessage(0) };
        }
        (CLICKED, NIN_BALLOONTIMEOUT) | (WM_TIMER | WM_ENDSESSION, _) => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(window, message, a, b) },
    }
    0
}
/// As much of it as there is room for.
pub fn put(room: &mut [u16], text: &str) {
    let mut at = 0;
    for c in text.chars() {
        if at + c.len_utf16() >= room.len() {
            break;
        }
        at += c.encode_utf16(&mut room[at..]).len();
    }
    room[at] = 0;
}
/// The words behind `TELL`.
pub fn text_of(words: impl Iterator<Item = OsString>) -> String {
    words.map(|x| x.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows itself takes the line apart.
    #[test]
    fn a_word_comes_out_as_it_went_in() {
        for text in ["", "a b", "The backup \"Daily\" has failed.", r"C:\", r#"\"\\" \\"#, "ä 漢\t"] {
            let (line, mut count) = (wide(&format!("x {} y", in_quotes(text))), 0);
            let words: Vec<String> = unsafe {
                let all = CommandLineToArgvW(line.as_ptr(), &mut count);
                let one = |i| {
                    let word = *all.add(i);
                    let length = (0..).take_while(|x| *word.add(*x) != 0).count();
                    String::from_utf16_lossy(std::slice::from_raw_parts(word, length))
                };
                let words = (0..count as usize).map(one).collect();
                LocalFree(all.cast());
                words
            };
            assert_eq!(words, ["x", text, "y"]);
        }
    }
    #[test]
    fn no_more_than_there_is_room_for() {
        let mut room = [7; 5];
        put(&mut room, "ab");
        assert_eq!(room[..3], [97, 98, 0]);
        // never half of a letter
        put(&mut room, "abc😀");
        assert_eq!(room[..4], [97, 98, 99, 0]);
    }
}
