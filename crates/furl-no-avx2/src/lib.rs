//! `FurlNoAVX2.dll`: the command line tool and the app, built once more for processors without AVX2 (`.cargo/no-avx2.toml`). There `look_at_processor` in the engine loads it into the process of furl.exe
//! or FurlApp.exe, and calls its only function before anything else of these programs has run. What belongs to a program and not to its code is still theirs: name, icons, manifest, command line, the
//! files beside it.
#![allow(non_snake_case)] // the name of the file
use furl_engine::base::processor::{APP, TOOL};
use furl_engine::base::system::Library;

/// Libraries of Windows that only the app needs. They are loaded late (`resources.rs`), so that the tool does not have to wait for them.
const OF_THE_APP: &str = include_str!("../of-the-app.txt");

/// Does everything that this program does, and ends the process. The version is in its name, so no program ever calls the function of another version.
#[unsafe(export_name = concat!("furl_", env!("CARGO_PKG_VERSION")))]
pub extern "system" fn run(who: u32) -> i32 {
    let run = || match who {
        TOOL => furl_cli::main(),
        APP => {
            furl_engine::load_nothing_from_current_folder();
            // From the folder of Windows and nowhere else. Whoever asks for one of them later gets what is there already.
            OF_THE_APP.lines().for_each(|name| _ = Library::of_system(name));
            furl_app::main()
        }
        _ => 2,
    };
    // a panic ends a program of Rust with this number
    std::panic::catch_unwind(run).unwrap_or(101)
}
