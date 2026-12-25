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

/// Now and then the codecs learn to expect something else of the data. What was made for older ones has to be read with these for
/// ever, and an update of an archive keeps such groups as they are, next to new ones. Whatever is packed is of the latest vintage.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
#[repr(u8)]
pub enum Vintage {
    /// Up to Furl 1.4.
    First,
    #[default]
    Latest,
}
impl Vintage {
    pub const ALL: [Vintage; 2] = [Vintage::First, Vintage::Latest];
}
