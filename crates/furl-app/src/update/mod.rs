//! New versions of Furl: finds them on GitHub, tells what is new in them, downloads and starts their installer.
//!
//! Nothing is trusted because of where it comes from. A release has a small manifest with the version, the size and the
//! SHA-256 of its installer, and a signature of that manifest. Its key is only on the PC that makes the releases; the public
//! half is in this program. Without a valid signature nothing is offered, and nothing is downloaded or installed that the
//! user has not asked for.
use std::fmt;
use std::rc::Rc;

pub mod installer;
pub mod key;
pub mod release;
pub mod trust;
pub mod updates;
pub mod web;

/// Like 1.2 or 1.2.0.3. Parts that are missing are zero.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub struct Version([u32; 4]);
impl Version {
    /// Two to four numbers, with a "v" in front or without.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
        let mut version = Self::default();
        let mut count = 0;
        for part in text.split('.') {
            let plain = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
            *version.0.get_mut(count).filter(|_| plain)? = part.parse().ok()?;
            count += 1;
        }
        (count >= 2).then_some(version)
    }
    pub fn current() -> Self {
        Self::parse(furl_engine::VERSION).unwrap_or_default()
    }
}
/// At least three parts: "1.2.0"
impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d] = self.0;
        write!(f, "{a}.{b}.{c}")?;
        if d != 0 { write!(f, ".{d}") } else { Ok(()) }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct VersionNotes {
    pub version: Version,
    /// Plain sentences.
    pub items: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Stage {
    /// Nobody has looked yet.
    #[default]
    Unknown,
    Checking,
    /// There is nothing newer.
    Current,
    /// `latest` can be had.
    Available,
    /// See `progress`.
    Downloading,
    /// The installer is there and is what it should be: `install()` can start it. With a message: it did not get through.
    Ready,
    /// It is running, and closes Furl as soon as Windows has let it begin.
    Installing,
    /// See `message`.
    Failed,
}
#[derive(Clone, PartialEq, Debug, Default)]
pub struct UpdateStatus {
    pub stage: Stage,
    /// From `Stage::Current` on.
    pub latest: Version,
    /// What is new since this version, newest first; may be empty.
    pub notes: Vec<VersionNotes>,
    /// 0 to 1
    pub progress: f64,
    /// One sentence for people when something failed.
    pub message: String,
}

pub trait Updates {
    fn status(&self) -> UpdateStatus;
    // These return at once; what comes of it shows in `status()`. Not possible at the moment: nothing happens.
    fn check(&self);
    fn download(&self);
    /// The download.
    fn cancel(&self);
    /// Looks at the installer once more and starts it. Windows asks for permission; then it closes Furl, puts the new version
    /// in its place and starts it with "--updated". Returns whether it was started; if not, the status says why.
    fn install(&self) -> bool;
    /// Whether this copy was put here by the installer. Others are not replaced: `page()` is where the new one is.
    fn installed(&self) -> bool;
    fn page(&self) -> String;
    /// The same with Furl Backup, which this copy doesn't have: `check()` also finds the version that runs, and `install()` adds Furl Backup and changes nothing else that somebody has chosen in Setup. None for whoever can't do that.
    fn with_backup(&self) -> Option<Rc<dyn Updates>> {
        None
    }
}

#[cfg(test)]
mod against_a_pretended_github;
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        let v = |text| Version::parse(text).unwrap();
        assert_eq!(v(" V10.20.30.40 ").to_string(), "10.20.30.40");
        assert_eq!((v("1.2").to_string(), v("v1.2.3.4").to_string()), ("1.2.0".into(), "1.2.3.4".into()));
        assert!(v("1.10.0") > v("1.9.9") && v("1.2") == v("1.2.0.0") && v("1.2.0.1") > v("1.2"));
        for bad in
            ["", "1", "v", "1.", ".1", "1..2", "1.2.3.4.5", "1.2b", "1.-2", "1.99999999999", "a.b", "1. 2", "vv1.2"]
        {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
        assert!(Version::current() >= v("1.2"));
    }
}
