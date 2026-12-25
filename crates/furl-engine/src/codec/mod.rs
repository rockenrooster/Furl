//! The codecs. They know nothing about archives.
//!
//! Encoder and decoder of the adaptive ones are one kernel with two kinds of `Io`, so that they cannot drift apart.
pub mod bwt;
pub mod cdf;
pub mod deflate;
pub mod exe;
pub mod jpeg;
pub mod lz;
pub mod quick;
pub mod replay;
pub mod runs;
pub mod samples;
pub mod text;
