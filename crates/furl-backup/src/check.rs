//! Whether a page that another PC has sent may count. **Old backups are safe as long as this is right**, and as long as nobody writes where `kept` says that he does not.
//!
//! Nobody ever writes in front of the end that the last page knows of, but for the pages themselves. So everything that this page tells of is still there if the new one tells the same of it: the same versions, each with its list of files
//! on the same sheet, and the same groups, which say where all contents are. All that may be new is one more version, and what that brings has to lie behind the end, in what this connection has sent.
//!
//! Every number that comes from there may be a lie, although every checksum is right. What the engine looks at whenever it opens an archive (`Book::open`) goes for this one as well: nothing lies where something else is.
use furl_engine::archive::container::Container;
use furl_engine::archive::ledger::{Book, LONGEST_CHAIN, Ledger, PAGE, Sheet, pieces_of};
use furl_engine::base::{Fault, Res, memory};

use crate::no;

fn rule(is_kept: bool, what: &str) -> Res {
    if is_kept { Ok(()) } else { Err(refused(what)) }
}
fn refused(why: &str) -> Fault {
    no(format!("The backup server refused the new version because {why}. All earlier versions are unchanged."))
}

/// `old`: the state that counts now. `end`: how far this connection has written. Returns what the page leads to if that may count.
pub fn check(old: &Container, page: &[u8; PAGE], end: u64) -> Res<Container> {
    let before = book_of(old);
    let was = &before.ledger;
    let now = Ledger::of_page(page, &old.header, old.file.path())?;
    let now = now.ok_or_else(|| refused("its page isn't one that Furl writes"))?;

    // The numbers only go on by what is new. If a PC could use them up, the server could not change the archive any more either.
    let is_next = |now: u64, was: u64| was.checked_add(1) == Some(now);
    rule(is_next(now.count, was.count), "it isn't the next one")?;
    rule(is_next(now.next_version, was.next_version), "the numbers of versions don't go on")?;
    rule(now.end == end, "it doesn't end where the data ends that was sent")?;
    rule(now.stream >= was.stream && now.held >= was.held, "it goes back behind earlier versions")?;

    // A sheet never changes, so one that the old page knows is as it was. All others are new.
    let known = sheets_of(was);
    let mut new: Vec<Sheet> = sheets_of(&now).into_iter().filter(|s| !known.contains(s)).collect();
    // nobody has unpacked these so far, and a few bytes can claim to be terabytes
    has_room_for(&new)?;
    let c = Container::of_ledger(&old.file, old.header.clone(), &now, &None).map_err(unreadable)?;
    let book = book_of(&c);
    // whoever opens an archive leaves out a shelf that nobody needs if something is wrong with it
    rule(book.ledger == now, "something in it lies where something else is")?;

    let Some((last, others)) = book.versions.split_last() else { return Err(refused("it has no versions")) };
    rule(*others == before.versions[..], "an earlier version is missing or different")?;
    rule(u64::from(last.about.number) == was.next_version, "the new version has the wrong number")?;
    let (older, added) = c.index.groups.split_at_checked(old.index.groups.len()).unwrap_or_default();
    rule(*older == old.index.groups[..], "contents of earlier versions are missing or different")?;

    let is_behind = added.first().is_none_or(|g| g.start >= was.stream && g.held >= was.held);
    rule(is_behind, "it uses places that belong to earlier versions")?;
    let pieces = added.iter().flat_map(|g| pieces_of(g, false)).filter(|p| p.size != 0);
    new.push(last.items);
    let is_all_new = pieces.map(|p| p.at).chain(new.iter().map(|s| s.at)).all(|at| at >= was.end);
    rule(is_all_new, "something new in it lies in front of the data that was sent")?;
    let mut numbers: Vec<u64> = new.iter().map(|s| s.serial).collect();
    numbers.sort_unstable();
    rule(numbers.into_iter().eq(was.next_serial..now.next_serial), "the numbers of its sheets don't go on")?;

    // If nobody could read what is new, nobody could add to this archive or take something out of it any more. The same goes if that took hours.
    let last = book.versions.len() - 1;
    rule(book.chain(last).0 < LONGEST_CHAIN, "its list of files builds on too many others")?;
    has_room_for(&new)?;
    new.iter().try_for_each(|s| c.read_sheet(s).map(|_| ())).map_err(unreadable)?;
    c.items_of(last).map_err(unreadable)?;
    Ok(c)
}
pub(crate) fn book_of(archive: &Container) -> &Book {
    archive.book.as_ref().expect("this archive keeps versions")
}
fn sheets_of(x: &Ledger) -> Vec<Sheet> {
    [&x.versions, &x.groups, &x.prints, &x.scattered].into_iter().flatten().copied().collect()
}
/// A list of files takes several times as much memory as it has bytes.
fn has_room_for(sheets: &[Sheet]) -> Res {
    let bytes = sheets.iter().fold(0, |sum: u64, s| sum.saturating_add(s.plain));
    rule(bytes <= memory::available() / 8, "the server doesn't have enough memory to check it")
}
/// What stands there is wrong. If the disk fails, that is another matter.
fn unreadable(e: Fault) -> Fault {
    if e.is_damage() { refused("it can't be read") } else { e }
}
