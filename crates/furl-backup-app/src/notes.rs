//! What the stick writes down about a restore, for whoever looks into it later why one went wrong or was slow (`stick::note`). Only what is needed for that: no names of people, PCs, backups or files, no addresses, and nothing that somebody has typed.
use std::path::Path;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use furl_engine::archive::io::drives::Drive;
use furl_engine::base::system::installed;
use furl_engine::{Error, Phase, Progress, RestoreInfo};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};

use crate::rescue::Away;

/// On which PC this runs.
pub fn pc() -> String {
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, name) = (wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"), wide("BuildLabEx"));
    let (mut text, mut size) = ([0u16; 128], 256);
    let to = text.as_mut_ptr().cast();
    let said = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, null_mut(), to, &mut size)
    };
    let end = text.iter().position(|c| *c == 0).unwrap_or(0);
    let windows = if said == 0 { String::from_utf16_lossy(&text[..end]) } else { "unknown".into() };
    format!("the stick has started. Windows {windows}, {} of memory", gb(installed()))
}
pub fn drives() -> Vec<String> {
    let about = |d: Drive| {
        format!("drive {}: {}, {}, {}, sectors of {}", d.number, d.model, gb(d.size), d.connection(), d.sector)
    };
    Drive::all().into_iter().map(about).collect()
}
fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}
pub fn place(what: Away) -> &'static str {
    match what {
        Away::Server => "a backup server",
        Away::Folder => "a shared folder",
        Away::Drive => "a drive",
    }
}
/// What somebody has agreed to.
pub fn chosen(from: Away, plan: &RestoreInfo) -> String {
    let (before, now) = (gb(plan.size_before), gb(plan.size));
    format!("a restore begins, from {}. The disk in the backup has {before}, the drive {now}", place(from))
}
/// Everything about an error but the names in it.
pub fn error(e: &Error) -> String {
    let left = e.drive_left().map_or(String::new(), |left| format!(", {left:?}"));
    format!("{:?}, {}{left}: {}", e.code, e.os_code, without_names(&e.to_string(), &[]))
}
/// Names of files stand between quotation marks. `typed`: others that may be in it.
pub fn without_names(text: &str, typed: &[&str]) -> String {
    let typed: Vec<&str> = typed.iter().copied().filter(|x| !x.is_empty()).collect();
    // "a" is in nearly every word
    if typed.iter().any(|x| x.chars().count() < 3) {
        return "(there may be names in it)".into();
    }
    let mut text: String =
        text.split('"').enumerate().map(|(i, part)| if i % 2 == 0 { part } else { "\"...\"" }).collect();
    for name in typed {
        text = without(&text, name);
    }
    text
}
/// However it is written: Windows may say "NAS" for "nas". Each place is looked at once.
fn without(text: &str, name: &str) -> String {
    let (text, name): (Vec<char>, Vec<char>) = (text.chars().collect(), name.chars().collect());
    let same = |a: &[char]| a.iter().zip(&name).all(|(a, b)| a.to_lowercase().eq(b.to_lowercase()));
    let (mut out, mut at) = (String::new(), 0);
    while at < text.len() {
        if text.get(at..at + name.len()).is_some_and(same) {
            out.push_str("...");
            at += name.len();
        } else {
            out.push(text[at]);
            at += 1;
        }
    }
    out
}
/// The name of the PC in "\\NAS\Backups", if there is one.
pub fn pc_in(folder: &Path) -> String {
    let text = folder.to_string_lossy();
    text.strip_prefix(r"\\").and_then(|x| x.split('\\').next()).unwrap_or_default().to_string()
}

/// Something looks on as long as the work goes on, and ends with it, however that ends. If a mistake in the program breaks off the work, people have to hear of it, and nobody would if this waited for ever.
pub fn beside<T>(looks_on: impl FnOnce(&AtomicBool) + Send, work: impl FnOnce() -> T) -> T {
    struct Over<'a>(&'a AtomicBool);
    impl Drop for Over<'_> {
        fn drop(&mut self) {
            self.0.store(true, Relaxed);
        }
    }
    let is_over = &AtomicBool::new(false);
    std::thread::scope(|scope| {
        _ = std::thread::Builder::new().spawn_scoped(scope, move || looks_on(is_over));
        let _over = Over(is_over);
        work()
    })
}

/// How a restore goes on, a line for each step that begins or ends.
#[derive(Default)]
pub struct Steps(Mutex<Option<(&'static str, Instant, u64)>>);
impl Steps {
    pub fn news(&self, p: &Progress, note: &dyn Fn(&str)) {
        let now = match p.phase {
            Phase::Checking => "checking",
            Phase::Extracting => "writing",
            Phase::Testing => "comparing",
            _ => return,
        };
        let mut last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match &mut *last {
            Some((step, _, done)) if *step == now => *done = p.bytes_done,
            last => {
                Self::ends(last.take(), note);
                note(&format!("{now} begins, {}", gb(p.bytes_total)));
                *last = Some((now, Instant::now(), p.bytes_done));
            }
        }
    }
    /// However it ended.
    pub fn end(&self, note: &dyn Fn(&str)) {
        Self::ends(self.0.lock().unwrap_or_else(PoisonError::into_inner).take(), note);
    }
    fn ends(step: Option<(&'static str, Instant, u64)>, note: &dyn Fn(&str)) {
        if let Some((step, since, done)) = step {
            note(&format!("{step} ends after {} s, at {}", since.elapsed().as_secs(), gb(done)));
        }
    }
}

#[cfg(test)]
mod tests {
    use furl_engine::{DriveLeft, Errc};

    use super::*;

    /// The log may be shown to anybody.
    #[test]
    fn no_names() {
        let e = Error::new(
            Errc::Io,
            format!("\"Otto's PC.furl\": It failed. {}", DriveLeft::Unfinished.says()),
            "x/Otto.furl",
        );
        let said = error(&e);
        assert!(said.starts_with("Io, 0, Unfinished: \"...\": \"...\": It failed."), "{said}");
        assert!(!said.contains("Otto"));
        let typed = ["NAS", "Otto Maier"];
        let said = without_names("nas doesn't know this name. OTTO MAIER may not open NAS.", &typed);
        assert_eq!(said, "... doesn't know this name. ... may not open ....");
        assert!(!without_names("x doesn't let Furl Backup in", &["x"]).contains("Furl"));
        assert_eq!(without_names("İİİ doesn't let NAS in", &["nas"]), "İİİ doesn't let ... in");
        assert_eq!(without_names("dots... and more", &["..."]), "dots... and more");
        assert_eq!((pc_in(Path::new(r"\\NAS\Backups\a")), pc_in(Path::new(r"E:\a"))), ("NAS".into(), String::new()));
    }
    #[test]
    fn one_line_for_each_step() {
        let all = std::cell::RefCell::new(Vec::new());
        let note = |x: &str| all.borrow_mut().push(x.to_string());
        let steps = Steps::default();
        for (phase, done) in [
            (Phase::Scanning, 0),
            (Phase::Checking, 0),
            (Phase::Checking, 5_000_000_000),
            (Phase::Extracting, 0),
            (Phase::Extracting, 2_000_000_000),
        ] {
            steps.news(&Progress { phase, bytes_done: done, bytes_total: 9_000_000_000, ..Default::default() }, &note);
        }
        steps.end(&note);
        steps.end(&note);
        let all = all.into_inner();
        let expected = [
            "checking begins, 9.0 GB",
            "checking ends after 0 s, at 5.0 GB",
            "writing begins, 9.0 GB",
            "writing ends after 0 s, at 2.0 GB",
        ];
        assert_eq!(all, expected);
    }
    #[test]
    fn whoever_looks_on_ends_with_the_work() {
        let looks_on = |is_over: &AtomicBool| {
            while !is_over.load(Relaxed) {
                std::thread::yield_now();
            }
        };
        assert_eq!(beside(looks_on, || 7), 7);
        let broken = std::panic::catch_unwind(|| beside(looks_on, || panic!("a mistake on purpose")));
        assert!(broken.is_err());
    }
    #[test]
    fn what_is_known_of_this_pc() {
        let pc = pc();
        assert!(!pc.contains("unknown") && !pc.contains(" 0.0 GB"), "{pc}");
    }
}
