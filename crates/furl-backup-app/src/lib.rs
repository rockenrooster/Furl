//! Furl Backup: backs up drives and folders on a schedule, into archives that Furl opens like any other.
pub mod job;
pub mod keeper;
pub mod model;
pub mod network;
#[cfg(windows)]
pub mod office;
#[cfg(windows)]
pub mod pipe;
pub mod profile;
pub mod run;
pub mod said;
pub mod service;
pub mod store;
pub mod when;

/// What the program does. So far it only makes the backups that a service will ask it for.
pub fn main() {
    if std::env::args_os().nth(1).is_some_and(|x| x == job::BACK_UP) {
        job::work(std::io::BufReader::new(std::io::stdin()), std::io::stdout());
    }
}
