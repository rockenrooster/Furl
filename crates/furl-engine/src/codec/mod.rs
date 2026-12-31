//! The codecs. They know nothing about archives.
//!
//! Encoder and decoder of the adaptive ones are one kernel with two kinds of `Io`, so that they cannot drift apart.
pub mod bwt;
pub mod cdf;
pub mod columns;
mod contexts;
pub mod deflate;
pub mod exe;
pub mod foretell;
pub mod jpeg;
pub mod lines;
pub mod lz;
pub mod mix;
pub mod quick;
pub mod replay;
pub mod runs;
pub mod samples;
mod segments;
pub mod targets;
pub mod text;
pub mod weighed;
pub mod zpaq;
pub mod zstd;

/// Now and then the codecs learn to expect something else of the data. What was made for older ones has to be read with these for
/// ever, and an update of an archive keeps such groups as they are, next to new ones. Whatever is packed is of the latest vintage.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
#[repr(u8)]
pub enum Vintage {
    /// Up to Furl 1.4.
    First,
    /// Furl 1.5, with other models for sound.
    Second,
    /// Furl 1.6, with other models for LZ. Whoever adds another one gives this a name of its own, and a version of the format to the new one.
    #[default]
    Latest,
}
impl Vintage {
    pub const ALL: [Vintage; 3] = [Vintage::First, Vintage::Second, Vintage::Latest];
}
