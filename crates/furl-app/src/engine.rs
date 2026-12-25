//! What the app takes from the engine. With the feature `mock` it gets made-up archives instead, for work on the interface. The
//! extractor only knows Furl's own kind, and only how to read it.
#[cfg(feature = "mock")]
pub use crate::dev::mock_engine::{create, forget, is_archive, keeps_versions, open, settings_of, snapshot, update};
#[cfg(all(feature = "extractor", not(feature = "mock")))]
pub use furl_engine::{archive::program::settings_of, is_archive};
#[cfg(not(any(feature = "mock", feature = "extractor")))]
pub use furl_engine::{
    archive::{program::settings_of, versions::keeps_versions},
    create, forget, is_archive, snapshot, update,
};
#[cfg(all(feature = "extractor", not(feature = "mock")))]
pub use nothing::{create, forget, keeps_versions, open, snapshot, update};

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
    pub fn keeps_versions(_: &Path) -> Option<bool> {
        None
    }
}
