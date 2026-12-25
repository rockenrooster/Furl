//! Developer aid: writes down what the codecs are given while an archive is made, and what size they make of it. So a change to a codec can be
//! tried on exactly that, without all that comes before it: `lab` in furl-tests does so, `tools/lab.py` drives it. Compiled in only with the
//! feature `capture`; writes to the folder named by the environment variable FURL_CAPTURE. What is recorded is good for as long as nothing
//! before the codec changes.

/// Whether anybody wants it. False for the compiler without the feature, so nothing of what depends on it is left.
#[cfg(not(feature = "capture"))]
#[inline(always)]
pub const fn wanted() -> bool {
    false
}
#[cfg(not(feature = "capture"))]
#[inline(always)]
pub fn put(_name: &str, _numbers: &[u32], _bytes: &[u8]) {}

#[cfg(feature = "capture")]
pub use on::{put, wanted};

#[cfg(feature = "capture")]
mod on {
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, OnceLock};

    fn folder() -> Option<&'static Path> {
        static TO: OnceLock<Option<PathBuf>> = OnceLock::new();
        TO.get_or_init(|| std::env::var_os("FURL_CAPTURE").map(Into::into)).as_deref()
    }
    pub fn wanted() -> bool {
        folder().is_some()
    }
    /// Adds a record to the file of that name: how many numbers and bytes there are (4 and 4 bytes), then these.
    pub fn put(name: &str, numbers: &[u32], bytes: &[u8]) {
        static ONE: Mutex<()> = Mutex::new(());
        let Some(folder) = folder() else { return };
        let head: Vec<u8> =
            [numbers.len() as u32, bytes.len() as u32].iter().chain(numbers).flat_map(|n| n.to_le_bytes()).collect();
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let file = OpenOptions::new().append(true).create(true).open(folder.join(name));
        file.and_then(|mut f| f.write_all(&head).and_then(|()| f.write_all(bytes))).expect("capture");
    }
}
