//! What the app takes from the engine. With the feature `mock` it gets made-up archives instead, for work on the interface. The
//! extractor only knows Furl's own kind, and only how to read it.
#[cfg(feature = "mock")]
pub use crate::dev::mock_engine::{
    can_make, create, forget, is_archive, keeps_versions, look_into, open, settings_of, snapshot, update,
};
#[cfg(all(feature = "extractor", not(feature = "mock")))]
pub use furl_engine::{archive::program::settings_of, is_archive};
#[cfg(not(any(feature = "mock", feature = "extractor")))]
pub use furl_engine::{
    archive::{program::settings_of, versions::keeps_versions},
    can_make, create, forget, is_archive, snapshot, update,
};
#[cfg(all(feature = "extractor", not(feature = "mock")))]
pub use nothing::{can_make, create, forget, keeps_versions, open, open as look_into, snapshot, update};

/// `version`: one of those that it keeps, if not the latest one.
#[cfg(not(any(feature = "mock", feature = "extractor")))]
pub fn open(
    path: &std::path::Path, password: &str, version: Option<u32>, stop: &furl_engine::StopToken,
) -> furl_engine::Result<Box<dyn furl_engine::Archive>> {
    match version {
        None => furl_engine::open(path, password, stop),
        Some(number) => furl_engine::open_version(path, password, number, stop),
    }
}
/// The same without a password, too, if the names in the archive can be read.
#[cfg(not(any(feature = "mock", feature = "extractor")))]
pub fn look_into(
    path: &std::path::Path, password: &str, _version: Option<u32>, stop: &furl_engine::StopToken,
) -> furl_engine::Result<Box<dyn furl_engine::Archive>> {
    furl_engine::look_into(path, password, stop)
}

#[cfg(all(feature = "extractor", not(feature = "mock")))]
mod nothing {
    use std::path::Path;

    use furl_engine::*;

    pub fn open(path: &Path, password: &str, _: Option<u32>, stop: &StopToken) -> Result<Box<dyn Archive>> {
        archive::open_own(path, password, stop)
    }
    pub fn create(_: &Path, _: &[Input], _: &CreateOptions, _: Option<ProgressFn>, _: &StopToken) -> Result<Stats> {
        Err(Errc::Unsupported.into())
    }
    pub fn update(
        _: &Path, _: &UpdateRequest, _: &CreateOptions, _: Option<ProgressFn>, _: &StopToken,
    ) -> Result<Stats> {
        Err(Errc::Unsupported.into())
    }
    pub fn snapshot(_: &Path, _: &[Input], _: &CreateOptions, _: Option<ProgressFn>, _: &StopToken) -> Result<Stats> {
        Err(Errc::Unsupported.into())
    }
    pub fn forget(_: &Path, _: &[u32], _: &CreateOptions, _: Option<ProgressFn>, _: &StopToken) -> Result<Stats> {
        Err(Errc::Unsupported.into())
    }
    pub fn can_make(_: Format) -> Result<()> {
        Err(Errc::Unsupported.into())
    }
    pub fn keeps_versions(_: &Path) -> Option<bool> {
        None
    }
}
