//! What the tests of the engine have in common: made-up contents, folders that can be compared, archives made by hand.
//!
//! They are quick by default. `FURL_TESTS=long` makes them thorough, `FURL_SEED=5` gives them other contents, and with
//! `FURL_WITHOUT_7ZIP=1` there is no 7z.dll, so that the library of Windows has to do everything. With `FURL_OLD_LIBRARY=1` that one can do no more
//! than the one of Windows 10, as always in the tests of `windows10.rs`. With `FURL_ELSEWHERE=1` archives with versions lie on another PC, as in those of `elsewhere.rs`, and with `FURL_SERVED=1` a backup server keeps them, as in those of `served.rs`.
pub mod content;
pub mod disks;
pub mod elsewhere;
pub mod fingerprints;
pub mod folders;
pub mod gifs;
pub mod guarded;
pub mod handmade;
pub mod leftover;
pub mod ntfs;
pub mod packers;
pub mod pauses;
pub mod photos;
pub mod pretended;
pub mod relatives;
pub mod server;
pub mod system;
pub mod terminal;
pub mod typists;
pub mod zpaq;

pub use content::*;
pub use fingerprints::fingerprints;
pub use folders::*;
pub use gifs::{GifPacker, any_dots, any_gif};
pub use guarded::Guarded;
pub use handmade::in_old_letters;
pub use leftover::all_that_is_left;
pub use packers::{Drawing, Packer, Wrap};
pub use pauses::{LetGo, in_time, with_pauses};
pub use photos::{Camera, photo, with_previews};
pub use pretended::{Mistake, Pretended};
pub use relatives::{a_folder, with_relatives};
pub use typists::{Typist, any_mail, bytes_with_streams, opened_in, runs_of_letters};

use std::env::var;
use std::path::Path;

use furl_engine::archive::group::GROUP_SIZES;

pub fn quick() -> bool {
    var("FURL_TESTS").as_deref() != Ok("long")
}
/// Which contents the tests have, see above. The usual ones are number 1.
pub fn seed() -> u64 {
    var("FURL_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1)
}
/// One of two numbers of rounds, sizes and the like.
pub fn or_long<T>(quick: T, long: T) -> T {
    if self::quick() { quick } else { long }
}
/// What a disk says if it cannot read a place, and if it is not there any more, as the system counts that.
pub const BAD_SECTOR: u32 = if cfg!(windows) { 23 } else { 5 };
pub const GONE: u32 = if cfg!(windows) { 1167 } else { 19 };

pub fn with_7zip() -> bool {
    start(); // or it would still be there although somebody has said that it is not to be
    furl_engine::archive::other::SevenZip::get().is_some()
}
/// Whether the system has a library for TAR archives. Windows always does.
pub fn with_library() -> bool {
    static THERE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *THERE.get_or_init(|| {
        let s = Scratch::new("library");
        save(s.join("one"), "one");
        let r = make(s.join("a.tar"), &[s.join("one").into()], &Default::default());
        // Whoever is told "no" leaves its test out. For two days that was so everywhere, because of a mistake in here, and nobody noticed.
        let missing = matches!(&r, Err(e) if e.code == furl_engine::Errc::Unsupported);
        assert!(r.is_ok() || missing && !cfg!(windows), "{r:?}");
        r.is_ok()
    })
}
/// Whether the system's library is to be like that of Windows 10. For `windows10.rs` its name says it, because its tests are those of `formats.rs`.
pub fn old_library() -> bool {
    let program = std::env::current_exe().unwrap_or_default();
    var("FURL_OLD_LIBRARY").is_ok() || program.file_stem().is_some_and(|x| x.to_string_lossy().starts_with("windows10"))
}
/// Whether archives of this kind can be made here. What the engine says has to be what one can expect of this system, or a kind that it has lost
/// would be missing in all tests, and nobody would notice.
pub fn is_makeable(format: furl_engine::Format) -> bool {
    use furl_engine::Format::*;
    start();
    let old = old_library() || system::has_old_library();
    let expected = match format {
        TarZst => !old,
        SevenZip | TarXz | TarBz2 => !old || with_7zip(),
        _ => true,
    };
    let said = furl_engine::can_make(format);
    assert_eq!(said.is_ok(), expected, "{format:?}: {said:?}");
    expected
}
/// The same for the kind that a name stands for.
pub fn can_be_made(name: &str) -> bool {
    furl_engine::format_of(Path::new(name)).is_none_or(is_makeable)
}
/// Before anything else.
pub fn start() {
    furl_engine::archive::crypto::remember_keys();
    elsewhere::begin();
    if old_library() {
        furl_engine::archive::other::pretend_old();
    }
    if var("FURL_WITHOUT_7ZIP").is_ok() {
        furl_engine::archive::other::SevenZip::hide();
    }
}

/// Groups of so many megabytes for as long as this lives, so that archives have several of them.
pub struct SmallGroups;
impl SmallGroups {
    pub fn of(megabytes: u64) -> Self {
        let m = megabytes << 20;
        GROUP_SIZES.set(m, m, 3 * m, m / 2);
        Self
    }
}
impl Drop for SmallGroups {
    fn drop(&mut self) {
        GROUP_SIZES.set(256 << 20, 192 << 20, 384 << 20, 8 << 20);
    }
}

/// Random numbers that are the same every time.
#[derive(Clone)]
pub struct Rng(u64);
impl Rng {
    /// `name`: of the test, so that each has its own.
    pub fn new(name: &str) -> Self {
        let seed = seed();
        Self(name.bytes().fold(seed.wrapping_mul(1_000_003), |n, c| n.wrapping_mul(31).wrapping_add(c.into())))
    }
    pub fn from(seed: u64) -> Self {
        Self(seed)
    }
    pub fn number(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ z >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ z >> 31
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.number() % n as u64) as usize
    }
    /// A place in something that is so long. An archive is a few bytes longer or shorter each time, as the dates of its files are in there. With this the place stays nearly the same, and with `below` it would be a completely different one.
    pub fn place_in(&mut self, len: usize) -> usize {
        ((u128::from(self.number()) * len as u128) >> 64) as usize
    }
    /// Any size up to `most`, small ones as likely as big ones.
    pub fn size(&mut self, most: usize) -> usize {
        let bits = 1 + self.below(24);
        self.below(most.min(1 << bits) + 1)
    }
    pub fn shuffle<T>(&mut self, list: &mut [T]) {
        for i in (1..list.len()).rev() {
            list.swap(i, self.below(i + 1));
        }
    }
    pub fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
    pub fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len())]
    }
}
