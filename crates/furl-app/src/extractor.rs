//! `Furl.sfx`: what every self-extracting archive begins with. It is the app, built with the feature `extractor`, which leaves nothing
//! but the page that asks where everything goes, and the window of a running job.
//!
//! The archive decides about nothing that happens to somebody's PC: it can suggest to open one of its files, which is there to be seen
//! and to be switched off. Whoever starts the program can do without a window, whoever makes it cannot.
use std::ffi::OsString;
use std::io::Write;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use furl_engine::archive::program::MARK;
use furl_engine::{Errc, Error, ExtractOptions, NO_PROGRESS, StopToken};
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

use crate::core::app::Wishes;
use crate::core::job::wait_for_all;
use crate::core::scan::name_of;
use crate::engine;
use crate::shell::platform::own_path;
use crate::shell::window::{Options, Window};
use crate::views::unfurl_view::suggested_folder_of;

const HELP: &str = "This is an archive that unpacks itself. Start it to choose where its contents go.\n\n\
    -o <folder>\tunpack into this folder\n\
    -p <password>\tthe password, if it needs one\n\
    -y\t\tunpack at once and replace files that are there already\n\
    -s\t\tthe same without a window; ends with 0 if all went well\n\n\
    Furl can open it as well: https://github.com/rockenrooster/Furl";

#[derive(Default)]
struct Line {
    wishes: Wishes,
    silent: bool,
    help: bool,
    /// What cannot be understood.
    odd: Option<String>,
}
/// Values can follow at once, as with 7-Zip and WinRAR: `-oC:\x` as well as `-o C:\x`.
fn parse(mut arguments: impl Iterator<Item = OsString>) -> Line {
    let mut line = Line::default();
    while let Some(a) = arguments.next() {
        let wide: Vec<u16> = a.encode_wide().collect();
        let (switch, rest) = wide.split_at(wide.len().min(2));
        let switch = String::from_utf16_lossy(switch).to_lowercase().replace('/', "-");
        let alone = rest.is_empty();
        match &switch[..] {
            "-o" | "-d" | "-p" => {
                let value = if alone { arguments.next() } else { Some(OsString::from_wide(rest)) };
                match value {
                    None => line.odd = Some(format!("{switch} needs a value.")),
                    Some(v) if switch == "-p" => line.wishes.password = v.to_string_lossy().into_owned(),
                    Some(v) if v.is_empty() => line.odd = Some(format!("{switch} needs a folder.")),
                    Some(v) => match std::path::absolute(PathBuf::from(v)) {
                        Ok(folder) => line.wishes.folder = Some(folder),
                        Err(_) => line.odd = Some(format!("{switch} needs a valid folder.")),
                    },
                }
            }
            "-y" if alone => {
                line.wishes.at_once = true;
                line.wishes.leave_closed = true;
            }
            "-s" if alone => line.silent = true,
            "-h" | "-?" if alone => line.help = true,
            _ => line.odd = Some(format!("{} means nothing here.", a.to_string_lossy())),
        }
    }
    line
}

/// To whoever has started it from a command line.
fn complain(text: &str) {
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_ok()
        && let Ok(mut console) = std::fs::OpenOptions::new().write(true).open("CONOUT$")
    {
        _ = writeln!(console, "{text}\r");
    }
}
fn unpack_silently(path: &Path, wishes: &Wishes) -> Result<(), Error> {
    let stop = StopToken::new();
    let archive = engine::open(path, &wishes.password, &stop)?;
    let folder = wishes.folder.clone().unwrap_or_else(|| suggested_folder_of(path, archive.entries()));
    let stats = archive.extract(&[], &folder, &ExtractOptions::default(), NO_PROGRESS, &stop)?;
    stats.skipped.first().map_or(Ok(()), |s| Err(s.reason.clone()))
}

pub fn run() -> i32 {
    std::hint::black_box(MARK); // which Furl looks for
    let (own, line) = (own_path(), parse(std::env::args_os().skip(1)));
    let title = HSTRING::from(name_of(&own));
    if let Some(odd) = line.odd.as_ref().filter(|_| line.silent) {
        complain(&format!("{}: {odd}", name_of(&own))); // nobody is there to close a message
        return 2;
    }
    if line.help || line.odd.is_some() {
        let text = line.odd.as_ref().map_or(String::new(), |odd| format!("{odd}\n\n")) + HELP;
        unsafe { MessageBoxW(None, &HSTRING::from(text), &title, MB_OK) };
        return if line.odd.is_some() { 2 } else { 0 };
    }
    if line.silent {
        return match unpack_silently(&own, &line.wishes) {
            Ok(()) => 0,
            Err(e) => {
                complain(&format!("{}: {e}", name_of(&own)));
                if matches!(e.code, Errc::PasswordRequired | Errc::WrongPassword) { 3 } else { 1 }
            }
        };
    }
    _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
    let Some(window) = Window::create(Options::default()) else {
        let text = w!("The window could not be opened. Restart Windows and try again.");
        unsafe { MessageBoxW(None, text, &title, MB_ICONERROR) };
        return 1;
    };
    window.app().unpack_itself(&own, line.wishes);
    window.show(SW_SHOWDEFAULT);
    window.run();
    window.app().close();
    let good = window.app().went_well();
    drop(window);
    wait_for_all(Duration::from_secs(60));
    i32::from(!good)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines() {
        let of = |all: &[&str]| parse(all.iter().map(OsString::from));
        let l = of(&["-y", "-oC:\\a b", "-p", "x y"]);
        assert_eq!((l.wishes.at_once, l.wishes.folder, &l.wishes.password[..]), (true, Some("C:\\a b".into()), "x y"));
        assert!(!l.silent && l.odd.is_none());
        let l = of(&["/S", "-d", "D:\\x", "-psecret"]);
        assert_eq!((l.silent, l.wishes.folder, &l.wishes.password[..]), (true, Some("D:\\x".into()), "secret"));
        assert!(
            of(&["-?"]).help && of(&["-o"]).odd.is_some() && of(&["-yes"]).odd.is_some() && of(&["x"]).odd.is_some()
        );
    }
}
