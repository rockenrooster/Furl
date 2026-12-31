//! FurlBackup.exe. All that it does stands in lib.rs.
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    furl_backup_app::main();
}
