//! FurlApp.exe, and Furl.sfx with the feature `extractor`. All that they do stands in lib.rs, which `furl-no-avx2` has inside as well. The tests are there too, and so they are a console program:
//! whatever they start uses their console, while Windows opens a window for every console program that this one starts.
#![windows_subsystem = "windows"]
use furl_engine::base::processor::{ALONE, APP};

furl_engine::checks_processor!(if furl_app::EXTRACTOR { ALONE } else { APP });

fn main() {
    furl_app::main();
}
