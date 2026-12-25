//! Linux with glibc, from version 2.17 on.
pub mod crypto;
mod disk;
mod letters;
mod library;
mod memory;
mod processors;
mod threads;

pub use disk::*;
pub use letters::*;
pub use library::*;
pub use memory::*;
pub use processors::*;
pub use threads::*;

/// A little file of the system that says something about it.
fn told_by(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}
