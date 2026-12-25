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
pub use archive::create::{create, update};
pub use archive::forget::forget;
pub use archive::io::{pattern_for, shown_path, wildcard_match as matches};
pub use archive::versions::snapshot;
pub use archive::{open, open_version};
pub use card::{Program as ProgramWithCard, allow as allow_card};
pub use image::image;
