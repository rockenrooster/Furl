//! Tools for work on the app, only there with the features `dev` and `mock`: pictures of every state, and tests that drive the
//! real window off screen.
//!
//! ```text
//! FurlApp.exe --shot ...          see pictures.rs
//! FurlApp.exe --write-icons <folder>
//! FurlApp.exe --selftest ...      see selftest.rs
//! FurlApp.exe --photo ...
//! FurlApp.exe --first-picture ARCHIVE         how many ms after the start its contents can be seen
//! FurlApp.exe --monkey [SECONDS] [SEED]        see monkey.rs, with `mock`
//! ```
pub mod drive;
#[cfg(feature = "mock")]
mod furl_monkey;
#[cfg(feature = "mock")]
pub(crate) mod mock_engine;
pub mod monkey;
pub mod pictures;
pub(crate) mod pretend_updates;
pub mod selftest;
mod shot;
pub mod stage;
#[cfg(feature = "mock")]
mod staged_tests;
mod window_tests;

use std::io::Write;

use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};

/// To the console or pipe we were started from.
pub fn say(line: &str) {
    thread_local!(static READY: () = _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) });
    READY.with(|()| {});
    _ = writeln!(std::io::stdout(), "{line}");
}

/// None: not one of ours.
pub fn run(verb: &str, arguments: &[String]) -> Option<i32> {
    match verb {
        "--shot" => Some(shot::run(arguments)),
        "--write-icons" => Some(shot::write_icons(arguments)),
        "--selftest" => Some(selftest::run(arguments)),
        "--photo" => Some(selftest::photo(arguments)),
        "--first-picture" => Some(selftest::first_picture(arguments)),
        #[cfg(feature = "mock")]
        "--monkey" => Some(monkey::run(arguments, furl_monkey::one)),
        _ => None,
    }
}
