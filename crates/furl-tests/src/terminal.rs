//! A terminal that nobody sees: a program that runs in it believes that somebody sits there.
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub struct Terminal {
    program: system::Program,
    keyboard: File,
    screen: Arc<Mutex<Vec<u8>>>,
    reads: Option<JoinHandle<()>>,
}
impl Terminal {
    /// On a busy PC, Windows 11 now and then makes a terminal that shows nothing and hears nobody: the program is there before the terminal is ready. Nobody can say anything about the program then, so it gets another one.
    pub fn start(program: &Path, args: &[&str], folder: &Path) -> Self {
        for _ in 0..5 {
            let t = Self::start_once(program, args, folder);
            if !cfg!(windows) || t.says_something() {
                return t;
            }
        }
        panic!("{}: five terminals, and all of them stay empty", program.display());
    }
    /// The first words in a terminal are its own, before the program has written anything.
    fn says_something(&self) -> bool {
        let begin = Instant::now();
        while self.screen.lock().unwrap().is_empty() {
            if begin.elapsed() > Duration::from_secs(20) {
                return false;
            }
            if self.program.ends_with().is_some() {
                // what was there until the end may still be on its way
                std::thread::sleep(Duration::from_millis(200));
                return !self.screen.lock().unwrap().is_empty();
            }
            std::thread::yield_now();
        }
        true
    }
    fn start_once(program: &Path, args: &[&str], folder: &Path) -> Self {
        let (program, keyboard, mut from) = system::start(program, args, folder);
        let screen = Arc::new(Mutex::new(Vec::new()));
        let its = screen.clone();
        let reads = std::thread::spawn(move || {
            let mut part = [0; 4096];
            // on Linux there is an error in the end
            while let Ok(n @ 1..) = from.read(&mut part) {
                its.lock().unwrap().extend_from_slice(&part[..n]);
            }
        });
        Self { program, keyboard, screen, reads: Some(reads) }
    }
    /// All that has been written to it, with what tells a terminal where and in which colours.
    pub fn screen(&self) -> String {
        String::from_utf8_lossy(&self.screen.lock().unwrap()).into_owned()
    }
    /// False if the program has ended before.
    pub fn wait_for(&self, text: &str) -> bool {
        let begin = Instant::now();
        loop {
            let is_over = self.program.ends_with().is_some();
            if self.screen().contains(text) {
                return true;
            }
            if is_over {
                return false;
            }
            assert!(begin.elapsed() < Duration::from_secs(60), "{text:?} never comes: {:?}", self.screen());
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    pub fn is_running(&self) -> bool {
        self.program.ends_with().is_none()
    }
    pub fn press(&mut self, keys: &str) {
        // it may have ended already
        _ = self.keyboard.write_all(keys.as_bytes()).and_then(|()| self.keyboard.flush());
    }
    /// As if somebody pressed Ctrl+C.
    pub fn interrupt(&mut self) {
        self.press("\x03");
    }
    /// Whether it shows what somebody types. Only Linux tells.
    #[cfg(target_os = "linux")]
    pub fn shows_keys(&self) -> bool {
        system::shows_keys(&self.keyboard)
    }
    /// Another program wants it to end.
    #[cfg(target_os = "linux")]
    pub fn terminate(&self) {
        self.program.terminate();
    }
    /// Exit code, and all that there was to see.
    pub fn end(mut self) -> (i32, String) {
        let begin = Instant::now();
        let code = loop {
            if let Some(code) = self.program.ends_with() {
                break code;
            }
            assert!(begin.elapsed() < Duration::from_secs(60), "it does not come to an end: {:?}", self.screen());
            std::thread::sleep(Duration::from_millis(1));
        };
        self.program.close();
        self.reads.take().unwrap().join().unwrap();
        (code, self.screen())
    }
}

#[cfg(windows)]
mod system {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Console::{
        COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, SetConsoleCtrlHandler,
    };
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::*;

    pub struct Program {
        process: HANDLE,
        console: HPCON,
    }
    impl Program {
        pub fn ends_with(&self) -> Option<i32> {
            unsafe {
                let mut code = 0;
                let is_over = WaitForSingleObject(self.process, 0) == WAIT_OBJECT_0;
                (is_over && GetExitCodeProcess(self.process, &mut code) != 0).then_some(code as i32)
            }
        }
        /// What it has written comes before that.
        pub fn close(&mut self) {
            if self.console != 0 {
                unsafe { ClosePseudoConsole(self.console) };
                self.console = 0;
            }
        }
    }
    impl Drop for Program {
        fn drop(&mut self) {
            unsafe {
                if self.ends_with().is_none() {
                    TerminateProcess(self.process, 1);
                }
                self.close();
                CloseHandle(self.process);
            }
        }
    }
    fn pipe() -> (HANDLE, HANDLE) {
        let (mut from, mut to) = (null_mut(), null_mut());
        assert!(unsafe { CreatePipe(&mut from, &mut to, null(), 0) } != 0, "no pipe");
        (from, to)
    }
    pub fn start(program: &Path, args: &[&str], folder: &Path) -> (Program, File, File) {
        assert!(args.iter().all(|a| !a.contains(['"', '\\'])), "quoting is not needed here so far");
        let line = format!(
            "\"{}\" {}\0",
            program.display(),
            args.iter().map(|a| format!("\"{a}\"")).collect::<Vec<_>>().join(" ")
        );
        let mut line: Vec<u16> = line.encode_utf16().collect();
        let folder: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
        unsafe {
            // whoever has started the tests may not want to hear of Ctrl+C, and programs pass that on
            SetConsoleCtrlHandler(None, 0);
            let ((keys, keyboard), (screen, shown)) = (pipe(), pipe());
            let mut console = 0;
            assert!(CreatePseudoConsole(COORD { X: 120, Y: 40 }, keys, shown, 0, &mut console) >= 0, "no console");
            CloseHandle(keys);
            CloseHandle(shown);
            let mut size = 0;
            InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size);
            let mut room = vec![0u64; size.div_ceil(8)];
            let list: LPPROC_THREAD_ATTRIBUTE_LIST = room.as_mut_ptr().cast();
            let ready = InitializeProcThreadAttributeList(list, 1, 0, &mut size) != 0
                && UpdateProcThreadAttribute(
                    list,
                    0,
                    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                    console as *const _,
                    size_of::<HPCON>(),
                    null_mut(),
                    null(),
                ) != 0;
            assert!(ready, "no list");
            let mut how = STARTUPINFOEXW { lpAttributeList: list, ..Default::default() };
            how.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            // or it would write to what the tests write to
            how.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            let mut made = PROCESS_INFORMATION::default();
            let flags = EXTENDED_STARTUPINFO_PRESENT;
            let good = CreateProcessW(
                null(),
                line.as_mut_ptr(),
                null(),
                null(),
                0,
                flags,
                null(),
                folder.as_ptr(),
                &how.StartupInfo,
                &mut made,
            );
            assert!(good != 0, "{}: {}", program.display(), std::io::Error::last_os_error());
            DeleteProcThreadAttributeList(list);
            CloseHandle(made.hThread);
            let file = |h: HANDLE| File::from(OwnedHandle::from_raw_handle(h as RawHandle));
            (Program { process: made.hProcess, console }, file(keyboard), file(screen))
        }
    }
}

#[cfg(target_os = "linux")]
mod system {
    use super::*;
    use std::cell::RefCell;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Child, Command};
    use std::ptr::null_mut;

    pub struct Program(RefCell<Child>);
    impl Program {
        pub fn ends_with(&self) -> Option<i32> {
            // one that a signal has ended has no code
            self.0.borrow_mut().try_wait().unwrap().map(|s| s.code().unwrap_or_else(|| -s.signal().unwrap_or(1)))
        }
        pub fn terminate(&self) {
            unsafe { libc::kill(self.0.borrow().id() as i32, libc::SIGTERM) };
        }
        pub fn close(&mut self) {}
    }
    impl Drop for Program {
        fn drop(&mut self) {
            _ = self.0.get_mut().kill();
            _ = self.0.get_mut().wait();
        }
    }
    pub fn shows_keys(keyboard: &File) -> bool {
        let mut mode: libc::termios = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::tcgetattr(keyboard.as_raw_fd(), &mut mode) }, 0);
        mode.c_lflag & libc::ECHO != 0
    }
    pub fn start(program: &Path, args: &[&str], folder: &Path) -> (Program, File, File) {
        let (mut ours, mut its) = (0, 0);
        let size = libc::winsize { ws_row: 40, ws_col: 120, ws_xpixel: 0, ws_ypixel: 0 };
        assert_eq!(unsafe { libc::openpty(&mut ours, &mut its, null_mut(), null_mut(), &size) }, 0, "no terminal");
        let (ours, its) = unsafe { (OwnedFd::from_raw_fd(ours), OwnedFd::from_raw_fd(its)) };
        // or it would keep the terminal open for itself
        unsafe { libc::fcntl(ours.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
        let mut c = Command::new(program);
        c.args(args).current_dir(folder);
        c.stdin(its.try_clone().unwrap()).stdout(its.try_clone().unwrap()).stderr(its);
        unsafe {
            c.pre_exec(|| {
                // Ctrl+C goes to the program whose terminal it is
                let good = libc::setsid() >= 0 && libc::ioctl(0, libc::TIOCSCTTY, 0) == 0;
                if good { Ok(()) } else { Err(std::io::Error::last_os_error()) }
            })
        };
        let child = c.spawn().unwrap();
        let ours = File::from(ours);
        (Program(RefCell::new(child)), ours.try_clone().unwrap(), ours)
    }
}
