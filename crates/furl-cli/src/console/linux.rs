//! The terminal of Linux.
use core::mem::zeroed;
use core::ptr::null_mut;
use std::io::stdin;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use libc::{
    ECHO, ECHONL, POLLIN, SIGHUP, SIGINT, SIGTERM, STDIN_FILENO, STDOUT_FILENO, TCSAFLUSH, c_int, isatty, localtime_r,
    poll, pollfd, read, sigaction, tcgetattr, tcsetattr, termios, tm,
};

pub const LINE_END: &str = "\n";
/// What the help says differently here: archives that unpack themselves are programs for Windows, there is no help from the graphics card yet, and
/// the libraries that the package for Windows brings along are those of the system.
pub const IN_HELP: [(&str, &str); 6] = [
    (
        ".furl (small and quick), .furl.exe (self-extracting, for people without
Furl), .zip, .7z, .tar, .tar.gz, .tar.bz2, .tar.xz, .tar.zst. Furl can also open RAR, ISO, CAB, LZH and many others,
but not create them.",
        ".furl (small and quick), .zip, .7z, .tar, .tar.gz, .tar.bz2, .tar.xz,
.tar.zst. Furl can also open RAR, ISO, CAB, LZH and many others, but not create them. Everything except .furl and most
.zip files needs the library libarchive.so.13, which many systems have. 7z.so (7-Zip 23 or later) opens some more.",
    ),
    ("(.furl, .furl.exe, .zip, .7z)", "(.furl, .zip, .7z)"),
    (
        "  --links-outside <what>
                  links that point outside the files named here: follow (default) includes the files they point to,
                  skip leaves them out and lists them, ask lets you decide\n",
        "",
    ),
    ("  -sfx            create a self-extracting archive, regardless of the file extension\n", ""),
    ("  --open <name>   suggest a file to open after extraction, such as setup.exe\n", ""),
    ("  --no-card       don't use the graphics card, which helps to extract a gigabyte of text or more\n", ""),
];

/// Whether somebody sees what is written.
pub fn is_terminal() -> bool {
    unsafe { isatty(STDOUT_FILENO) != 0 }
}

static WHEN_CANCELLED: OnceLock<fn()> = OnceLock::new();
static CANCELLED: AtomicBool = AtomicBool::new(false);
extern "C" fn on_signal(_: c_int) {
    CANCELLED.store(true, Ordering::Release);
    if let Some(f) = WHEN_CANCELLED.get() {
        f();
    }
}
/// Instead of ending the program, Ctrl+C calls f, and so do those who want it to end or close its terminal. f only does what a signal may do.
pub fn on_cancel(f: fn()) {
    _ = WHEN_CANCELLED.set(f);
    for signal in [SIGINT, SIGTERM, SIGHUP] {
        unsafe {
            let mut now: sigaction = zeroed();
            // who has started this may not want it to hear about that (nohup)
            if sigaction(signal, null_mut(), &mut now) == 0 && now.sa_sigaction != libc::SIG_IGN {
                now = zeroed();
                now.sa_sigaction = on_signal as *const () as usize;
                sigaction(signal, &now, null_mut());
            }
        }
    }
}

/// Asks something and reads a line. A `secret` one does not appear on the screen. None after Ctrl+C: the standard library would just go on
/// reading then.
pub fn answer(secret: bool, ask: impl FnOnce()) -> Option<String> {
    /// The terminal as it was, whatever happens.
    struct Before(termios);
    impl Drop for Before {
        fn drop(&mut self) {
            unsafe { tcsetattr(STDIN_FILENO, TCSAFLUSH, &self.0) };
        }
    }
    let mut mode: termios = unsafe { zeroed() };
    if unsafe { tcgetattr(STDIN_FILENO, &mut mode) } != 0 {
        // a file, or another program
        ask();
        let mut line = String::new();
        _ = stdin().read_line(&mut line);
        return Some(line.trim_end_matches(['\r', '\n']).into());
    }
    let _before = Before(mode);
    if secret {
        mode.c_lflag &= !(ECHO | ECHONL);
        unsafe { tcsetattr(STDIN_FILENO, TCSAFLUSH, &mode) };
    }
    // A program types as soon as it sees the question. Until everything is ready, that would be on the screen and get lost.
    ask();
    let (mut all, mut part) = (Vec::new(), [0u8; 256]);
    loop {
        // A signal only ends a reading that has begun, and only in the thread that it goes to. If it comes a moment before, that would wait for a line that nobody is going to type.
        let mut keys = pollfd { fd: STDIN_FILENO, events: POLLIN, revents: 0 };
        loop {
            if CANCELLED.load(Ordering::Acquire) {
                return None;
            }
            // -1 after a signal, and nobody has typed anything then
            if unsafe { poll(&mut keys, 1, 50) } > 0 {
                break;
            }
        }
        let n = unsafe { read(STDIN_FILENO, part.as_mut_ptr().cast(), part.len()) };
        // a signal that means something else, like another size of the window
        if n < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        all.extend_from_slice(&part[..n.max(0) as usize]);
        if n <= 0 || all.ends_with(b"\n") {
            break;
        }
    }
    Some(String::from_utf8_lossy(&all).trim_end_matches(['\r', '\n']).into())
}

/// Year, month, day, hour and minute, by the clock on the wall. `time`: FILETIME.
pub fn local_date(time: u64) -> Option<[u16; 5]> {
    let seconds = (time / 10_000_000) as i64 - 11_644_473_600;
    let mut t: tm = unsafe { zeroed() };
    if unsafe { localtime_r(&seconds, &mut t) }.is_null() {
        return None;
    }
    let all = [t.tm_year + 1900, t.tm_mon + 1, t.tm_mday, t.tm_hour, t.tm_min];
    let mut out = [0; 5];
    for (out, x) in out.iter_mut().zip(all) {
        *out = u16::try_from(x).ok().filter(|x| *x < 10_000)?;
    }
    Some(out)
}
