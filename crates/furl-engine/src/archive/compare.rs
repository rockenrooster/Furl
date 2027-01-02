//! What is different from one version of a folder to another. The two lists say nearly all of it. Only where files have the same size and checksum, but begin at different places, somebody has to look whether they are the same.
use std::cmp::{Ordering, Reverse};
use std::collections::{HashMap, HashSet};

use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::pool::attempt;
use crate::base::{Fault, Res};
use crate::{Archive, Change, Difference, Entry, Result, Same, StopToken};

/// What has become of the files in one version of an archive, and of folders with nothing in them, in the order of their names. A file that only has another date is the same.
pub fn differences(before: &dyn Archive, after: &dyn Archive, stop: &StopToken) -> Result<Vec<Difference>> {
    let same = |files: &[&Entry]| after.same(files, stop).map_err(Fault::from);
    attempt(|| find(before.entries(), after.entries(), true, same)).map_err(|e| e.into_error(after.path()))
}

/// What is different on the drives of a disk from one image of it to another one.
#[derive(Default, Debug)]
pub struct OnDrives {
    /// Files on drives that both of them have.
    pub files: Vec<Difference>,
    /// Drives that only one of them has: new or gone, what they are called in the image, and how many files there are on them.
    pub drives: Vec<(Change, String, u64)>,
    /// What they are called that Furl can't look into, in one of them at least. So nobody knows what has changed there.
    pub closed: Vec<String>,
    /// All others, by the folders that they are in the image before and in the one after. Empty if there is only one, and its files lie at the top.
    pub names: [Vec<String>; 2],
}
/// The same as `differences` for images of disks. They have no checksums of their files, so what has the same size and date counts as the same, and one that has moved is only recognized if it's still called the same.
///
/// An image calls its drives by numbers, "3 Data". If a small one has come in front of them, they have other numbers, so they are recognized by what is on them.
pub fn differences_by_date(before: &dyn Archive, after: &dyn Archive) -> Result<OnDrives> {
    attempt(|| on_drives([before.entries(), after.entries()])).map_err(|e| e.into_error(after.path()))
}

/// A drive in the image of a disk.
struct Drive<'a> {
    /// Its folder, or nothing if it is the only one.
    name: &'a str,
    /// Furl can't look into it, and the image has it as one file.
    is_closed: bool,
    files: u64,
    /// What lies at the top, and in the folders there.
    top: HashSet<&'a str>,
}
impl Drive<'_> {
    /// "3" and "Data" of "3 Data (BitLocker).img".
    fn number_and_label(&self) -> (&str, &str) {
        let name = self.name.strip_suffix(".img").filter(|_| self.is_closed).unwrap_or(self.name);
        let (number, label) = name.split_once(' ').unwrap_or((name, ""));
        (number, label.rsplit_once(" (").filter(|_| self.is_closed).map_or(label, |x| x.0))
    }
    /// How much they have in common, from 0 to 1000.
    fn is_like(&self, other: &Self) -> usize {
        let both = self.top.iter().filter(|x| other.top.contains(*x)).count();
        2000 * both / (self.top.len() + other.top.len()).max(1)
    }
}
/// The drives in an image, and for each entry in which of them it lies. None for what is no file on a drive, such as the folder that stands for it.
fn drives_in(all: &[Entry]) -> (Vec<Drive<'_>>, Vec<Option<u32>>) {
    let is_numbered = |x: &Entry| {
        let number = x.path.split(' ').next().unwrap_or_default();
        !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) && (x.is_folder() || x.path.ends_with(".img"))
    };
    let at_the_top = || all.iter().filter(|x| !x.path.contains('/'));
    let drive = |name, is_closed| Drive { name, is_closed, files: 0, top: HashSet::new() };
    let mut drives: Vec<Drive> = Vec::new();
    if at_the_top().next().is_some() && at_the_top().all(is_numbered) {
        drives.add_each(at_the_top().map(|x| drive(&x.path, !x.is_folder())));
    } else {
        // one that Furl can't look into has the name of the image
        let is_closed = all.len() == 1 && all[0].path.ends_with(").img");
        drives.add(drive(if is_closed { &all[0].path } else { "" }, is_closed));
    }
    let mut by_name: HashMap<&str, u32> = HashMap::new();
    for (i, x) in drives.iter().enumerate() {
        by_name.make_room();
        by_name.insert(x.name, i as u32);
    }
    let mut of = heap::list(all.len());
    for x in all {
        let (first, rest) = match drives[0].name {
            "" => ("", &x.path[..]),
            _ => x.path.split_once('/').unwrap_or((&x.path, "")),
        };
        let i = by_name.get(first).copied().filter(|&i| !rest.is_empty() && !drives[i as usize].is_closed);
        of.add(i);
        let Some(drive) = i.map(|i| &mut drives[i as usize]) else { continue };
        drive.files += u64::from(!x.is_folder());
        // every drive of Windows has these
        let is_usual = ["System Volume Information", "$RECYCLE.BIN"]
            .iter()
            .any(|y| rest.len() >= y.len() && rest.as_bytes()[..y.len()].eq_ignore_ascii_case(y.as_bytes()));
        if rest.bytes().filter(|b| *b == b'/').count() < 2 && !is_usual {
            drive.top.make_room();
            drive.top.insert(rest);
        }
    }
    (drives, of)
}
fn on_drives([before, after]: [&[Entry]; 2]) -> Res<OnDrives> {
    let ((old, in_old), (new, in_new)) = (drives_in(before), drives_in(after));
    // which are the same: those that have the most in common come first, and then what is still called the same
    let mut pairs: Vec<(usize, bool, usize, usize)> = Vec::new();
    for (i, a) in old.iter().enumerate().filter(|x| !x.1.is_closed) {
        for (k, b) in new.iter().enumerate().filter(|x| !x.1.is_closed) {
            let (like, is_called) = (a.is_like(b), a.name == b.name);
            if like != 0 || is_called {
                pairs.add((like, is_called, i, k));
            }
        }
    }
    pairs.sort_unstable_by_key(|&(like, is_called, i, k)| (Reverse((like, is_called)), i, k));
    let mut same = (heap::filled(None, old.len()), heap::filled(None, new.len()));
    for (number, &(_, _, i, k)) in pairs.iter().enumerate() {
        if same.0[i].is_none() && same.1[k].is_none() {
            (same.0[i], same.1[k]) = (Some(number), Some(number));
        }
    }
    let mut out = OnDrives::default();
    for (all, others, same, change) in [(&new, &old, &same.1, Change::New), (&old, &new, &same.0, Change::Gone)] {
        for (x, _) in all.iter().zip(same).filter(|x| x.1.is_none()) {
            let (number, label) = x.number_and_label();
            let is_it = |y: &&Drive| {
                let (its_number, its_label) = y.number_and_label();
                // the only drive of a disk may have neither of them
                let is_alone = x.name.is_empty() || others.len() == 1;
                y.is_closed && (is_alone || its_number == number || its_label == label)
            };
            if x.is_closed {
                out.closed.add(x.name.trim_end_matches(".img").to_string());
            } else if others.iter().find(is_it).is_none() {
                out.drives.add((change, x.name.to_string(), x.files));
            }
        }
    }
    out.closed.sort_unstable();
    out.closed.dedup();

    // a name that is the same for both, and the folder of the drive is none of its files
    let of = |all: &[Entry], drives: &[Drive], of: &[Option<u32>], same: &[Option<usize>]| {
        let (mut files, mut ids) = (Vec::new(), Ids::new());
        for (i, x) in all.iter().enumerate() {
            let Some((drive, number)) = of[i].and_then(|d| Some((d as usize, same[d as usize]?))) else { continue };
            let skip = drives[drive].name.len();
            let path = format!("{number:04}/{}", x.path[skip..].trim_start_matches('/'));
            files.add(Entry {
                path,
                kind: x.kind,
                size: x.size,
                checksum: if x.is_folder() { 0 } else { x.modified },
                ..Default::default()
            });
            ids.add(i as u32);
        }
        (files, ids)
    };
    let (was, was_ids) = of(before, &old, &in_old, &same.0);
    let (is, is_ids) = of(after, &new, &in_new, &same.1);
    out.files = find(&was, &is, false, |_| Ok(Same::default()))?;
    for d in &mut out.files {
        (d.before, d.after) = (d.before.map(|i| was_ids[i as usize]), d.after.map(|i| is_ids[i as usize]));
    }
    let names = |all: &[Drive]| {
        heap::gather(all.iter().filter(|x| !x.is_closed && !x.name.is_empty()).map(|x| x.name.to_string()))
    };
    out.names = [names(&old), names(&new)];
    Ok(out)
}

type Ids = Vec<u32>;

/// `by_contents_alone`: a file with another name can have moved as well. `same`: see `Archive::same()`. Is asked about all files with the same size and checksum of which it matters.
fn find(
    before: &[Entry], after: &[Entry], by_contents_alone: bool, same: impl FnOnce(&[&Entry]) -> Res<Same>,
) -> Res<Vec<Difference>> {
    let (mut gone, mut added, mut out) = (Ids::new(), Ids::new(), Vec::new());
    let mut both: Vec<(u32, u32)> = Vec::new();
    let looks = |x: &Entry| (x.checksum, x.size);
    let (old, new) = (named(before), named(after));
    side_by_side((before, &old), (after, &new), by_path, |a, b| match (a, b) {
        (Some(a), Some(b)) => {
            let (x, y) = (&before[a as usize], &after[b as usize]);
            if (looks(x), x.start) != (looks(y), y.start) {
                both.add((a, b));
            }
        }
        (a, b) => {
            // of folders only those are worth a word that have nothing in them: the files say the rest
            gone.add_each(a.filter(|&id| !before[id as usize].is_folder() || is_empty(before, &old, id)));
            added.add_each(b.filter(|&id| !after[id as usize].is_folder() || is_empty(after, &new, id)));
        }
    });

    let mut alike: Vec<&Entry> = Vec::new();
    for (x, y) in both.iter().map(|&(a, b)| (&before[a as usize], &after[b as usize])) {
        alike.add_each([x, y].into_iter().filter(|_| looks(x) == looks(y)));
    }
    // what looks like something that is gone here and new there
    let looks_of = |all: &[Entry], ids: &Ids| {
        let mut seen = HashSet::new();
        for &id in ids {
            seen.make_room();
            seen.insert(looks(&all[id as usize]));
        }
        seen
    };
    for (all, ids, others) in [(before, &gone, looks_of(after, &added)), (after, &added, looks_of(before, &gone))] {
        alike.add_each(ids.iter().map(|&id| &all[id as usize]).filter(|x| others.contains(&looks(x))));
    }
    let same = same(&alike)?;
    let contents = |x: &Entry| (looks(x), same.first(x.start), x.is_folder());
    let by_contents = |a: &Entry, b: &Entry| contents(a).cmp(&contents(b));

    for (a, b) in both {
        if by_contents(&before[a as usize], &after[b as usize]).is_ne() {
            out.add(Difference { change: Change::Changed, before: Some(a), after: Some(b) });
        }
    }
    // what is gone here and new there is the same file, first of all if it is still called the same
    let name = |x: &Entry| x.path.rfind('/').map_or(0, |at| at + 1);
    let by_name = |a: &Entry, b: &Entry| by_contents(a, b).then_with(|| a.path[name(a)..].cmp(&b.path[name(b)..]));
    let orders = [&by_name as &dyn Fn(&Entry, &Entry) -> Ordering, &by_contents];
    for order in &orders[..if by_contents_alone { 2 } else { 1 }] {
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
    Ok(out)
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
        find(&before, &after, true, |_| Ok(Same::default())).unwrap().iter().map(say).collect()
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
    /// In an image, files from the same moment often have the same size and date. Only one with the same name has moved.
    #[test]
    fn without_checksums() {
        let (before, after) = (list(&["a/x=11", "a/y=22"]), list(&["b/x=11", "b/z=22"]));
        let all = find(&before, &after, false, |_| Ok(Same::default())).unwrap();
        let all: Vec<_> = all.iter().map(|d| d.change).collect();
        assert_eq!(all, [Change::Gone, Change::Moved, Change::New]);
    }
    fn say_on_drives(before: &[&str], after: &[&str]) -> (Vec<String>, OnDrives) {
        let (before, after) = (list(before), list(after));
        // the contents stand for the date
        let dated = |all: Vec<Entry>| all.into_iter().map(|x| Entry { modified: x.checksum, ..x }).collect::<Vec<_>>();
        let (before, after) = (dated(before), dated(after));
        let r = on_drives([&before, &after]).unwrap();
        let path = |all: &[Entry], i: Option<u32>| i.map_or(String::new(), |i| all[i as usize].path.clone());
        let say = |d: &Difference| format!("{:?} {}>{}", d.change, path(&before, d.before), path(&after, d.after));
        (r.files.iter().map(say).collect(), r)
    }
    /// A small partition has come in front of the others, so all drives have other numbers. Nothing on them has moved because of that.
    #[test]
    fn drives_with_other_numbers() {
        let before = [
            "1 EFI/",
            "1 EFI/boot=1",
            "2 Data/",
            "2 Data/Users/",
            "2 Data/Users/a=1",
            "2 Data/Windows/",
            "2 Data/Windows/w=1",
            "3 Data/",
            "3 Data/Films/",
            "3 Data/Films/f=1",
        ];
        let after = [
            "1 New/",
            "1 New/n=1",
            "2 EFI/",
            "2 EFI/boot=1",
            "3 Data/",
            "3 Data/Users/",
            "3 Data/Users/a=22",
            "3 Data/Windows/",
            "3 Data/Windows/w=1",
            "4 Data/",
            "4 Data/Films/",
            "4 Data/Films/f=1",
            "4 Data/Films/g=1",
        ];
        let (files, r) = say_on_drives(&before, &after);
        assert_eq!(files, ["Changed 2 Data/Users/a>3 Data/Users/a", "New >4 Data/Films/g"]);
        // one that was not there is one thing, however much there is on it
        assert_eq!(r.drives, [(Change::New, "1 New".to_string(), 1)]);
        assert!(r.closed.is_empty() && r.names[0] == ["1 EFI", "2 Data", "3 Data"]);
        let (files, r) = say_on_drives(&after, &before);
        assert_eq!((files.len(), r.drives), (2, vec![(Change::Gone, "1 New".to_string(), 1)]));
        // the only drive has no folder of its own, and now there is another one beside it
        let (files, r) = say_on_drives(
            &["Users/", "Users/a=1", "Users/b=1"],
            &["1 C/", "1 C/Users/", "1 C/Users/a=1", "2 D/", "2 D/x=1"],
        );
        assert_eq!((files, r.drives), (vec!["Gone Users/b>".to_string()], vec![(Change::New, "2 D".to_string(), 1)]));
        // formatted: nothing is there any more, but it is called the same
        assert_eq!(
            say_on_drives(&["1 C/", "1 C/x=1", "2 D/", "2 D/a=1"], &["1 C/", "1 C/x=1", "2 D/", "2 D/b=2"]).0,
            ["Gone 2 D/a>", "New >2 D/b"]
        );
    }
    /// Furl can't look into a drive with BitLocker. Whatever was on it while it was open, nobody can say that it's gone.
    #[test]
    fn drives_that_nobody_can_look_into() {
        let (open, closed) =
            (["1 C/", "1 C/x=1", "2 Data/", "2 Data/a=1"], ["1 C/", "1 C/x=1", "2 Data (BitLocker).img=77"]);
        for (before, after) in [(&open[..], &closed[..]), (&closed, &open), (&closed, &closed)] {
            let (files, r) = say_on_drives(before, after);
            assert!(files.is_empty() && r.drives.is_empty(), "{files:?} {:?}", r.drives);
            assert_eq!(r.closed, ["2 Data (BitLocker)"]);
        }
        // another one that came in front of it
        let (files, r) = say_on_drives(&open, &["1 New/", "1 New/n=1", "2 C/", "2 C/x=1", "3 Data (BitLocker).img=77"]);
        assert!(
            files.is_empty()
                && r.drives == [(Change::New, "1 New".to_string(), 1)]
                && r.closed == ["3 Data (BitLocker)"]
        );
        let (files, r) = say_on_drives(&["a=1"], &["disk (BitLocker).img=77"]);
        assert!(files.is_empty() && r.drives.is_empty() && r.closed == ["disk (BitLocker)"], "{files:?} {r:?}");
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
