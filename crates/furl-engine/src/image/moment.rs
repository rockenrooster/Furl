//! Files as all of them are at one moment, although others have them open or go on writing to them: Windows makes a copy of each drive on which they lie (`shadow`), and Furl reads them from there.
use std::path::PathBuf;
use std::sync::Mutex;

use crate::archive::io::{Copies, drive_with};
#[cfg(windows)]
use crate::archive::io::{name_of_volume, source_of, usual_path};
#[cfg(windows)]
use crate::base::Fault;
use crate::base::Res;
use crate::base::pool::lock;
use crate::*;

/// The copies go with this.
pub struct Moment {
    pub copies: Copies,
    #[cfg(windows)]
    _shadow: Option<super::Shadow>,
}
/// Drives, and where their copies are.
type Drives = Vec<(PathBuf, PathBuf)>;
static PRETENDED: Mutex<Option<Drives>> = Mutex::new(None);
/// These copies are there already, for tests, and there are none of the other drives.
pub fn pretend_copies(copies: Option<Drives>) {
    *lock(&PRETENDED) = copies;
}
impl Moment {
    /// Of all drives on which these files and folders lie. An error if that takes rights that this program does not have.
    pub fn of(inputs: &[Input]) -> Res<Self> {
        match lock(&PRETENDED).clone() {
            #[cfg(windows)]
            Some(drives) => Ok(Self { copies: Copies::new(drives), _shadow: None }),
            #[cfg(not(windows))]
            Some(drives) => Ok(Self { copies: Copies::new(drives) }),
            None => Self::now(inputs),
        }
    }
    /// Drives from which something was read as it is, as people call them. Windows makes no copies of pools, of drives with FAT or exFAT, or of other PCs. And links can lead to a drive on which nothing lies that was named.
    pub fn without(&self) -> Vec<PathBuf> {
        let mut drives: Vec<PathBuf> = self.copies.others().iter().map(|path| drive_with(path)).collect();
        drives.dedup(); // they come in the order of their paths
        drives
    }
    #[cfg(not(windows))]
    fn now(_: &[Input]) -> Res<Self> {
        Err(Error::new(Errc::Unsupported, "Furl can only make shadow copies on Windows.", "").into())
    }
    #[cfg(windows)]
    fn now(inputs: &[Input]) -> Res<Self> {
        // those that Windows knows as drives of this PC
        let mut drives: Vec<(PathBuf, String)> = Vec::new();
        for input in inputs {
            // whoever lists it says that it is missing
            let Ok(real) = std::fs::canonicalize(source_of(input)) else { continue };
            let root = drive_with(&usual_path(&real));
            if let Ok(name) = name_of_volume(&root)
                && drives.iter().all(|x| x.0 != root)
            {
                drives.push((root, name));
            }
        }
        let Some((first, _)) = drives.first() else { return Ok(Self { copies: Copies::default(), _shadow: None }) };
        // the same drive can be seen in several places
        let mut names: Vec<String> = drives.iter().map(|x| x.1.clone()).collect();
        names.sort_unstable();
        names.dedup();
        let shadow = match super::Shadow::of(&names, first) {
            Err(Fault::Error(e)) if super::shadow::is_not_supported(&e) => None,
            shadow => Some(shadow?),
        };
        let devices = shadow.as_ref().map_or(&[][..], |s| s.devices());
        Ok(Self { copies: Copies::new(with_copies(drives, &names, devices)), _shadow: shadow })
    }
}
/// Those of the drives that have a copy. `names`: sorted, and `devices` has the copies in the same order.
#[cfg_attr(not(any(windows, test)), expect(dead_code))]
fn with_copies(drives: Vec<(PathBuf, String)>, names: &[String], devices: &[Option<PathBuf>]) -> Drives {
    let copy_of = |(root, name): (PathBuf, String)| {
        let device = devices.get(names.binary_search(&name).ok()?)?.as_ref()?;
        // with that at its end it is the folder, and not the drive itself
        Some((root, device.join("")))
    };
    drives.into_iter().filter_map(copy_of).collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    /// A drive that is seen in two places has the same copy in both, and one without a copy is read as it is.
    #[test]
    fn each_drive_and_its_copy() {
        let drives = [("C", "b"), ("C/mounted", "a"), ("D", "c"), ("E", "b")].map(|(x, y)| (x.into(), y.to_string()));
        let names = ["a", "b", "c"].map(String::from);
        let at = |copy: &str| Path::new(copy).join("");
        let pairs = |copies: &[Option<PathBuf>]| with_copies(drives.to_vec(), &names, copies);
        let want = [("C", at("2")), ("C/mounted", at("1")), ("E", at("2"))].map(|(x, y)| (PathBuf::from(x), y));
        let got = pairs(&[Some("1".into()), Some("2".into()), None]);
        assert_eq!(got, want);
        // paths are equal without that, but Windows takes the drive for the folder then
        assert!(got.iter().all(|(_, copy)| copy.as_os_str().len() == 2), "{got:?}");
        assert!(pairs(&[]).is_empty(), "there are no copies at all");
    }
}
