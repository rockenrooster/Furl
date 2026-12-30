//! FurlApp.exe, and Furl.sfx with the feature `extractor`. All that they do stands in lib.rs. The tests are there as well, and so they are a console program: whatever they start uses their console,
//! while Windows opens a window for every console program that this one starts.
#![windows_subsystem = "windows"]
furl_engine::checks_processor!();

fn main() {
    furl_app::main();
}
