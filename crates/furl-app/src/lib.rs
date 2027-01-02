//! Entry point: the command line, and handing files to a window that is already collecting them. `main.rs` makes the program of it. What is public in here is for Furl Backup, whose window is made of the
//! same parts (`crates/furl-backup-app`).
// Some of it is only there for the tools in dev/; with them the compiler knows best what nobody needs.
#![cfg_attr(not(feature = "mock"), allow(dead_code))]
#[macro_use]
pub mod base;
pub mod core;
#[cfg(feature = "dev")]
pub mod dev;
mod engine;
mod extractor;
pub mod gfx;
pub mod shell;
pub mod ui;
#[cfg_attr(feature = "mock", allow(dead_code))]
pub mod update;
mod views;

pub use views::versions_sheet::{ONE_STAYS, VersionList};

use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::core::job::wait_for_all;
use crate::core::settings::{Settings, local_folder};
use crate::shell::explorer::{self, ExplorerWish, Software};
use crate::shell::furl_window::CLASS;
use crate::shell::old_copy;
use crate::shell::package;
use crate::shell::platform::own_path;
use crate::shell::processes::{ask_to_close, running};
use crate::shell::window::{Options, Window};
use crate::ui::widget::next_id;
use crate::update::Updates;
use crate::update::installer::ENTRY;
use crate::update::updates::Changed;

/// This is built as the program in front of self-extracting archives. Whatever leads to the rest of the app is cut off where it says so,
/// and the compiler leaves out what nobody can reach.
pub const EXTRACTOR: bool = cfg!(feature = "extractor");

/// Collect until no more files have arrived for so long (seconds); Explorer can take its time with a long selection.
const COLLECTING: f64 = 2.5;

/// Explorer starts one process per selected file. The first keeps the window; the others send it their file and leave. The
/// mutex says that a first one exists; it goes away a moment after the last file has arrived.
struct Collector {
    mutex: HANDLE,
    /// Property of the window that takes files.
    mark: PCWSTR,
}
enum Collected {
    First(Collector),
    Sent,
    /// The first one does not answer.
    Alone,
}
impl Collector {
    fn of(verb: &str, paths: &[OsString]) -> Collected {
        let (mutex, mark) = match verb {
            "--create-here" => (w!("Local\\FurlCollectsFilesHere"), w!("FurlCollectingHere")),
            _ => (w!("Local\\FurlCollectsFiles"), w!("FurlCollecting")),
        };
        // The first one may still be busy creating its window, or just be about to stop.
        for _ in 0..150 {
            let made = unsafe { CreateMutexW(None, false, mutex) };
            let there = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            let Ok(mutex) = made else { return Collected::Alone };
            let collector = Self { mutex, mark };
            if !there {
                return Collected::First(collector);
            }
            drop(collector);
            if Self::send(mark, paths) {
                return Collected::Sent;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Collected::Alone
    }
    fn send(mark: PCWSTR, paths: &[OsString]) -> bool {
        let full = |p: &OsString| std::path::absolute(p).map_or_else(|_| p.clone(), PathBuf::into_os_string);
        let line = |p: &OsString| full(p).encode_wide().chain([u16::from(b'\n')]).collect::<Vec<_>>();
        let text: Vec<u16> = paths.iter().flat_map(line).collect();
        let data = COPYDATASTRUCT { dwData: 1, cbData: text.len() as u32 * 2, lpData: text.as_ptr() as _ };
        let mut after = None;
        unsafe {
            while let Ok(window) = FindWindowExW(None, after, CLASS, None) {
                after = Some(window);
                if GetPropW(window, mark).0.is_null() {
                    continue;
                }
                let (l, mut taken) = (LPARAM(&raw const data as isize), 0);
                let to = Some(&raw mut taken);
                let sent = SendMessageTimeoutW(window, WM_COPYDATA, WPARAM(0), l, SMTO_ABORTIFHUNG, 3000, to);
                if sent.0 != 0 && taken != 0 {
                    return true;
                }
            }
        }
        false
    }
}
impl Drop for Collector {
    fn drop(&mut self) {
        _ = unsafe { CloseHandle(self.mutex) };
    }
}
/// Keeps the collector as long as files keep coming.
fn collect(window: &Rc<Window>, collector: Collector, gathers: bool) {
    let mark = collector.mark;
    _ = unsafe { SetPropW(window.handle(), mark, Some(HANDLE(1 as _))) };
    let (from, collector) = (Rc::downgrade(window), RefCell::new(Some(collector)));
    let stop = move || {
        if let Some(window) = from.upgrade() {
            _ = unsafe { RemovePropW(window.handle(), mark) };
        }
        drop(collector.take());
    };
    if gathers {
        // It knows best when that was all. Nobody could send it anything before the mark was there.
        window.app().on_gathered.set(stop);
        return window.app().wait_for_more();
    }
    fn wait(window: &Rc<Window>, owner: u32, seen: Rc<Cell<u32>>, stop: Rc<dyn Fn()>) {
        let me = Rc::downgrade(window);
        window.app().ui.after(COLLECTING, owner, move || {
            let Some(window) = me.upgrade() else { return };
            if seen.replace(window.files_arrived()) == window.files_arrived() {
                stop()
            } else {
                wait(&window, owner, seen, stop)
            }
        });
    }
    wait(window, next_id(), Rc::default(), Rc::new(stop));
}

/// Takes "--name value" out of the arguments.
fn take(arguments: &mut Vec<OsString>, name: &str) -> Option<OsString> {
    let i = arguments.iter().position(|a| a == name).filter(|i| i + 1 < arguments.len())?;
    arguments.remove(i);
    Some(arguments.remove(i))
}

/// What goes wrong inside the program is written down beside the settings, for somebody who wants to report it.
pub fn keep_crash_log(program: &'static str) {
    std::panic::set_hook(Box::new(move |info| {
        let Some(folder) = local_folder() else { return };
        let file = folder.join("crash.log");
        let long = file.metadata().is_ok_and(|m| m.len() > 256 << 10);
        _ = std::fs::create_dir_all(folder);
        let mut options = std::fs::File::options();
        if let Ok(mut log) = options.create(true).append(!long).write(true).truncate(long).open(file) {
            let thread = std::thread::current();
            let name = thread.name().unwrap_or("").to_string();
            _ = writeln!(log, "{program} {}, thread \"{name}\": {info}", furl_engine::VERSION);
        }
    }));
}

/// What the uninstaller wants to have gone, for everybody and for this user.
fn clean_up(settings_file: Option<&Path>, below: Option<&str>) {
    let exe = own_path();
    // its files could not be deleted otherwise
    close_others(&exe);
    // nor these: Windows may give an Explorer of somebody else 40 seconds to let go of the library
    package::remove(&package_name(below), &exe, Duration::from_secs(60));
    for store in [Software::of_everybody(), Software::of_user()] {
        explorer::apply(&mut store.below(below), ExplorerWish::default(), &exe);
    }
    let mut settings = Settings::load(settings_file);
    if settings.old_records.iter().any(|r| !r.is_empty()) && explorer::are_free(&settings.old_records, &exe) {
        explorer::take_over(&mut Software::of_user().below(below), &mut settings.old_records);
        settings_file.map(|file| settings.save(file));
    }
    explorer::notify();
}
/// Waits a while for other windows of this program to close, which may have to ask somebody first.
fn close_others(exe: &Path) {
    let others = || -> Vec<u32> { running(exe).into_iter().filter(|&p| p != std::process::id()).collect() };
    ask_to_close(&others());
    for _ in 0..100 {
        if others().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
/// The installer's test must not take away the real one.
fn package_name(below: Option<&str>) -> String {
    format!("{}{}", package::NAME, if below.is_some() { ".Test" } else { "" })
}
/// What the installer wants, and the switches in the settings of an installed copy: always for everybody. `below`: another
/// place in the registry, for its test. Nothing if it is about something else.
fn for_everybody(verb: &str, more: &[OsString], settings: Option<&Path>, below: Option<&str>) -> Option<i32> {
    let more: Vec<&str> = more.iter().filter_map(|a| a.to_str()).collect();
    let wish = more.first().copied().unwrap_or("");
    let mut store = Software::of_everybody().below(below);
    Some(match verb {
        "--register" => {
            // "keep" after an update: this version may write more than the one before
            let any = || explorer::state_of_any_version(&store, &own_path());
            let wish = if wish == "keep" { any() } else { ExplorerWish::from_text(wish) };
            let done = explorer::apply(&mut store, wish, &own_path());
            // The package shows what is in the registry now. If Windows does not take it there is still the entry behind "Show more options".
            let (name, exe, menu) = (package_name(below), own_path(), done && wish.menu);
            let in_new_menu = menu && package::add(&name, &exe);
            if !menu {
                package::remove(&name, &exe, Duration::from_secs(5)); // it has nothing to show any more, so nobody has to wait
            }
            explorer::mark_archives(&mut store, &exe, in_new_menu);
            explorer::notify();
            i32::from(!done)
        }
        "--state" => old_copy::as_number(explorer::state_of_any_version(&store, &own_path())),
        "--leave-old-copy" => {
            // the test has a copy of another name
            let (entry, name) = if let [entry, name] = more[..] { (entry, name) } else { (ENTRY, "Furl") };
            let environment = below.map_or("Environment".into(), |key| format!("{key}\\Environment"));
            old_copy::leave_for_installer(entry, name, &Settings::load(settings), &environment)
        }
        "--clean-up" => {
            clean_up(settings, below);
            0
        }
        _ => return None,
    })
}

#[cfg(feature = "mock")]
fn make_updates(changed: Changed) -> Rc<dyn Updates> {
    dev::pretend_updates::PretendUpdates::new(changed, true)
}
#[cfg(not(feature = "mock"))]
fn make_updates(changed: Changed) -> Rc<dyn Updates> {
    Rc::new(update::updates::RealUpdates::new(changed))
}

fn run() -> i32 {
    let mut arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    let text = |a: &OsString| a.to_string_lossy().into_owned();
    #[cfg(feature = "dev")]
    if let Some(verb) = arguments.first().map(text)
        && let Some(code) = dev::run(&verb, &arguments[1..].iter().map(text).collect::<Vec<_>>())
    {
        return code;
    }
    // the extractor never comes here, and so has nothing of that in it
    let note = local_folder().map(|folder| folder.join("graphics card.txt"));
    furl_engine::allow_card(furl_engine::ProgramWithCard::GoesOn { note });
    // for trying things out without touching the real ones
    let settings = take(&mut arguments, "--settings").map(PathBuf::from).or_else(Settings::default_file);
    let warp = arguments.iter().position(|a| a == "--warp").map(|i| arguments.remove(i));
    let below = take(&mut arguments, "--below").as_ref().map(text);
    let verb = arguments.first().map(text).unwrap_or_default();
    let more = arguments.get(1..).unwrap_or_default();
    if let Some(code) = for_everybody(&verb, more, settings.as_deref(), below.as_deref()) {
        return code;
    }
    keep_crash_log("Furl");

    let mut collector = None;
    if matches!(&verb[..], "--create" | "--create-here") && arguments.len() > 1 {
        match Collector::of(&verb, &arguments[1..]) {
            Collected::First(first) => collector = Some(first),
            Collected::Sent => return 0,
            Collected::Alone => {}
        }
    }
    // Jobs keep every core busy on purpose; the window must stay smooth meanwhile. It uses next to nothing itself.
    _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
    let options =
        Options { software: warp.is_some(), settings, below, updates: Some(make_updates), ..Default::default() };
    let Some(window) = Window::create(options) else { return could_not_open("Furl") };
    window.app().run_command_line(&arguments);
    window.show_as_started();
    window.app().look_for_updates();
    if let Some(collector) = collector {
        collect(&window, collector, verb == "--create-here");
    }
    window.run();
    // What is still running has been told to stop. The window is gone already; nobody has to wait for that.
    window.app().close();
    drop(window);
    wait_for_all(Duration::from_secs(60));
    0
}

/// Furl in its window.
pub type Furl = core::app::App;
/// The window of Furl for one archive that another program gets from somewhere, until somebody closes it. That program uses it with nothing else of Furl around it (`App::show_from_elsewhere`). `begin`: what it does with its window before that can be seen.
pub fn show_from_elsewhere(name: &str, options: Options, begin: impl FnOnce(&Rc<Window>)) -> i32 {
    _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
    let Some(window) = Window::create(Options { is_of_another: true, ..options }) else { return could_not_open(name) };
    begin(&window);
    window.show_as_started();
    window.run();
    window.app().close();
    drop(window);
    wait_for_all(Duration::from_secs(60));
    0
}
/// Runs until the window is closed, and ends the process.
pub fn main() -> ! {
    furl_engine::load_nothing_from_current_folder();
    if EXTRACTOR {
        // the same for libraries that are only loaded later, see resources.rs
        _ = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
    }
    start("Furl", if EXTRACTOR { extractor::run } else { run })
}
/// Runs what has a window, and ends the process with what comes of that.
pub fn start(name: &str, run: impl FnOnce() -> i32) -> ! {
    if let Err(e) = unsafe { OleInitialize(None) } {
        complain(name, &format!("{name} cannot start: {}", e.message()));
        std::process::exit(1);
    }
    let code = run();
    unsafe { OleUninitialize() };
    std::process::exit(code);
}
/// What the program ends with then.
pub fn could_not_open(name: &str) -> i32 {
    complain(name, &format!("{name} could not open its window. Restart Windows and try again."));
    1
}
/// Without a window of our own.
fn complain(name: &str, text: &str) {
    unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(name), MB_ICONERROR) };
}
