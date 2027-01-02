//! Furl Backup as services of Windows, and what these need to know of the PC. Nothing in here can be tried without a PC that may be spoiled: that is a virtual one.
//!
//! There are two. The one that makes the backups runs as the system, because it has to read every file. The other one keeps the backups of other PCs. Whatever comes from the network goes there, so it has an account of its own that can write
//! to the folder with the backups and to nothing else. The first one starts it, and only that one may tell it anything.
use std::ffi::OsString;
use std::io;
use std::net::{Ipv4Addr, TcpListener, UdpSocket};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use furl_app::shell::processes::running;
use furl_app::update::installer::installed_folder;
use furl_app::update::updates::RealUpdates;
use furl_engine::{Rank, StopToken, VERSION, local_date};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::Services::*;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::core::PWSTR;

use crate::changes::Starts;
use crate::drivers::text_in;
use crate::events::{self, number_of_this_start};
use crate::find;
use crate::host::Host;
use crate::keeper::Now;
use crate::locked::{are_all_ours, is_safe_for_programs, lock_up};
use crate::log;
use crate::model::{self, Answer, Backend, Keeps, View};
use crate::network::PORT;
use crate::office::{Around, Neighbour, Office, time};
use crate::pipe::{Desk, NAME, Pipe, SERVER as SERVER_NAME, listen, stop_listening};
use crate::renew::Renewal;
use crate::service::Traces;
use crate::store::{self, Store};
use crate::tell::{sessions, tell};
use crate::tray;
use crate::when::MINUTE;

/// What Windows calls them. The names never change, or an update would leave the old ones behind.
pub const SERVICE: &str = "FurlBackup";
pub const SERVER: &str = "FurlBackupServer";
pub const AS_SERVICE: &str = "--service";
pub const AS_SERVER: &str = "--server";
/// For the first one if Setup starts it: everybody who is signed in gets the icon. Later, Windows starts that whenever somebody signs in.
const WITH_ICONS: &str = "--with-icons";
/// Windows waits for so long when it shuts down.
const MOST_TO_STOP: Duration = Duration::from_secs(20);

fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}
fn last<T>() -> io::Result<T> {
    Err(io::Error::last_os_error())
}
fn check(done: i32) -> io::Result<()> {
    if done == 0 { last() } else { Ok(()) }
}

// ---- as a service

/// Set as soon as Windows wants the service to end.
#[derive(Default)]
pub struct Stop {
    /// For whatever the engine does meanwhile.
    pub token: Arc<StopToken>,
    is_over: Mutex<bool>,
    changed: Condvar,
    /// Windows is shutting down. Otherwise somebody only ends the service.
    pub is_shutdown: AtomicBool,
}
impl Stop {
    fn now(&self) {
        self.token.stop();
        *self.is_over.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.changed.notify_all();
    }
    /// Waits for so long. True if it is over.
    pub fn wait(&self, time: Duration) -> bool {
        let is_over = self.is_over.lock().unwrap_or_else(PoisonError::into_inner);
        let waited = self.changed.wait_timeout_while(is_over, time, |is_over| !*is_over);
        *waited.unwrap_or_else(PoisonError::into_inner).0
    }
}
/// What the service does until it has to stop. `words`: those with which somebody has started it.
type Body = fn(words: &[OsString], stop: &Stop);
static BODY: OnceLock<(&str, Body)> = OnceLock::new();
static STOP: OnceLock<Stop> = OnceLock::new();

/// Runs this process as a service. An error if it was not Windows that has started it as one.
pub fn run(name: &'static str, body: Body) -> io::Result<()> {
    let (mut wide_name, _) = (wide(name), BODY.set((name, body)));
    let table = [
        SERVICE_TABLE_ENTRYW { lpServiceName: wide_name.as_mut_ptr(), lpServiceProc: Some(main_of_service) },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    check(unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) })
}
unsafe extern "system" fn main_of_service(count: u32, words: *mut PWSTR) {
    let Some((name, body)) = BODY.get() else { return };
    let stop = STOP.get_or_init(Stop::default);
    let handle = unsafe { RegisterServiceCtrlHandlerExW(wide(name).as_ptr(), Some(told), null_mut()) };
    if handle.is_null() {
        return;
    }
    let tell = |state: SERVICE_STATUS_CURRENT_STATE| unsafe {
        let is_running = state == SERVICE_RUNNING;
        let status = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: if is_running { SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_PRESHUTDOWN } else { 0 },
            dwWin32ExitCode: NO_ERROR,
            dwWaitHint: if is_running { 0 } else { MOST_TO_STOP.as_millis() as u32 },
            ..Default::default()
        };
        SetServiceStatus(handle, &status);
    };
    tell(SERVICE_RUNNING);
    // the first one is the name of the service
    let words: Vec<OsString> = (1..count as usize).map(|i| unsafe { text_at(*words.add(i)) }).collect();
    // it must not end without a word, or Windows would wait for it
    let _ = std::panic::catch_unwind(|| body(&words, stop));
    tell(SERVICE_STOPPED);
}
unsafe extern "system" fn told(what: u32, _: u32, _: *mut core::ffi::c_void, _: *mut core::ffi::c_void) -> u32 {
    match what {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_PRESHUTDOWN => {
            let stop = STOP.get_or_init(Stop::default);
            if what == SERVICE_CONTROL_PRESHUTDOWN {
                stop.is_shutdown.store(true, Ordering::SeqCst);
            }
            stop.now();
            NO_ERROR
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR,
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    }
}
unsafe fn text_at(text: *const u16) -> OsString {
    let length = (0..).take_while(|i| unsafe { *text.add(*i) } != 0).count();
    OsString::from_wide(unsafe { std::slice::from_raw_parts(text, length) })
}

// ---- what the service knows of the PC

pub fn now() -> Now {
    let mut power = SYSTEM_POWER_STATUS::default();
    let is_known = unsafe { GetSystemPowerStatus(&mut power) } != 0;
    // 255 is for a PC that doesn't know, and that one has no battery
    let on_battery = is_known && power.ACLineStatus == 0;
    Now {
        time: time(),
        on_for: unsafe { GetTickCount64() }.saturating_mul(10_000),
        on_battery,
        is_anybody_there: !sessions().is_empty(),
    }
}

/// The folder with the settings of the service. Whoever can write there decides what the service does with its rights, so that is the system and administrators alone.
///
/// On every PC anybody may make a folder in "ProgramData". So if somebody was there first, this one isn't used.
pub fn settings_folder() -> io::Result<PathBuf> {
    let base = std::env::var_os("ProgramData").ok_or(io::ErrorKind::NotFound)?;
    let path = PathBuf::from(base).join("Furl Backup");
    // also if it is there already: a copy of it that an administrator has put there lets everybody make files in it
    match lock_up(&path, &[], &[], true).and_then(|_| are_all_ours(&path)) {
        Ok(true) => Ok(path),
        Ok(false) => {
            let why = format!(
                "Somebody without administrator rights has put files into {}. Rename this folder, restart this PC and set up your backups again. Give them new names, as the old ones are taken. The backups you have stay where they are.",
                path.display()
            );
            Err(io::Error::new(io::ErrorKind::PermissionDenied, why))
        }
        // that is ours, and in words for people
        Err(e) if e.raw_os_error().is_none() => Err(io::Error::new(e.kind(), format!("{e} Then restart this PC."))),
        Err(e) => Err(e),
    }
}

// ---- the other service

/// Who the server is for Windows: an account that exists because there is a service of that name.
pub fn account_of_server() -> io::Result<Vec<u8>> {
    let (name, mut size, mut more, mut kind) = (wide(format!(r"NT SERVICE\{SERVER}")), 0, 0, 0);
    unsafe {
        LookupAccountNameW(null(), name.as_ptr(), null_mut(), &mut size, null_mut(), &mut more, &mut kind);
        let (mut sid, mut domain) = (vec![0u8; size as usize], vec![0u16; more as usize]);
        let (to, domain) = (sid.as_mut_ptr().cast(), domain.as_mut_ptr());
        check(LookupAccountNameW(null(), name.as_ptr(), to, &mut size, domain, &mut more, &mut kind))?;
        Ok(sid)
    }
}
/// The same as text.
fn text_of(account: &[u8]) -> io::Result<String> {
    let mut text = null_mut();
    unsafe {
        check(ConvertSidToStringSidW(account.as_ptr().cast_mut().cast(), &mut text))?;
        let name = text_at(text).to_string_lossy().into_owned();
        LocalFree(text.cast());
        Ok(name)
    }
}
/// Starts the server, which keeps the backups of other PCs in this folder from now on. `reader`: who may read them besides administrators.
pub fn start_server(folder: &Path, reader: &str) -> io::Result<()> {
    lock_up(folder, &[reader], &[&text_of(&account_of_server()?)?], true)?;
    stop_server()?;
    let service = Service::open(SERVER, SERVICE_START | SERVICE_QUERY_STATUS)?;
    // Windows puts the name of the service in front of it
    let word = wide(folder);
    check(unsafe { StartServiceW(service.0, 1, &word.as_ptr()) })?;
    service.wait_for(SERVICE_RUNNING)?;
    let_others_in(true)
}
pub fn stop_server() -> io::Result<()> {
    let_others_in(false)?;
    let service = Service::open(SERVER, SERVICE_STOP | SERVICE_QUERY_STATUS)?;
    service.stop()
}
/// Opens the firewall for the server alone, in networks at home and at work, or closes it again.
fn let_others_in(on: bool) -> io::Result<()> {
    let root = std::env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?;
    let netsh = |words: &[&str]| {
        const NO_WINDOW: u32 = 0x0800_0000;
        let mut command = Command::new(Path::new(&root).join(r"System32\netsh.exe"));
        command.args(["advfirewall", "firewall"]).args(words).creation_flags(NO_WINDOW);
        command.output().map(|x| x.status.success())
    };
    // it says no if there is none
    _ = netsh(&["delete", "rule", "name=Furl Backup Server"])?;
    if on {
        let (port, service) = (format!("localport={PORT}"), format!("service={SERVER}"));
        let program = format!("program={}", std::env::current_exe()?.display());
        // one for backups, and one for whoever asks where the server is
        for protocol in ["protocol=TCP", "protocol=UDP"] {
            let words = ["add", "rule", "name=Furl Backup Server", "dir=in", "action=allow", "profile=private,domain"];
            if !netsh(&[&words[..], &[protocol, &port, &service, &program]].concat())? {
                return Err(io::Error::other("The Windows firewall didn't let the backup server in."));
            }
        }
    }
    Ok(())
}

// ---- for the installer

struct Service(SC_HANDLE);
impl Drop for Service {
    fn drop(&mut self) {
        unsafe { CloseServiceHandle(self.0) };
    }
}
impl Service {
    fn manager(rights: u32) -> io::Result<Self> {
        let all = unsafe { OpenSCManagerW(null(), null(), rights) };
        if all.is_null() { last() } else { Ok(Self(all)) }
    }
    fn open(name: &str, rights: u32) -> io::Result<Self> {
        let all = Self::manager(SC_MANAGER_CONNECT)?;
        let one = unsafe { OpenServiceW(all.0, wide(name).as_ptr(), rights) };
        if one.is_null() { last() } else { Ok(Self(one)) }
    }
    fn state(&self) -> io::Result<u32> {
        let mut status = SERVICE_STATUS::default();
        check(unsafe { QueryServiceStatus(self.0, &mut status) })?;
        Ok(status.dwCurrentState)
    }
    fn wait_for(&self, state: u32) -> io::Result<()> {
        let until = Instant::now() + 2 * MOST_TO_STOP;
        while self.state()? != state {
            if Instant::now() > until {
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }
    fn stop(&self) -> io::Result<()> {
        let mut status = SERVICE_STATUS::default();
        if unsafe { ControlService(self.0, SERVICE_CONTROL_STOP, &mut status) } == 0 {
            let why = io::Error::last_os_error();
            return match why.raw_os_error().map(|x| x as u32) {
                Some(ERROR_SERVICE_NOT_ACTIVE) => Ok(()),
                // it is starting or ending just now
                Some(ERROR_SERVICE_CANNOT_ACCEPT_CTRL) => self.wait_for(SERVICE_STOPPED),
                _ => Err(why),
            };
        }
        self.wait_for(SERVICE_STOPPED)
    }
}
/// What `install` ends with if people without administrator rights can change the folder of the program, or have made that for the settings. The installer has words for both (`installer/Furl.iss`).
const PROGRAM_NOT_SAFE: i32 = 0x2000_0001;
const SETTINGS_NOT_SAFE: i32 = 0x2000_0002;
/// What `remove` ends with if Windows has neither of the services any more, but one of them still runs. The installer has words for that as well.
const STILL_RUNS: i32 = 0x2000_0003;
/// Enters both services, or tells Windows where the program lies now, and starts the first one. Only administrators can do that.
pub fn install() -> io::Result<()> {
    let program = std::env::current_exe()?;
    if !is_safe_for_programs(program.parent().unwrap_or(&program))? {
        return Err(io::Error::from_raw_os_error(PROGRAM_NOT_SAFE));
    }
    settings_folder()
        .map_err(|e| if e.raw_os_error().is_some() { e } else { io::Error::from_raw_os_error(SETTINGS_NOT_SAFE) })?;
    for (name, shown, about, word, account, start) in [
        (
            SERVICE,
            "Furl Backup",
            "Backs up your drives and folders on a schedule.",
            AS_SERVICE,
            None,
            SERVICE_AUTO_START,
        ),
        (
            SERVER,
            "Furl Backup Server",
            "Keeps the backups of your other PCs, if you turn that on in Furl Backup.",
            AS_SERVER,
            Some(format!(r"NT SERVICE\{SERVER}")),
            SERVICE_DEMAND_START,
        ),
    ] {
        let all = Service::manager(SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE)?;
        // in quotes, or Windows would take "C:\Program.exe" if there is one
        let path = wide(format!("\"{}\" {word}", program.display()));
        let (wide_name, shown, account) = (wide(name), wide(shown), account.map(wide));
        let account = account.as_ref().map_or(null(), |x| x.as_ptr());
        let (kind, trouble) = (SERVICE_WIN32_OWN_PROCESS, SERVICE_ERROR_NORMAL);
        let service = unsafe {
            CreateServiceW(
                all.0,
                wide_name.as_ptr(),
                shown.as_ptr(),
                SERVICE_ALL_ACCESS,
                kind,
                start,
                trouble,
                path.as_ptr(),
                null(),
                null_mut(),
                null(),
                account,
                null(),
            )
        };
        let service = if service.is_null() {
            let why = io::Error::last_os_error();
            if why.raw_os_error() != Some(ERROR_SERVICE_EXISTS as i32) {
                return Err(why);
            }
            let old = Service::open(name, SERVICE_ALL_ACCESS)?;
            check(unsafe {
                let (none, shown) = (null(), shown.as_ptr());
                ChangeServiceConfigW(
                    old.0,
                    kind,
                    start,
                    trouble,
                    path.as_ptr(),
                    none,
                    null_mut(),
                    none,
                    account,
                    none,
                    shown,
                )
            })?;
            old
        } else {
            Service(service)
        };
        let mut about = wide(about);
        service.set(SERVICE_CONFIG_DESCRIPTION, &SERVICE_DESCRIPTIONW { lpDescription: about.as_mut_ptr() })?;
        if name == SERVER {
            // none of those that Windows would give it otherwise
            let mut only = wide("SeChangeNotifyPrivilege");
            only.push(0);
            let only = SERVICE_REQUIRED_PRIVILEGES_INFOW { pmszRequiredPrivileges: only.as_mut_ptr() };
            service.set(SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO, &only)?;
        } else {
            // If it crashes Windows starts it again. The other one is started by this one, as only that knows the folder.
            let mut again = SC_ACTION { Type: SC_ACTION_RESTART, Delay: 60_000 };
            let on_failure = SERVICE_FAILURE_ACTIONSW {
                dwResetPeriod: 24 * 60 * 60,
                cActions: 1,
                lpsaActions: &mut again,
                ..Default::default()
            };
            service.set(SERVICE_CONFIG_FAILURE_ACTIONS, &on_failure)?;
            service.set(
                SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
                &SERVICE_DELAYED_AUTO_START_INFO { fDelayedAutostart: 1 },
            )?;
            tray::start_at_sign_in(Some(&program));
            let word = wide(WITH_ICONS);
            let started = check(unsafe { StartServiceW(service.0, 1, &word.as_ptr()) });
            if let Err(why) = started
                && why.raw_os_error() != Some(ERROR_SERVICE_ALREADY_RUNNING as i32)
            {
                return Err(why);
            }
        }
    }
    Ok(())
}
impl Service {
    fn set<T>(&self, what: SERVICE_CONFIG, to: &T) -> io::Result<()> {
        check(unsafe { ChangeServiceConfig2W(self.0, what, std::ptr::from_ref(to).cast()) })
    }
}
/// Before an update replaces the program. `install` starts the first service again, and that one the other if it was there.
pub fn stop() -> io::Result<()> {
    tray::send_all_away();
    // the first one would start the other again
    [SERVICE, SERVER].into_iter().try_for_each(stop_one)
}
fn stop_one(name: &str) -> io::Result<()> {
    with(name, SERVICE_STOP | SERVICE_QUERY_STATUS, Service::stop)
}
/// Does nothing if there is no such service.
fn with(name: &str, rights: u32, act: impl FnOnce(&Service) -> io::Result<()>) -> io::Result<()> {
    match Service::open(name, rights) {
        Err(e) if e.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) => Ok(()),
        service => act(&service?),
    }
}
/// Takes both out of Windows, and ends everything that runs of this program. Settings and backups stay.
pub fn remove() -> io::Result<()> {
    // so that nobody gets another icon meanwhile
    tray::start_at_sign_in(None);
    let delete = |name: &str| with(name, SERVICE_ALL_ACCESS, |x| check(unsafe { DeleteService(x.0) }));
    let done = take_out(&stop_one, &delete, &|| let_others_in(false));
    if let Ok(program) = std::env::current_exe() {
        tray::end_all(&program);
    }
    done
}
/// Whatever goes wrong on the way, the rest still goes. An error says at the end what is left: a service, or only one that hasn't ended.
fn take_out(
    stop: &dyn Fn(&str) -> io::Result<()>, delete: &dyn Fn(&str) -> io::Result<()>, close: &dyn Fn() -> io::Result<()>,
) -> io::Result<()> {
    // the first one would start the other again
    let all = [SERVICE, SERVER];
    let stopped = all.map(stop);
    let closed = close();
    // Windows deletes one that still runs as soon as it has ended
    let deleted = all.map(delete);
    deleted.into_iter().collect::<io::Result<()>>()?;
    if stopped.iter().any(Result::is_err) {
        return Err(io::Error::from_raw_os_error(STILL_RUNS));
    }
    closed
}

// ---- what the two do

/// The server as the other service sees it.
struct ServerHere;
impl ServerHere {
    fn pipe() -> Option<Pipe> {
        account_of_server().ok().map(Pipe::to_server)
    }
}
impl Backend for ServerHere {
    fn look(&self) -> Option<View> {
        Self::pipe()?.look()
    }
    fn act(&self, command: model::Command) -> Answer {
        Self::pipe().map_or_else(|| Answer::No("The backup server isn't installed.".into()), |x| x.act(command))
    }
}
impl Neighbour for ServerHere {
    fn start(&self, folder: &Path, reader: &str) -> Result<(), String> {
        start_server(folder, reader).map_err(|e| format!("The backup server doesn't start: {e}"))
    }
    fn stop(&self) -> Result<(), String> {
        stop_server().map_err(|e| format!("The backup server doesn't stop: {e}"))
    }
}
/// Answers the window in a thread of its own, and does something else meanwhile.
fn answer_while(name: &str, desk: &Arc<impl Desk>, stop: &Stop, act: impl FnOnce()) {
    let is_over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            // if another program has a pipe of this name, that one may go away
            while listen(name, desk, &is_over).is_err() && !stop.wait(Duration::from_secs(10)) {}
        });
        act();
        stop_listening(name, &is_over);
    });
}
/// The first line in the log after each start: which program this is, and where it runs.
fn note_begin(who: &str) {
    let built = std::env::current_exe().and_then(|x| x.metadata()?.modified()).ok();
    let built = built.and_then(|x| x.elapsed().ok()).and_then(|ago| local_date(time() - ago.as_nanos() as u64 / 100));
    let [year, month, day, hour, minute] = built.unwrap_or_default();
    let windows = text_in(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "CurrentBuildNumber").unwrap_or_default();
    let processors = std::thread::available_parallelism().map_or(0, |x| x.get());
    log::note(&format!(
        "{who} {VERSION} begins, built {year}-{month:02}-{day:02} {hour:02}:{minute:02}, Windows {windows}, {processors} processors, on for {} min",
        now().on_for / MINUTE
    ));
}
/// For the log: a PC that was asleep explains a lot, and so does a clock that was wrong, or a battery.
fn note_time(last: u64, now: &Now) {
    if now.time > last + MINUTE {
        log::note(&format!("nothing for {} min, so this PC was asleep or had no time", (now.time - last) / MINUTE));
    } else if last > now.time + MINUTE {
        log::note(&format!("the clock of this PC went back by {} min", (last - now.time) / MINUTE));
    }
    log::note_change("power", if now.on_battery { "this PC runs on its battery" } else { "this PC is plugged in" });
}
/// In a message to everybody who is there, and in the log.
fn say(news: &[String]) {
    for text in news {
        log::note(&format!("says to people, {text}"));
        tell(text);
    }
}
/// Makes the backups of this PC.
pub fn back_up_this_pc(words: &[OsString], stop: &Stop) {
    if words.iter().any(|x| x == WITH_ICONS) {
        tray::show_to_all();
    }
    let begin = |folder: &Path| -> Result<_, store::Trouble> {
        let (program, pc) = (std::env::current_exe()?, std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into()));
        let new = format!("{:032x}", crate::office::some_number());
        let mut starts = Starts::begin(folder, number_of_this_start(), events::session(), new);
        starts.compare(&events::positions());
        let traces = Traces {
            starts,
            newest: events::newest,
            since: events::since,
            is_over: events::is_over,
            noted: events::noted,
        };
        crate::service::Service::new(Store::new(folder), &program, &pc, true, time())
            .map(|x| x.with(traces))
            .inspect_err(|why| log::note(&format!("can't make any backups, {why:?}")))
    };
    let office = match settings_folder() {
        Ok(folder) => {
            log::begin(&folder, "Furl Backup log.txt");
            note_begin("Furl Backup");
            // whatever is wrong with the backups of this PC, those of the others go on
            Office::new(begin(&folder), Around::REAL)
                .with_server(Store::new(&folder), Arc::new(ServerHere))
                .with_sticks(Store::new(&folder))
        }
        Err(why) => Office::new(Err(store::Trouble::Disk(why)), Around::REAL),
    };
    let office = Arc::new(office);
    answer_while(NAME, &office, stop, || {
        let its = office.clone();
        // a server that doesn't answer keeps nobody waiting but this thread, and that one ends with the process
        std::thread::spawn(crate::make::clean_up);
        std::thread::spawn(move || {
            loop {
                its.ask_servers();
                std::thread::sleep(Duration::from_secs(10));
            }
        });
        // The other service can take a minute to start, or hang, and the backups of this PC go on meanwhile. This thread ends with the process as well.
        let (its, ends) = (office.clone(), stop.token.clone());
        std::thread::spawn(move || {
            while !ends.stopped() {
                say(&its.watch_server(now().is_anybody_there));
                std::thread::sleep(Duration::from_secs(60));
            }
        });
        // The installer starts the programs that are there already, with all rights. If everybody can change these, Furl is updated by people.
        let is_safe = installed_folder().is_some_and(|x| is_safe_for_programs(&x).unwrap_or(false));
        let folder = settings_folder().ok().filter(|_| is_safe);
        let mut updates = folder.map(|x| Renewal::new(Box::new(RealUpdates::of_service(x.join("Updates")))));
        let (mut round, mut last) = (0u32, time());
        loop {
            let now = now();
            note_time(std::mem::replace(&mut last, now.time), &now);
            let news = office.news(now);
            if round.is_multiple_of(30)
                && let Some(updates) = &mut updates
            {
                updates.step(office.seen(now.time, nobody_uses_furl()));
                let update = updates.update();
                log::note_change("update", &format!("the newer version of Furl is {update:?}"));
                office.note_update(update);
            }
            say(&news);
            round = round.wrapping_add(1);
            if stop.wait(Duration::from_secs(2)) {
                break;
            }
        }
        office.end();
        if stop.is_shutdown.load(Ordering::SeqCst) {
            office.note_shutdown(number_of_this_start());
        }
        log::note("Furl Backup ends");
    });
}
/// The installer would end these in the middle of something.
fn nobody_uses_furl() -> bool {
    let Some(folder) = installed_folder() else { return false };
    ["FurlApp.exe", "furl.exe"].iter().all(|name| running(&folder.join(name)).is_empty())
}
/// Keeps the backups of other PCs in the folder that the other service has said.
pub fn keep_backups(words: &[OsString], stop: &Stop) {
    // Without one it was somebody else who has started this.
    let Some(folder) = words.first().map(PathBuf::from).filter(|x| x.is_absolute()) else { return };
    furl_engine::set_priority(Rank::Lowest, Rank::Low);
    log::begin(&folder, "Furl Backup Server log.txt");
    note_begin("Furl Backup Server");
    let door = TcpListener::bind((Ipv4Addr::UNSPECIFIED, PORT)).map_err(|e| format!("Other PCs can't connect: {e}"));
    match door.and_then(|door| Host::open(&folder, door)) {
        Ok(host) => std::thread::scope(|scope| {
            scope.spawn(|| {
                let name = std::env::var("COMPUTERNAME").unwrap_or_default();
                // without it people have to type the address, and that works as well
                UdpSocket::bind((Ipv4Addr::UNSPECIFIED, PORT))
                    .and_then(|door| find::answer(&door, &name, PORT, || stop.wait(Duration::ZERO)))
            });
            answer_while(SERVER_NAME, &host, stop, || {
                while !stop.wait(Duration::from_secs(60)) {
                    host.look_after(time(), &stop.token);
                }
                host.end();
            });
        }),
        Err(why) => {
            log::note(&format!("can't keep any backups, {why}"));
            let desk = Arc::new(Closed { folder, why });
            answer_while(SERVER_NAME, &desk, stop, || while !stop.wait(Duration::from_secs(60)) {});
        }
    }
}
/// A server that can't do anything, and says why.
struct Closed {
    folder: PathBuf,
    why: String,
}
impl Desk for Closed {
    fn look(&self, may_change: bool) -> View {
        let (folder, problem) = (self.folder.to_string_lossy().into_owned(), Some(self.why.clone()));
        View { keeps: Some(Keeps { folder, problem, ..Default::default() }), may_change, ..Default::default() }
    }
    fn act(&self, _: model::Command, _: &str) -> Answer {
        Answer::No(self.why.clone())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// One that hangs keeps nothing else in Windows, and whoever has asked for it hears what is left.
    #[test]
    fn whatever_goes_wrong_the_rest_goes() {
        let no = || Err(io::Error::from_raw_os_error(5));
        for (hangs, stays, code) in [
            ("", "", None),
            (SERVICE, "", Some(STILL_RUNS)),
            (SERVER, "", Some(STILL_RUNS)),
            (SERVICE, SERVICE, Some(5)),
        ] {
            let did = std::cell::RefCell::new(Vec::new());
            let note = |what: &str, name: &str, fails: &str| {
                did.borrow_mut().push(format!("{what} {name}"));
                if name == fails { no() } else { Ok(()) }
            };
            let done =
                take_out(&|x| note("stop", x, hangs), &|x| note("delete", x, stays), &|| note("close", "firewall", ""));
            assert_eq!(done.err().and_then(|e| e.raw_os_error()), code, "{hangs} {stays}");
            let all = [
                "stop FurlBackup",
                "stop FurlBackupServer",
                "close firewall",
                "delete FurlBackup",
                "delete FurlBackupServer",
            ];
            assert_eq!(*did.borrow(), all, "{hangs} {stays}");
        }
    }
    #[test]
    fn what_this_pc_says() {
        let now = now();
        assert!(now.on_for > 0 && now.time.abs_diff(time()) < 10_000_000);
        let stop = Stop::default();
        assert!(!stop.wait(Duration::from_millis(1)));
        stop.now();
        assert!(stop.wait(Duration::from_secs(1000)) && stop.token.stopped());
    }
}
