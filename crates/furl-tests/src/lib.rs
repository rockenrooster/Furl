//! What the tests of the engine have in common: made-up contents, folders that can be compared, archives made by hand.
//!
//! They are quick by default. `FURL_TESTS=long` makes them thorough, `FURL_SEED=5` gives them other contents, and with
//! `FURL_WITHOUT_7ZIP=1` there is no 7z.dll, so that the library of Windows has to do everything.
pub mod content;
pub mod folders;
pub mod guarded;
pub mod handmade;
pub mod packers;
pub mod photos;
pub mod pretended;
pub mod system;

pub use content::*;
pub use folders::*;
pub use guarded::Guarded;
pub use handmade::in_old_letters;
pub use packers::{Packer, Wrap};
pub use photos::{Camera, photo, with_previews};
pub use pretended::{Mistake, Pretended};

use std::env::var;

use furl_engine::archive::group::GROUP_SIZES;

pub fn quick() -> bool {
    var("FURL_TESTS").as_deref() != Ok("long")
}
/// One of two numbers of rounds, sizes and the like.
pub fn or_long<T>(quick: T, long: T) -> T {
    if self::quick() { quick } else { long }
}
pub fn with_7zip() -> bool {
    furl_engine::archive::other::SevenZip::get().is_some()
}
/// Before anything else.
fn start() {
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
        let seed = var("FURL_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1u64);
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
