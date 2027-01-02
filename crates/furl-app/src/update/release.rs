//! Reads the newest release on GitHub and decides whether it can be offered.
use std::cmp::Reverse;

use serde_json::Value;

use super::trust::is_signed;
use super::web::{Web, get};
use super::{Version, VersionNotes};

pub const PROJECT: &str = "https://github.com/rockenrooster/Furl";
pub const INSTALLER: &str = "Furl-Setup.exe";
/// Answers that are only text.
const SMALL: usize = 2 << 20;
/// No installer of Furl will ever come near it.
const LARGEST: u64 = 1 << 30;

/// A version that is newer than this one, and everything about it is right.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Release {
    pub version: Version,
    // Of the installer, all of them from the signed manifest.
    pub url: String,
    pub sha256: String,
    pub size: u64,
    /// Only text to read: not signed, and it may be missing.
    pub notes: Vec<VersionNotes>,
}
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Verdict {
    NothingNewer,
    Good(Release),
    /// There is something newer, but it is not offered, and why.
    Doubtful(Version, String),
    /// Nobody can tell, and why.
    Unknown(String),
}

/// Takes the marks of Markdown for bold and code out.
fn plain(s: &str) -> String {
    s.replace("**", "").replace('`', "")
}

/// What a CHANGELOG.md says about the versions after `current` up to `newest`, newest first: "## 1.2.0" begins a version, "- "
/// an item, and an indented line goes on with the one above.
pub fn notes_between(changelog: &str, current: Version, newest: Version) -> Vec<VersionNotes> {
    let mut out: Vec<VersionNotes> = Vec::new();
    let mut wanted = false;
    for line in changelog.split('\n') {
        let text = line.trim();
        if let Some(title) = line.strip_prefix("## ") {
            let version = title.split_whitespace().next().and_then(Version::parse);
            let version = version.filter(|&v| v > current && v <= newest);
            wanted = version.is_some();
            out.extend(version.map(|version| VersionNotes { version, items: Vec::new() }));
            continue;
        }
        let Some(notes) = out.last_mut().filter(|_| wanted && !text.is_empty() && !text.starts_with('#')) else {
            continue;
        };
        if let Some(item) = line.strip_prefix("- ") {
            notes.items.push(plain(item.trim()));
        } else if let Some(last) = notes.items.last_mut().filter(|_| line.starts_with(' ')) {
            *last += &format!(" {}", plain(text));
        } else {
            notes.items.push(plain(text));
        }
    }
    out.sort_by_key(|n| Reverse(n.version));
    out
}

/// What is wrong with a manifest whose signature is right: it could still be the one of another release.
fn flaw_of(manifest: &Value, tag: &str, version: Version, installer: &Value) -> Option<&'static str> {
    let text = |key: &str| manifest[key].as_str().unwrap_or("");
    if manifest["schemaVersion"].as_u64() != Some(1) {
        return Some("the update information has an unknown format");
    }
    if text("tag") != tag || Version::parse(text("version")) != Some(version) {
        return Some("the update information is for a different version");
    }
    if text("assetName") != INSTALLER {
        return Some("the update information is for a different file");
    }
    let url = format!("{PROJECT}/releases/download/{tag}/{INSTALLER}");
    if text("downloadUrl") != url || installer["browser_download_url"].as_str() != Some(&url) {
        return Some("the download address doesn't belong to this project");
    }
    let size = manifest["sizeBytes"].as_u64().filter(|size| (1..=LARGEST).contains(size));
    if size.is_none() || size != installer["size"].as_u64() {
        return Some("the size of the installer doesn't match");
    }
    let sha = text("sha256");
    let digits = sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if sha.len() != 64 || !digits { Some("the checksum is missing") } else { None }
}

/// The version of the newest release, by the address of its page. Nothing but a hint: it only spares us further questions.
fn newest_number(web: &dyn Web) -> Option<Version> {
    let page = web.leads_to(&format!("{PROJECT}/releases/latest"))?;
    Version::parse(page.strip_prefix(PROJECT)?.strip_prefix("/releases/tag/")?)
}

pub fn newest_release(web: &dyn Web, current: Version, public_key: &str) -> Verdict {
    // Nearly always there is nothing newer, and then this small question is the only one. Furl asks at every start, and the
    // one below may only be asked 60 times an hour by all who share an address.
    if newest_number(web).is_some_and(|newest| newest <= current) {
        return Verdict::NothingNewer;
    }
    release(web, current, public_key, false)
}
/// The same for somebody who needs the installer and not a newer version: the newest release, also if that is the version that runs. Never an older one, as its installer would put that in the place of this one.
pub fn release_with_installer(web: &dyn Web, current: Version, public_key: &str) -> Verdict {
    match release(web, current, public_key, true) {
        // as for whoever has built Furl by himself
        Verdict::NothingNewer => Verdict::Unknown(format!(
            "The download page doesn't have an installer for Furl {current} yet. Try again later."
        )),
        verdict => verdict,
    }
}
fn release(web: &dyn Web, current: Version, public_key: &str, takes_same: bool) -> Verdict {
    let project = PROJECT.split(".com/").last().unwrap_or_default();
    let latest = get(web, &format!("https://api.github.com/repos/{project}/releases/latest"), SMALL);
    match latest.status {
        404 => return Verdict::NothingNewer, // no release so far
        403 | 429 => {
            let text = t!("GitHub declined the update check. Try again in an hour.");
            return Verdict::Unknown(text.into());
        }
        _ => {}
    }
    if let Some(trouble) = latest.trouble() {
        return Verdict::Unknown(trouble);
    }
    let json: Value = serde_json::from_slice(&latest.body).unwrap_or_default();
    let tag = json["tag_name"].as_str().unwrap_or("");
    let Some(version) = Version::parse(tag) else {
        return Verdict::Unknown(t!("Furl couldn't read the latest version number from GitHub.").into());
    };
    if version < current || version == current && !takes_same {
        return Verdict::NothingNewer;
    }

    let doubtful = |why: String| Verdict::Doubtful(version, why);
    let asset = |ending: &str| {
        let name = format!("{INSTALLER}{ending}");
        json["assets"].as_array()?.iter().find(|a| a["name"].as_str() == Some(&name))
    };
    let (Some(installer), Some(manifest), Some(signature)) =
        (asset(""), asset(".manifest.json"), asset(".manifest.sig"))
    else {
        let why = "Some update files are missing, so Furl can't verify it. Check the download page.";
        return doubtful(format!("Furl {version} is available. {why}"));
    };
    let load = |asset: &Value| get(web, asset["browser_download_url"].as_str().unwrap_or(""), SMALL);
    let (body, sign) = (load(manifest), load(signature));
    if let Some(trouble) = body.trouble().or_else(|| sign.trouble()) {
        return Verdict::Unknown(trouble);
    }
    // not a single value counts before this
    if !is_signed(&body.body, &sign.body, public_key) {
        let why = format!("Furl couldn't verify the signature for version {version}. Do not install this update.");
        return doubtful(why);
    }
    let facts = serde_json::from_slice::<Value>(&body.body);
    let flaw = facts
        .as_ref()
        .map_or(Some("the update information can't be read"), |facts| flaw_of(facts, tag, version, installer));
    let facts = facts.unwrap_or_default();
    if let Some(flaw) = flaw {
        return doubtful(format!("Furl couldn't verify update {version}: {flaw}."));
    }
    let text = |key: &str| facts[key].as_str().unwrap_or("").to_string();
    let mut release = Release {
        version,
        url: text("downloadUrl"),
        sha256: text("sha256"),
        size: facts["sizeBytes"].as_u64().unwrap_or(0),
        notes: Vec::new(),
    };
    let changes = get(web, &format!("https://raw.githubusercontent.com/{project}/{tag}/CHANGELOG.md"), SMALL);
    if changes.trouble().is_none() {
        release.notes = notes_between(&String::from_utf8_lossy(&changes.body), current, version);
    }
    Verdict::Good(release)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_new() {
        let log = "# Changelog\n\n## 1.3.0 - 2027-01-01\n\nIn short.\n- **Bold** and `code`,\n  over two lines\r\n- Second\n\n\
                   ### Part\n## 1.2.0\n- Old\n## Other\n- No version\n## 1.10.0\n- Newest\n";
        let v = |s| Version::parse(s).unwrap();
        let notes = notes_between(log, v("1.2"), v("1.10"));
        let items = |i: usize| notes[i].items.iter().map(String::as_str).collect::<Vec<_>>();
        assert_eq!(notes.iter().map(|n| n.version).collect::<Vec<_>>(), [v("1.10"), v("1.3")]);
        assert_eq!(items(0), ["Newest"]);
        assert_eq!(items(1), ["In short.", "Bold and code, over two lines", "Second"]);
        assert_eq!(notes_between(log, v("1.3"), v("1.3")), []);
        assert_eq!(notes_between("", v("1.0"), v("9.0")), []);
    }
}
