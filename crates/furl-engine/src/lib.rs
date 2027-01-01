//! The engine of Furl: makes, opens and changes archives. The command line tool and the app use nothing but what
//! this crate exports.
//!
//! Everything here is synchronous: call it from a worker thread, pass a function to follow the progress and a
//! `StopToken` to cancel.
mod api;
#[doc(hidden)]
pub mod archive;
#[doc(hidden)]
pub mod base;
#[doc(hidden)]
pub mod card;
#[doc(hidden)]
pub mod codec;
#[doc(hidden)]
pub mod image;

pub use api::*;
pub use archive::compare::differences;
pub use archive::create::{create, update};
pub use archive::ends::{END_IS_MISSING, ends_early};
pub use archive::forget::forget;
pub use archive::io::{MadeUp, key_of, mount, pattern_for, shown_path, unmount, wildcard_match as matches};
pub use archive::keep::Keep;
pub use archive::other::can_make;
pub use archive::same::Same;
pub use archive::versions::snapshot;
pub use archive::{look_into, open, open_version};
pub use base::system::{load_nothing_from_current_folder, local_date, run_in_background, set_priority, stay_awake};
pub use card::{Program as ProgramWithCard, allow as allow_card};
#[cfg(windows)]
pub use image::is_blank;
pub use image::{disk_of, drives, image, restore};
