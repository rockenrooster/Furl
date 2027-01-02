//! The icon beside the clock, in the name of whoever is signed in and without administrator rights: a process of its own that asks the service how things are, as the window does. The backups never depend on it.
//!
//! What it says and offers is decided in `window::tray`. In here is only what Windows wants for that.
use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use furl_app::base::words;
use furl_app::core::settings::Settings;
use furl_app::shell::platform::ask_administrator;
use furl_app::shell::processes::running;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::{PCWSTR, w};

use crate::model::{Answer, Backend, Command, View};
use crate::pipe::Pipe;
use crate::tell;
use crate::window::tray::{self as said, Does, Entry, Failed, Sign};
use crate::window::{self, SETTINGS};

pub const TRAY: &str = "--tray";
/// One thing that takes administrator rights, with nothing to see: the number of a backup, and "on" or "off".
pub const PAUSE: &str = "--pause";
/// What that ends with.
const SILENT: u32 = 2;
const REFUSED: u32 = 3;
/// Behind it if Setup has just put the program there, and nobody has signed in or turned it on.
const AFTER_SETUP: &str = "--after-setup";
const CLASS: PCWSTR = w!("FurlBackupIcon");
const FROM_ICON: u32 = WM_APP + 1;
const NEWS: u32 = WM_APP + 2;
/// The same as `NIN_SELECT`, with the keyboard. That name is missing in windows-sys.
const NIN_KEYSELECT: u32 = NIN_SELECT + 1;
/// Since version 4 of these messages, Windows says where a menu belongs, and the keyboard works as well.
const VERSION: u32 = NOTIFYICON_VERSION_4;
/// Whoever was there before gets so long to go, and an installer waits so long for the icon.
const TO_GO: Duration = Duration::from_secs(10);

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    text.as_ref().encode_wide().chain([0]).collect()
}
fn owned(handle: HANDLE) -> Option<OwnedHandle> {
    (!handle.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(handle) })
}

// ---- the switch, for each person

pub fn is_on(file: Option<&Path>) -> bool {
    Settings::load(file).backup_icon
}
/// False if it couldn't be saved.
fn save(file: &Path, on: bool) -> bool {
    let mut before = Settings::load(Some(file));
    let after = Settings { backup_icon: on, ..before.clone() };
    after.save_changes(&mut before, file)
}
/// For the window: remembers it, and takes away an icon that is there. To start one is up to whoever asks. False if it couldn't be saved.
pub fn switch(file: &Path, on: bool) -> bool {
    let is_saved = save(file, on);
    if is_saved && !on {
        unsafe {
            let there = FindWindowW(CLASS, null());
            if !there.is_null() {
                PostMessageW(there, WM_CLOSE, 0, 0);
            }
        }
    }
    is_saved
}

// ---- for Setup, with administrator rights

const AT_SIGN_IN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const NAME: PCWSTR = w!("Furl Backup");
/// Windows starts it for everybody who signs in, or not any more. The backups go on without it, so nobody has to hear if that fails.
pub fn start_at_sign_in(program: Option<&Path>) {
    unsafe {
        match program {
            Some(program) => {
                let line = wide(format!("\"{}\" {TRAY}", program.display()));
                let size = size_of_val(&line[..]) as u32;
                RegSetKeyValueW(HKEY_LOCAL_MACHINE, AT_SIGN_IN, NAME, REG_SZ, line.as_ptr().cast(), size);
            }
            None => _ = RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, AT_SIGN_IN, NAME),
        }
    }
}
/// Somebody has switched it off in the Task Manager or in the settings of Windows. An update mustn't bring it back.
fn is_off_in_windows() -> bool {
    let key = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");
    [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER].into_iter().any(|root| {
        let (mut value, mut size) = ([0u8; 12], 12);
        let to = value.as_mut_ptr().cast();
        let read = unsafe { RegGetValueW(root, key, NAME, RRF_RT_REG_BINARY, null_mut(), to, &mut size) };
        read == ERROR_SUCCESS && value[0] & 1 != 0
    })
}
/// In the service, which Setup has just started: for everybody who is signed in. Setup itself may run as the system, and then it couldn't do that.
pub fn show_to_all() {
    for session in tell::signed_in() {
        _ = tell::start_in(session, &format!("{TRAY} {AFTER_SETUP}"));
    }
}
fn name_of_bell(process: u32) -> Vec<u16> {
    wide(format!(r"Global\FurlBackupIcon-{process}"))
}
/// The session that it runs in, which is 0 for services. None if it's gone.
fn session_of(process: u32) -> Option<u32> {
    let mut session = 0;
    (unsafe { ProcessIdToSessionId(process, &mut session) } != 0).then_some(session)
}
/// The processes of this program that people have: never this one, and never the services, the backups and the tests, which Windows keeps in session 0. Anybody can make an event that is called like the bell of any process, so a bell alone says nothing.
fn of_people(program: &Path) -> Vec<u32> {
    let mut all = running(program);
    all.retain(|x| *x != std::process::id() && session_of(*x).is_some_and(|session| session != 0));
    all
}
fn rings_at(process: u32) -> bool {
    unsafe {
        let bell = owned(OpenEventW(EVENT_MODIFY_STATE, 0, name_of_bell(process).as_ptr()));
        bell.is_some_and(|bell| SetEvent(bell.as_raw_handle()) != 0)
    }
}
/// Takes the icons of everybody away, as the program is about to be replaced. Their windows belong to other people and lie on other desktops, which no message reaches.
pub fn send_all_away() {
    let Ok(program) = std::env::current_exe() else { return };
    let all: Vec<u32> = of_people(&program).into_iter().filter(|x| rings_at(*x)).collect();
    end(&all, TO_GO);
}
/// Before the program is removed: no process of anybody stays, whatever it shows, or its file would stay as well. Nobody asks the windows first, as people want to be rid of all of it.
pub fn end_all(program: &Path) {
    // somebody may just be starting one
    for _ in 0..3 {
        let all = of_people(program);
        if all.is_empty() {
            return;
        }
        let (icons, others): (Vec<u32>, Vec<u32>) = all.into_iter().partition(|x| rings_at(*x));
        end(&others, Duration::ZERO);
        // the icon takes itself out of the taskbar if it gets the time for that
        end(&icons, Duration::from_secs(3));
    }
}
/// Waits for so long until these have ended, and then ends them.
fn end(processes: &[u32], patience: Duration) {
    let open = |x: &u32| owned(unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, *x) });
    let all: Vec<OwnedHandle> = processes.iter().filter_map(open).collect();
    let until = Instant::now() + patience;
    for there in all {
        let left = until.saturating_duration_since(Instant::now()).as_millis() as u32;
        unsafe {
            if WaitForSingleObject(there.as_raw_handle(), left) != WAIT_OBJECT_0 {
                TerminateProcess(there.as_raw_handle(), 0);
                WaitForSingleObject(there.as_raw_handle(), 2000);
            }
        }
    }
}
/// What `send_all_away` rings. Only whoever runs this, administrators and the system can.
fn bell() -> Option<OwnedHandle> {
    let (who, mut rights) = (w!("D:P(A;;GA;;;OW)(A;;GA;;;SY)(A;;GA;;;BA)"), null_mut());
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(who, SDDL_REVISION_1, &mut rights, null_mut()) == 0 {
            return None;
        }
        let size = size_of::<SECURITY_ATTRIBUTES>() as u32;
        let who = SECURITY_ATTRIBUTES { nLength: size, lpSecurityDescriptor: rights, bInheritHandle: 0 };
        let made = CreateEventW(&who, 1, 0, name_of_bell(std::process::id()).as_ptr());
        LocalFree(rights);
        owned(made)
    }
}

// ---- how much it stands in the way

/// As little as Windows can do: nobody waits for it.
fn hurry(on: bool) {
    let (mode, class) = if on {
        (PROCESS_MODE_BACKGROUND_END, NORMAL_PRIORITY_CLASS)
    } else {
        (PROCESS_MODE_BACKGROUND_BEGIN, IDLE_PRIORITY_CLASS)
    };
    unsafe {
        SetPriorityClass(GetCurrentProcess(), mode);
        SetPriorityClass(GetCurrentProcess(), class);
    }
}
/// What people see and wait for, such as the menu. What is started in there has that as well.
fn in_a_hurry<T>(act: impl FnOnce() -> T) -> T {
    hurry(true);
    let done = act();
    hurry(false);
    done
}

// ---- the icon

enum Ask {
    Look,
    Send(Command, &'static str),
    Pause { id: u32, on: bool },
}
/// What the service has said last, if it has answered.
type Heard = Arc<Mutex<Option<Option<View>>>>;

struct Tray {
    window: HWND,
    asks: Sender<Ask>,
    news: Heard,
    /// How many answers are still to come.
    on_their_way: u32,
    asked: Instant,
    view: Option<View>,
    /// When the service has answered last, or when this began.
    answered: Instant,
    looked_at: Option<Instant>,
    /// What can be seen of it now.
    shown: Option<(Sign, i32, String)>,
    icon: HICON,
    /// Windows has it.
    is_there: bool,
    /// A double click opens one window, and not two.
    opened: Option<Instant>,
    /// For the window, if they aren't the usual ones.
    settings: Vec<OsString>,
    file: Option<PathBuf>,
    /// Somebody doesn't want to see it any more.
    is_hidden: bool,
}
thread_local!(static HERE: RefCell<Option<Tray>> = const { RefCell::new(None) });
/// None while somebody further up has it, as Windows can send a message in the middle of nearly everything.
fn with<T>(f: impl FnOnce(&mut Tray) -> T) -> Option<T> {
    HERE.with(|x| x.try_borrow_mut().ok().and_then(|mut x| x.as_mut().map(f)))
}

/// Shows it until somebody has hidden it, or it has to go. `arguments`: those behind `TRAY`.
pub fn run(arguments: impl Iterator<Item = OsString>) -> io::Result<()> {
    // before anything else: whoever rings it may already be there
    let bell = bell();
    let arguments: Vec<OsString> = arguments.collect();
    let has = |word: &str| arguments.iter().position(|x| x == word);
    let settings = has(SETTINGS).and_then(|i| arguments.get(i..i + 2)).unwrap_or_default().to_vec();
    let file = settings.get(1).map(PathBuf::from).or_else(Settings::default_file);
    hurry(false);
    if has(AFTER_SETUP).is_some() && is_off_in_windows() {
        return Ok(());
    }
    let turn = owned(unsafe { CreateMutexW(null(), 0, w!("Local\\FurlBackupIcon")) });
    let Some(turn) = turn.filter(|turn| take(turn, bell.as_ref())) else { return Ok(()) };
    if !is_on(file.as_deref()) {
        return Ok(());
    }
    furl_app::keep_crash_log("Furl Backup");
    window::speak_as(&Settings::load(file.as_deref()));
    let backend: Arc<dyn Backend> = Arc::new(Pipe::for_icon());
    #[cfg(feature = "dev")]
    let backend = if has("--pretend").is_some() { window::pretended_for_icon() } else { backend };

    let window = make_window()?;
    let (asks, asked) = channel();
    let news = Heard::default();
    let (its, place, own) = (news.clone(), window as isize, file.clone());
    std::thread::Builder::new().name("furl icon".into()).spawn(move || talk(&*backend, &asked, &its, place, own))?;
    if let Some(bell) = bell {
        std::thread::Builder::new().name("furl bell".into()).spawn(move || unsafe {
            if WaitForSingleObject(bell.as_raw_handle(), INFINITE) == WAIT_OBJECT_0 {
                PostMessageW(place as HWND, WM_CLOSE, 0, 0);
            }
        })?;
    }
    let now = Instant::now();
    HERE.set(Some(Tray {
        window,
        asks,
        news,
        on_their_way: 0,
        asked: now,
        view: None,
        answered: now,
        looked_at: None,
        shown: None,
        icon: null_mut(),
        is_there: false,
        opened: None,
        settings,
        file,
        is_hidden: false,
    }));
    with(Tray::look);
    let mut next = MSG::default();
    unsafe {
        while GetMessageW(&mut next, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&next);
        }
        // somebody may turn it on again while the message below is there
        ReleaseMutex(turn.as_raw_handle());
    }
    if with(|x| x.is_hidden) == Some(true) {
        _ = tell::show(said::is_hidden());
    }
    Ok(())
}
/// One for each person who is signed in. The one before may be just about to go. Not if it has to go itself.
fn take(turn: &OwnedHandle, bell: Option<&OwnedHandle>) -> bool {
    let all: Vec<HANDLE> = [Some(turn), bell].into_iter().flatten().map(|x| x.as_raw_handle()).collect();
    let waited = unsafe { WaitForMultipleObjects(all.len() as u32, all.as_ptr(), 0, 3000) };
    waited == WAIT_OBJECT_0 || waited == WAIT_ABANDONED
}
/// Nobody ever sees this one. It isn't one of those that only get messages, as Windows doesn't tell them when Explorer begins anew or when everything ends.
fn make_window() -> io::Result<HWND> {
    unsafe {
        let module = GetModuleHandleW(null());
        let kind = WNDCLASSW { lpfnWndProc: Some(hear), hInstance: module, lpszClassName: CLASS, ..Default::default() };
        RegisterClassW(&kind);
        let none = null_mut();
        let made = CreateWindowExW(WS_EX_TOOLWINDOW, CLASS, NAME, WS_POPUP, 0, 0, 0, 0, none, none, module, null());
        if made.is_null() { Err(io::Error::last_os_error()) } else { Ok(made) }
    }
}
/// Everything that can take a while, in a thread of its own.
fn talk(backend: &dyn Backend, asks: &Receiver<Ask>, news: &Heard, window: isize, file: Option<PathBuf>) {
    for ask in asks {
        let wrong = match ask {
            Ask::Look => None,
            Ask::Send(command, failed) => match backend.act(command) {
                Answer::No(why) => Some((failed, why)),
                Answer::SignIn { .. } => Some((failed, said::try_there().into())),
                _ => None,
            },
            Ask::Pause { id, on } => pause_with_rights(window, id, on).map(|why| (said::not_paused(on), why)),
        };
        if let Some((failed, why)) = wrong {
            complain(format!("{failed}\n{}", words::of_any(&why)));
        }
        let view = backend.look();
        *news.lock().unwrap_or_else(PoisonError::into_inner) = Some(view);
        // somebody can choose another language meanwhile
        let settings = Settings::load(file.as_deref());
        window::speak_as(&settings);
        unsafe { PostMessageW(window as HWND, if settings.backup_icon { NEWS } else { WM_CLOSE }, 0, 0) };
    }
}
/// Windows asks first. Returns why it didn't work, and nothing if somebody has said no.
fn pause_with_rights(window: isize, id: u32, on: bool) -> Option<String> {
    let owner = ::windows::Win32::Foundation::HWND(window as _);
    let words = format!("{PAUSE} {id} {}", if on { "on" } else { "off" });
    // longer than the service can take for both of its answers
    match in_a_hurry(|| ask_administrator(owner, &words, 150))? {
        Some(0) => None,
        Some(SILENT) => Some("The Furl Backup service doesn't answer. Please restart your PC.".into()),
        _ => Some(said::try_there().into()),
    }
}
/// What `pause_with_rights` starts. Whether that is allowed the service says, as for everybody else.
pub fn pause(words: impl Iterator<Item = OsString>) -> io::Result<()> {
    let words: Vec<String> = words.map(|x| x.to_string_lossy().into_owned()).collect();
    let (id, on) = said::what_to_pause(&words).ok_or(io::ErrorKind::InvalidInput)?;
    said::set_paused(&Pipe::for_icon(), id, on).map_err(|why| {
        let code = if why == Failed::Silent { SILENT } else { REFUSED };
        io::Error::from_raw_os_error(code as i32)
    })
}
/// Somebody has just clicked on something, so this may come up in front.
fn complain(text: String) {
    std::thread::spawn(move || unsafe {
        MessageBoxW(null_mut(), wide(text).as_ptr(), NAME, MB_ICONWARNING | MB_SETFOREGROUND)
    });
}

impl Tray {
    fn ask(&mut self, what: Ask) {
        if self.asks.send(what).is_ok() {
            self.on_their_way += 1;
            self.asked = Instant::now();
        }
    }
    fn look(&mut self) {
        if self.on_their_way == 0 {
            self.ask(Ask::Look);
        }
    }
    fn hear(&mut self) {
        self.on_their_way = self.on_their_way.saturating_sub(1);
        if let Some(view) = self.news.lock().unwrap_or_else(PoisonError::into_inner).take() {
            if view.is_some() {
                self.answered = Instant::now();
            }
            self.view = view;
        }
        self.show();
        let is_looked_at = self.looked_at.is_some_and(|x| x.elapsed() < Duration::from_secs(10));
        self.look_again_in(said::pace(self.view.as_ref(), is_looked_at));
    }
    fn look_again_in(&self, time: Duration) {
        unsafe { SetTimer(self.window, 1, time.as_millis() as u32, None) };
    }
    /// The pointer moves over it. What the tooltip and the menu say is to be true now.
    fn is_looked_at(&mut self) {
        self.looked_at = Some(Instant::now());
        let soon = said::pace(self.view.as_ref(), true);
        if self.asked.elapsed() >= soon {
            self.look();
        }
    }
    fn show(&mut self) {
        let sign = said::sign(self.view.as_ref(), self.answered.elapsed());
        let now = (sign, size(), said::tooltip(self.view.as_ref()));
        if self.is_there && self.shown.as_ref() == Some(&now) {
            return;
        }
        if self.icon.is_null() || self.shown.as_ref().is_none_or(|x| (x.0, x.1) != (now.0, now.1)) {
            let old = std::mem::replace(&mut self.icon, picture(now.0, now.1));
            unsafe { DestroyIcon(old) };
        }
        let mut icon = NOTIFYICONDATAW {
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: FROM_ICON,
            hIcon: self.icon,
            ..which(self.window)
        };
        tell::put(&mut icon.szTip, &now.2);
        unsafe {
            self.is_there = self.is_there && Shell_NotifyIconW(NIM_MODIFY, &icon) != 0;
            if !self.is_there && Shell_NotifyIconW(NIM_ADD, &icon) != 0 {
                icon.Anonymous.uVersion = VERSION;
                Shell_NotifyIconW(NIM_SETVERSION, &icon);
                self.is_there = true;
            }
        }
        // if there is no taskbar yet, it's tried again with the next answer
        self.shown = Some(now);
    }
    /// The window of Furl Backup, or the one that is open already.
    fn open(&mut self) {
        unsafe {
            let there = FindWindowW(window::class(), null());
            if !there.is_null() && IsWindowVisible(there) != 0 {
                // `ShowWindow` can't do that to one with administrator rights
                SwitchToThisWindow(there, 1);
                return;
            }
        }
        if self.opened.is_some_and(|x| x.elapsed() < Duration::from_secs(5)) {
            return;
        }
        let Ok(program) = std::env::current_exe() else { return };
        let mut command = std::process::Command::new(program);
        command.args(&self.settings).creation_flags(NORMAL_PRIORITY_CLASS);
        if let Ok(started) = in_a_hurry(|| command.spawn()) {
            unsafe { AllowSetForegroundWindow(started.id()) };
            self.opened = Some(Instant::now());
        }
    }
    fn hide(&mut self) {
        self.is_hidden = self.file.as_ref().is_some_and(|file| save(file, false));
        if self.is_hidden {
            unsafe { DestroyWindow(self.window) };
        } else {
            complain(said::not_saved().into());
        }
    }
}
fn which(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: window, uID: 1, ..Default::default() }
}
unsafe extern "system" fn hear(window: HWND, message: u32, a: WPARAM, b: LPARAM) -> LRESULT {
    thread_local!(static EXPLORER_BEGINS: u32 = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) });
    match message {
        FROM_ICON => match b as u32 & 0xffff {
            NIN_SELECT | NIN_KEYSELECT => _ = with(Tray::open),
            // where it is, in two halves that can be below 0
            WM_CONTEXTMENU => offer(window, i32::from(a as u16 as i16), i32::from((a >> 16) as u16 as i16)),
            WM_MOUSEMOVE => _ = with(Tray::is_looked_at),
            _ => {}
        },
        NEWS => _ = with(Tray::hear),
        WM_TIMER => _ = with(Tray::look),
        WM_DPICHANGED | WM_DISPLAYCHANGE => _ = with(Tray::show),
        WM_QUERYENDSESSION => return 1,
        WM_ENDSESSION if a == 0 => {}
        WM_CLOSE | WM_ENDSESSION => unsafe {
            EndMenu();
            DestroyWindow(window);
        },
        WM_DESTROY => unsafe {
            Shell_NotifyIconW(NIM_DELETE, &which(window));
            PostQuitMessage(0);
        },
        _ if message == EXPLORER_BEGINS.with(|x| *x) => {
            with(|x| {
                x.is_there = false;
                x.show();
            });
        }
        _ => return unsafe { DefWindowProcW(window, message, a, b) },
    }
    0
}
/// The menu, until somebody has chosen something. Other messages arrive meanwhile.
fn offer(window: HWND, x: i32, y: i32) {
    let Some(entries) = with(|x| said::menu(x.view.as_ref())) else { return };
    let (menu, mut all) = (unsafe { CreatePopupMenu() }, Vec::new());
    let shield = shield();
    add(menu, &entries, shield, &mut all);
    let chosen = in_a_hurry(|| unsafe {
        SetMenuDefaultItem(menu, 1, 0);
        // or it would stay there when somebody clicks elsewhere
        SetForegroundWindow(window);
        let how = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
        let chosen = TrackPopupMenuEx(menu, how, x, y, window, null());
        PostMessageW(window, WM_NULL, 0, 0);
        DestroyMenu(menu);
        DeleteObject(shield);
        chosen as usize
    });
    let does = chosen.checked_sub(1).and_then(|i| all.into_iter().nth(i));
    with(|x| match does {
        Some(Does::Open) => x.open(),
        Some(Does::Send(command, failed)) => x.ask(Ask::Send(command, failed)),
        Some(Does::Pause { id, on }) => x.ask(Ask::Pause { id, on }),
        Some(Does::Hide) => x.hide(),
        None => {}
    });
}
/// `all`: what the entries do, each with its number, which begins with 1. `shield`: for those before which Windows asks.
fn add(menu: HMENU, entries: &[Entry], shield: HBITMAP, all: &mut Vec<Does>) {
    // one alone would be a line under a letter
    let plain = |text: &str| text.replace('&', "&&");
    for entry in entries {
        unsafe {
            match entry {
                Entry::Line => _ = AppendMenuW(menu, MF_SEPARATOR, 0, null()),
                Entry::More { text, all: more } => {
                    let inner = CreatePopupMenu();
                    add(inner, more, shield, all);
                    AppendMenuW(menu, MF_POPUP, inner as usize, wide(plain(text)).as_ptr());
                }
                Entry::One { text, note, does } => {
                    let text = if note.is_empty() { plain(text) } else { format!("{}\t{}", plain(text), plain(note)) };
                    all.extend(does.clone());
                    let (how, number) = if does.is_some() { (MF_STRING, all.len()) } else { (MF_GRAYED, 0) };
                    AppendMenuW(menu, how, number, wide(text).as_ptr());
                    if let Some(Does::Pause { .. }) = does {
                        let picture = MENUITEMINFOW {
                            cbSize: size_of::<MENUITEMINFOW>() as u32,
                            fMask: MIIM_BITMAP,
                            hbmpItem: shield,
                            ..Default::default()
                        };
                        SetMenuItemInfoW(menu, number as u32, 0, &picture);
                    }
                }
            }
        }
    }
}

// ---- its picture

/// How many pixels it has each way, on the screen with the taskbar.
fn size() -> i32 {
    unsafe {
        let taskbar = FindWindowW(w!("Shell_TrayWnd"), null());
        let dpi = if taskbar.is_null() { 0 } else { GetDpiForWindow(taskbar) };
        GetSystemMetricsForDpi(SM_CXSMICON, if dpi == 0 { 96 } else { dpi }).clamp(8, 256)
    }
}
/// Furl's icon with the sign. Furl's icon alone if anything goes wrong.
fn picture(sign: Sign, n: i32) -> HICON {
    unsafe {
        let plain = LoadImageW(GetModuleHandleW(null()), 1 as _, IMAGE_ICON, n, n, LR_DEFAULTCOLOR);
        let side = n as usize;
        let Some(mut pixels) = pixels_of(plain, side) else { return plain };
        said::draw(sign, side, &mut pixels);
        let made = icon_of(&pixels, side);
        if made.is_null() {
            return plain;
        }
        DestroyIcon(plain);
        made
    }
}
/// The one that Windows shows wherever it asks for an administrator. Nothing if there is none, and then the entry has no picture.
fn shield() -> HBITMAP {
    let n = size();
    unsafe {
        let mut place = SHSTOCKICONINFO { cbSize: size_of::<SHSTOCKICONINFO>() as u32, ..Default::default() };
        let mut icon = null_mut();
        if SHGetStockIconInfo(SIID_SHIELD, SHGSI_ICONLOCATION, &mut place) < 0
            || PrivateExtractIconsW(place.szPath.as_ptr(), place.iIcon, n, n, &mut icon, null_mut(), 1, 0) != 1
        {
            return null_mut();
        }
        let pixels = pixels_of(icon, n as usize);
        DestroyIcon(icon);
        pixels.map_or(null_mut(), |x| picture_of(&x, n as usize))
    }
}
/// For a menu, which wants the colours multiplied by alpha.
fn picture_of(pixels: &[[u8; 4]], n: usize) -> HBITMAP {
    let (how, mut to) = (BITMAPINFO { bmiHeader: header(n), ..Default::default() }, null_mut());
    unsafe {
        let made = CreateDIBSection(null_mut(), &how, DIB_RGB_COLORS, &mut to, null_mut(), 0);
        if !made.is_null() {
            let to = std::slice::from_raw_parts_mut(to.cast::<[u8; 4]>(), n * n);
            for (to, from) in to.iter_mut().zip(pixels) {
                let share = |c: u8| (u32::from(c) * u32::from(from[3]) / 255) as u8;
                *to = [share(from[0]), share(from[1]), share(from[2]), from[3]];
            }
        }
        made
    }
}
fn header(n: usize) -> BITMAPINFOHEADER {
    BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: n as i32,
        biHeight: -(n as i32),
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..Default::default()
    }
}
/// From top to bottom.
fn pixels_of(icon: HICON, n: usize) -> Option<Vec<[u8; 4]>> {
    unsafe {
        let mut parts = ICONINFO::default();
        if GetIconInfo(icon, &mut parts) == 0 {
            return None;
        }
        let mut pixels = vec![[0u8; 4]; n * n];
        let mut how = BITMAPINFO { bmiHeader: header(n), ..Default::default() };
        let screen = GetDC(null_mut());
        let to = pixels.as_mut_ptr().cast();
        let lines = GetDIBits(screen, parts.hbmColor, 0, n as u32, to, &mut how, DIB_RGB_COLORS);
        ReleaseDC(null_mut(), screen);
        DeleteObject(parts.hbmColor);
        DeleteObject(parts.hbmMask);
        (lines == n as i32).then_some(pixels)
    }
}
/// As it would lie in a file: from bottom to top, and a second picture behind it that nobody looks at if there is alpha.
fn icon_of(pixels: &[[u8; 4]], n: usize) -> HICON {
    let head = BITMAPINFOHEADER { biHeight: 2 * n as i32, ..header(n) };
    let head = unsafe { std::slice::from_raw_parts((&raw const head).cast::<u8>(), size_of_val(&head)) };
    let mut all = head.to_vec();
    pixels.chunks_exact(n).rev().for_each(|line| all.extend(line.as_flattened()));
    all.resize(all.len() + n.div_ceil(32) * 4 * n, 0);
    unsafe { CreateIconFromResourceEx(all.as_ptr(), all.len() as u32, 1, 0x0003_0000, n as i32, n as i32, 0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Any other program stands for ours. Nothing of it stays, whether it has a bell or not, and nobody else has to go.
    #[test]
    fn nothing_stays() {
        let room = std::env::temp_dir().join(format!("furl-nothing-stays-{}", std::process::id()));
        std::fs::create_dir_all(&room).unwrap();
        let (its, copy) =
            (PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\ping.exe"), room.join("ping.exe"));
        std::fs::copy(&its, &copy).unwrap();
        let start = |program: &Path| {
            let mut command = std::process::Command::new(program);
            command.args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null());
            command.creation_flags(CREATE_NO_WINDOW).spawn().unwrap()
        };
        let (mut ours, mut other) = ([start(&copy), start(&copy)], start(&its));
        // one of them has a bell and doesn't listen, or somebody else has made that
        let name = name_of_bell(ours[0].id());
        let _bell = owned(unsafe { CreateEventW(null(), 1, 0, name.as_ptr()) }).unwrap();
        assert!(session_of(u32::MAX).is_none());
        end_all(&copy);
        // on a PC where nobody is signed in, all of them may be in session 0
        let is_service = session_of(std::process::id()) == Some(0);
        assert!(ours.iter_mut().all(|x| x.try_wait().unwrap().is_some() != is_service), "all of ours");
        assert!(other.try_wait().unwrap().is_none(), "the same program in another folder isn't ours");
        for x in ours.iter_mut().chain([&mut other]) {
            _ = x.kill();
            _ = x.wait();
        }
        std::fs::remove_dir_all(&room).unwrap();
    }
    /// Windows makes an icon of what was drawn, and has the same pixels for it.
    #[test]
    fn a_picture_for_windows() {
        for n in [16, 20, 32, 48] {
            let mut pixels = vec![[30, 20, 10, 255]; n * n];
            said::draw(Sign::Attention, n, &mut pixels);
            let icon = icon_of(&pixels, n);
            assert!(!icon.is_null());
            assert!(pixels_of(icon, n).unwrap() == pixels, "{n}");
            unsafe { DestroyIcon(icon) };
        }
    }
    /// It's there before what Windows asks about, and nowhere else.
    #[test]
    fn a_shield_in_the_menu() {
        let of = |text: &str, does| Entry::One { text: text.into(), note: String::new(), does: Some(does) };
        let entries = [of("Open", Does::Open), of("Pause", Does::Pause { id: 1, on: true })];
        let shield = shield();
        assert!(!shield.is_null());
        unsafe {
            let (menu, mut all) = (CreatePopupMenu(), Vec::new());
            add(menu, &entries, shield, &mut all);
            let has = |number| {
                let size = size_of::<MENUITEMINFOW>() as u32;
                let mut facts = MENUITEMINFOW { cbSize: size, fMask: MIIM_BITMAP, ..Default::default() };
                assert!(GetMenuItemInfoW(menu, number, 0, &mut facts) != 0);
                facts.hbmpItem
            };
            assert!(has(1).is_null() && has(2) == shield && all.len() == 2);
            DestroyMenu(menu);
            DeleteObject(shield);
        }
    }
    /// In a file of its own, and everything else in there stays.
    #[test]
    fn the_switch() {
        let file = std::env::temp_dir().join(format!("furl-icon-{}.json", std::process::id()));
        assert!(is_on(Some(&file)), "on by default");
        std::fs::write(&file, r#"{"theme": "dark", "cores": 3}"#).unwrap();
        assert!(is_on(Some(&file)) && save(&file, false) && !is_on(Some(&file)));
        assert_eq!(Settings::load(Some(&file)).threads, 3);
        assert!(save(&file, true) && is_on(Some(&file)));
        std::fs::remove_file(&file).unwrap();
    }
}
