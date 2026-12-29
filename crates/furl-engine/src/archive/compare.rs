//! What is different from one version of a folder to another. Everything there is to know stands in the two lists, so nothing is read for it.
use std::cmp::Ordering;
use std::path::Path;

use crate::base::heap::{self, Roomy};
use crate::base::pool::attempt;
use crate::{Change, Difference, Entry, Result};

/// What has become of the files in `before`, and of folders with nothing in them, in the order of their names. Both are what `Archive::entries()` says of a
/// version. A file that only has another date is the same.
pub fn differences(before: &[Entry], after: &[Entry]) -> Result<Vec<Difference>> {
    attempt(|| Ok(find(before, after))).map_err(|e| e.into_error(Path::new("")))
}

type Ids = Vec<u32>;

fn find(before: &[Entry], after: &[Entry]) -> Vec<Difference> {
    let (mut gone, mut added, mut out) = (Ids::new(), Ids::new(), Vec::new());
    let (old, new) = (named(before), named(after));
    side_by_side((before, &old), (after, &new), by_path, |a, b| match (a, b) {
        (Some(a), Some(b)) => {
            if contents(&before[a as usize]) != contents(&after[b as usize]) {
                out.add(Difference { change: Change::Changed, before: Some(a), after: Some(b) });
            }
        }
        (a, b) => {
            // of folders only those are worth a word that have nothing in them: the files say the rest
            gone.add_each(a.filter(|&id| !before[id as usize].is_folder() || is_empty(before, &old, id)));
            added.add_each(b.filter(|&id| !after[id as usize].is_folder() || is_empty(after, &new, id)));
        }
    });
    // what is gone here and new there is the same file, first of all if it is still called the same
    let name = |x: &Entry| x.path.rfind('/').map_or(0, |at| at + 1);
    let by_name = |a: &Entry, b: &Entry| by_contents(a, b).then_with(|| a.path[name(a)..].cmp(&b.path[name(b)..]));
    for order in [&by_name as &dyn Fn(&Entry, &Entry) -> Ordering, &by_contents] {
        let sorted = |all: &[Entry], ids: Ids| {
            let mut ids = ids;
            ids.sort_unstable_by(|&a, &b| order(&all[a as usize], &all[b as usize]).then(a.cmp(&b)));
            ids
        };
        let (old, new) = (sorted(before, std::mem::take(&mut gone)), sorted(after, std::mem::take(&mut added)));
        side_by_side((before, &old), (after, &new), order, |a, b| match (a, b) {
            // there are many empty files that have nothing to do with each other, and so have folders
            (Some(a), Some(b)) if before[a as usize].size != 0 => {
                out.add(Difference { change: Change::Moved, before: Some(a), after: Some(b) });
            }
            (a, b) => {
                gone.add_each(a);
                added.add_each(b);
            }
        });
    }
    out.add_each(gone.iter().map(|&i| Difference { change: Change::Gone, before: Some(i), after: None }));
    out.add_each(added.iter().map(|&i| Difference { change: Change::New, before: None, after: Some(i) }));
    let path = |d: &Difference| match (d.before, d.after) {
        (_, Some(i)) => &after[i as usize].path,
        (i, _) => &before[i.unwrap_or(0) as usize].path,
    };
    out.sort_unstable_by(|a, b| path(a).cmp(path(b)).then(a.after.cmp(&b.after)));
    out
}

fn contents(x: &Entry) -> (u64, u64) {
    (x.checksum, x.size)
}
fn by_contents(a: &Entry, b: &Entry) -> Ordering {
    contents(a).cmp(&contents(b)).then(a.is_folder().cmp(&b.is_folder()))
}

/// Goes through two sorted lists, and shows what is equal together and the rest one by one.
fn side_by_side(
    (before, old): (&[Entry], &Ids), (after, new): (&[Entry], &Ids), order: impl Fn(&Entry, &Entry) -> Ordering,
    mut show: impl FnMut(Option<u32>, Option<u32>),
) {
    let (mut old, mut new) = (old.iter().copied().peekable(), new.iter().copied().peekable());
    loop {
        let order = match (old.peek(), new.peek()) {
            (Some(&a), Some(&b)) => order(&before[a as usize], &after[b as usize]),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => return,
        };
        let a = if order == Ordering::Greater { None } else { old.next() };
        let b = if order == Ordering::Less { None } else { new.next() };
        show(a, b);
    }
}

fn by_path(a: &Entry, b: &Entry) -> Ordering {
    a.path.cmp(&b.path).then(a.is_folder().cmp(&b.is_folder()))
}
fn named(all: &[Entry]) -> Ids {
    let mut ids: Ids = heap::gather(0..all.len() as u32);
    ids.sort_unstable_by(|&a, &b| by_path(&all[a as usize], &all[b as usize]));
    ids
}
/// `named`: all entries by name. Whatever lies in a folder begins with its name and a slash, and all of that stands in one place.
fn is_empty(all: &[Entry], named: &Ids, folder: u32) -> bool {
    let (path, of) = (|id: u32| &all[id as usize].path, &all[folder as usize].path);
    let first = named.partition_point(|&id| path(id).bytes().lt(of.bytes().chain([b'/'])));
    let next = named.get(first).and_then(|&id| path(id).strip_prefix(&of[..]));
    !next.is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EntryKind;

    /// "name=contents", or "name/" for a folder.
    fn list(all: &[&str]) -> Vec<Entry> {
        let entry = |x: &&str| match x.split_once('=') {
            Some((path, contents)) => Entry {
                path: path.into(),
                size: contents.len() as u64,
                checksum: contents.bytes().fold(7, |sum, b| sum * 31 + u64::from(b)),
                ..Default::default()
            },
            None => Entry { path: x.trim_end_matches('/').into(), kind: EntryKind::Folder, ..Default::default() },
        };
        all.iter().map(entry).collect()
    }
    fn say(before: &[&str], after: &[&str]) -> Vec<String> {
        let (before, after) = (list(before), list(after));
        let say = |d: &Difference| {
            let path = |all: &[Entry], i: Option<u32>| i.map_or(String::new(), |i| all[i as usize].path.clone());
            format!("{:?} {}>{}", d.change, path(&before, d.before), path(&after, d.after))
        };
        differences(&before, &after).unwrap().iter().map(say).collect()
    }

    #[test]
    fn what_has_become_of_files() {
        let before = ["a/", "a/gone=1", "a/same=2", "b/", "b/other=33", "move=me", "x/", "x/twice=dd"];
        let after = ["a/", "a/same=2", "b/", "b/moved=me", "b/other=3", "new=9", "x/", "x/1=dd", "x/2=dd"];
        let all = [
            "Gone a/gone>",
            "Moved move>b/moved",
            "Changed b/other>b/other",
            "New >new",
            "Moved x/twice>x/1",
            "New >x/2",
        ];
        assert_eq!(say(&before, &after), all);
        assert!(say(&before, &before).is_empty() && say(&[], &[]).is_empty());
        assert_eq!(say(&[], &["a=1"]), ["New >a"]);
    }
    /// A folder is only worth a word if there is nothing in it: the files say the rest. "a-b" stands between "a" and "a/c".
    #[test]
    fn folders() {
        assert_eq!(say(&["a/", "a-b=1", "a/c=2"], &["a-b=1"]), ["Gone a/c>"]);
        assert_eq!(say(&["a/", "a-b=1"], &["a/", "a-b=1", "a/c=2"]), ["New >a/c"]);
        assert_eq!(say(&["a/", "a-b=1", "a/c=2"], &["a/", "a-b=1"]), ["Gone a/c>"]);
        assert_eq!(say(&[], &["empty/", "full/", "full/inner/"]), ["New >empty", "New >full/inner"]);
        assert_eq!(say(&["x=1"], &["x/"]), ["Gone x>", "New >x"]);
    }
    /// Of several files with the same contents those are the same that are called the same, whatever the order. Empty ones have nothing to do with each other.
    #[test]
    fn who_is_who() {
        let (before, after) = (["a/1=xx", "a/2=xx", "a/3=xx", "e="], ["b/2=xx", "b/3=xx", "b/4=xx", "f="]);
        assert_eq!(say(&before, &after), ["Moved a/2>b/2", "Moved a/3>b/3", "Moved a/1>b/4", "Gone e>", "New >f"]);
    }
}
