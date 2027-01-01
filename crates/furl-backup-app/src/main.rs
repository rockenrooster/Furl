//! FurlBackup.exe. All that it does stands in lib.rs, which `furl-no-avx2` has inside as well.
#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(windows)]
furl_engine::checks_processor!(furl_engine::base::processor::BACKUP);

fn main() {
    furl_backup_app::main();
}
