//! The processors this program may use, and which of them share a last-level cache.
use std::sync::OnceLock;

use super::system::{Processors, find_caches};
pub use super::system::{StayNear, processor_count};

#[derive(Clone, Copy, Debug)]
pub struct CacheGroup {
    pub processors: Processors,
    /// logical ones
    pub threads: u32,
    /// size of the cache
    pub bytes: usize,
}

/// One entry per last-level cache, at least one. Processors outside of any L3 are left out.
pub fn cache_groups() -> &'static [CacheGroup] {
    static GROUPS: OnceLock<Vec<CacheGroup>> = OnceLock::new();
    GROUPS.get_or_init(find_caches)
}

/// Which of the caches the calling thread is using at the moment.
pub fn cache_here() -> usize {
    let here = Processors::this_one();
    cache_groups().iter().position(|g| g.processors.has(&here)).unwrap_or(0)
}
