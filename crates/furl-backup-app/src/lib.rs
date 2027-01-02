//! Furl Backup: backs up drives and folders on a schedule, into archives that Furl opens like any other.
#[cfg(windows)]
pub mod bitlocker;
pub mod changes;
#[cfg(windows)]
pub mod drivers;
#[cfg(windows)]
mod events;
pub mod existing;
#[cfg(windows)]
pub mod find;
pub mod history;
#[cfg(windows)]
pub mod host;
#[cfg(windows)]
pub mod iso;
pub mod job;
pub mod keeper;
#[cfg(windows)]
pub mod locked;
pub mod log;
#[cfg(windows)]
pub mod make;
pub mod model;
pub mod network;
#[cfg(windows)]
mod notes;
#[cfg(windows)]
pub mod office;
#[cfg(windows)]
pub mod pipe;
pub mod profile;
#[cfg(windows)]
pub mod reach;
pub mod readers;
#[cfg(windows)]
pub mod renew;
pub mod rescue;
pub mod run;
pub mod said;
pub mod service;
#[cfg(windows)]
pub mod shares;
#[cfg(windows)]
pub mod stick;
pub mod store;
#[cfg(windows)]
pub mod tell;
pub mod tested;
pub mod tester;
#[cfg(windows)]
pub mod tray;
pub mod when;
#[cfg(windows)]
pub mod window;
#[cfg(windows)]
pub mod windows;

/// What the program does. Without any word it shows the window.
pub fn main() {
    let word = std::env::args().nth(1).unwrap_or_default();
    if word == job::BACK_UP {
        return job::work(std::io::BufReader::new(std::io::stdin()), std::io::stdout());
    }
    if word == tested::TEST {
        return tested::work(std::io::BufReader::new(std::io::stdin()), std::io::stdout());
    }
    #[cfg(windows)]
    {
        let done = match &word[..] {
            windows::AS_SERVICE => windows::run(windows::SERVICE, windows::back_up_this_pc),
            windows::AS_SERVER => windows::run(windows::SERVER, windows::keep_backups),
            tell::TELL => tell::show(&window::in_their_language(&tell::text_of(std::env::args_os().skip(2)))),
            tray::TRAY => tray::run(std::env::args_os().skip(2)),
            tray::PAUSE => tray::pause(std::env::args_os().skip(2)),
            "--ask" => pipe::ask_for_others(std::io::stdin(), std::io::stdout()),
            "--install" => windows::install(),
            "--stop" => windows::stop(),
            "--remove" => windows::remove(),
            stick::STICK => stick::run(),
            stick::WINDOW => stick::show(std::env::args().nth(2)),
            window::reader::OPEN => window::reader::open(std::env::args_os().skip(2)),
            "" | window::SETTINGS => window::open(std::sync::Arc::new(pipe::Pipe::to_service())),
            #[cfg(feature = "dev")]
            _ if window::is_known(&word) => window::open(std::sync::Arc::new(pipe::Pipe::to_service())),
            _ => Err(std::io::ErrorKind::InvalidInput.into()),
        };
        if let Err(e) = done {
            std::process::exit(e.raw_os_error().filter(|x| *x != 0).unwrap_or(1));
        }
    }
}
