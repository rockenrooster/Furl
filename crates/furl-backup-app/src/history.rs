//! What has become of each backup, run by run, for whoever wants to know whether all goes as it should. One small file for each backup, in the folder with the settings. It's only there to be looked at: nothing is decided by it, and if it can't be read it begins anew.
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::store::{read, write};

/// So many runs are kept: a year and more of one a day, and two weeks of one an hour.
const MOST: usize = 400;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Ended {
    #[default]
    Good,
    Failed,
    /// Somebody wanted that.
    Stopped,
}
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Run {
    /// When it began (FILETIME).
    pub at: u64,
    pub seconds: u32,
    pub ended: Ended,
    /// Somebody has started it by hand who may decide about it.
    pub is_manual: bool,
    /// Why it has failed, in words for people.
    pub why: String,
    /// What is backed up, in bytes, and how much of a drive was read for that. None for files: nobody counts those that were left alone.
    pub total: u64,
    pub read: Option<u64>,
    /// What has come into the archive, and how large that is by now.
    pub added: u64,
    pub size: u64,
    /// Old versions that the rule has deleted after it.
    pub forgotten: u32,
    /// Files that couldn't be read.
    pub unread: u32,
    pub memory: u64,
}
const ENDS: [(Ended, &str); 3] = [(Ended::Good, "good"), (Ended::Failed, "failed"), (Ended::Stopped, "stopped")];
pub fn to_json(x: &Run) -> Value {
    json!({
        "at": x.at, "seconds": x.seconds, "ended": ENDS.iter().find(|y| y.0 == x.ended).map(|y| y.1), "manual": x.is_manual, "why": x.why, "total": x.total,
        "read": x.read, "added": x.added, "size": x.size, "forgotten": x.forgotten, "unread": x.unread, "memory": x.memory,
    })
}
pub fn from_json(v: &Value) -> Option<Run> {
    let small = |name: &str| v[name].as_u64()?.try_into().ok();
    Some(Run {
        at: v["at"].as_u64()?,
        seconds: small("seconds")?,
        ended: ENDS.iter().find(|x| v["ended"] == x.1)?.0,
        is_manual: v["manual"].as_bool()?,
        why: v["why"].as_str()?.into(),
        total: v["total"].as_u64()?,
        read: if v.get("read")?.is_null() { None } else { Some(v["read"].as_u64()?) },
        added: v["added"].as_u64()?,
        size: v["size"].as_u64()?,
        forgotten: small("forgotten")?,
        unread: small("unread")?,
        memory: v["memory"].as_u64()?,
    })
}

pub fn file_of(folder: &Path, id: u32) -> PathBuf {
    folder.join(format!("history-{id}.json"))
}
/// The oldest one first.
pub fn load(file: &Path) -> Vec<Run> {
    let all = read(file).ok().flatten().and_then(|text| serde_json::from_str::<Value>(&text).ok());
    all.and_then(|v| Some(v.as_array()?.iter().filter_map(from_json).collect())).unwrap_or_default()
}
pub fn add(file: &Path, run: Run) {
    let mut all = load(file);
    all.push(run);
    let old = all.len().saturating_sub(MOST);
    let all: Vec<Value> = all[old..].iter().map(to_json).collect();
    // the backup is made, and that's what counts
    _ = write(file, &format!("{}\n", Value::Array(all)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_come_and_go() {
        let folder = std::env::temp_dir().join(format!("furl-backup-history-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = file_of(&folder, 3);
        assert!(load(&file).is_empty());
        let run = Run {
            at: 7,
            seconds: 62,
            ended: Ended::Failed,
            is_manual: true,
            why: "The \"drive\"\nis gone.".into(),
            total: 1 << 40,
            read: Some(3),
            added: 5,
            size: 1 << 41,
            forgotten: 1,
            unread: 2,
            memory: 9,
        };
        add(&file, run.clone());
        add(&file, Run { ended: Ended::Stopped, ..Run::default() });
        assert_eq!(load(&file), [run, Run { ended: Ended::Stopped, ..Run::default() }]);
        for at in 0..MOST as u64 {
            add(&file, Run { at, ..Run::default() });
        }
        let all = load(&file);
        assert!(all.len() == MOST && all[0].at == 0 && all[MOST - 1].at == MOST as u64 - 1, "the oldest ones go");
        // one that nobody understands is left out, and a damaged file begins anew
        std::fs::write(&file, r#"[{"at":1},5]"#).unwrap();
        assert!(load(&file).is_empty());
        std::fs::write(&file, "{").unwrap();
        add(&file, Run::default());
        assert_eq!(load(&file), [Run::default()]);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
