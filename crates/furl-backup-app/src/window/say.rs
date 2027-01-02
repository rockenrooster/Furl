//! What the window says about a backup, a server and another PC: whole sentences, made of what the service knows. No widget in here.
use std::path::{Path, PathBuf};

use furl_app::base::{format, words};
use furl_app::gfx::icons::Icon;
use furl_app::gfx::theme::Tok;
use furl_app::t;
use furl_engine::{Keep, Rank};

use crate::model::{Backup, Drive, Existing, Flaw, HowFar, Pc, State, Test, View, Warning};
use crate::profile::{Target, What};
use crate::service::MISSED;
use crate::when::Trouble;

pub const NAME: &str = "Furl Backup";
pub const ONLY_ADMINISTRATORS: &str = "You need administrator rights to change this.";

/// The same sentence for today, for yesterday and for any other day, which stands where the braces are. The first two have the time there.
fn dated(at: u64, [today, yesterday, other]: [&'static str; 3]) -> String {
    match format::days_until(at) {
        0 => words::fill(words::of(today), &[&format::time(at)]),
        -1 => words::fill(words::of(yesterday), &[&format::time(at)]),
        _ => words::fill(words::of(other), &[&format::month_and_day(at)]),
    }
}
/// So many partitions of a drive that have neither a letter nor a name.
pub fn nameless(n: usize) -> String {
    format::plural(n as u64, "partition without a name", "partitions without a name")
}
/// When a version is from, with the time of day.
pub fn on(at: u64) -> String {
    match format::days_until(at) {
        0 | -1 => dated(at, ["Today at {}", "Yesterday at {}", ""]),
        _ => format::date(at),
    }
}
/// The same within a sentence.
pub fn from(at: u64) -> String {
    match format::days_until(at) {
        0 | -1 => dated(at, ["today at {}", "yesterday at {}", ""]),
        _ => format::date(at),
    }
}
pub fn backed_up(at: u64) -> String {
    dated(at, ["Backed up today at {}", "Backed up yesterday at {}", "Backed up on {}"])
}
/// Of all backups, the one that comes first. `name`: already as short as it has to be.
pub fn next(name: &str, at: u64) -> String {
    let time = format::time(at);
    match format::days_until(at) {
        _ if at <= format::now() => t!("Next: {}, in a moment", name),
        0 => t!("Next: {}, today at {}", name, time),
        1 => t!("Next: {}, tomorrow at {}", name, time),
        _ => t!("Next: {}, on {} at {}", name, format::month_and_day(at), time),
    }
}

// ---- a backup

/// How a backup is: what stands on the right of its card.
#[derive(Clone, PartialEq, Debug)]
pub struct Status {
    pub head: String,
    pub tone: Tok,
    pub line: String,
    /// How far it is, 0 to 1. None if none is running, or if nobody knows.
    pub progress: Option<f32>,
    /// More about one that is going on, below that.
    pub facts: String,
}
/// "85 MB/s · 3,420 of 12,041 files · up to 1.2 GB of memory · 310 MB added to the backup · running for 1:15 · about 1:46 left"
fn facts(x: &HowFar) -> String {
    let seconds = f64::from(x.seconds);
    // at the average speed so far, as in the window of Furl. In the first seconds that says nothing.
    let left = seconds * (x.total as f64 / x.done.max(1) as f64 - 1.0);
    let all = [
        (x.speed > 0).then(|| format::speed(x.speed as f64)),
        // a drive isn't made of files
        (x.files_total > 1)
            .then(|| t!("{} of {} files", format::count(x.files.into()), format::count(x.files_total.into()))),
        (x.memory > 0).then(|| t!("up to {} of memory", format::size_round(x.memory))),
        (x.added > 0).then(|| t!("{} added to the backup", format::size_round(x.added))),
        (x.seconds > 0).then(|| t!("running for {}", format::clock(seconds))),
        (x.seconds >= 10 && x.done > 0 && x.done < x.total).then(|| t!("about {} left", format::clock(left.ceil()))),
    ];
    all.into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ")
}
pub fn status(b: &Backup) -> Status {
    let of = |head: String, tone, line: String| Status { head, tone, line, progress: None, facts: String::new() };
    let none = || t!("No backup yet").to_string();
    let size = b.size.filter(|&n| n > 0).map(format::size_round);
    match &b.state {
        State::New => of(none(), Tok::Text2, String::new()),
        State::Good => {
            let versions = b.versions.filter(|&n| n > 0).map(|n| format::plural(n.into(), "version", "versions"));
            let read = b.read.map(|n| t!("only {} read", format::size_round(n)));
            let facts: Vec<String> = versions.into_iter().chain(size).chain(read).collect();
            let when = b.last_good.map_or_else(none, backed_up);
            // somebody who only reads the green line would believe that all is well
            if b.test.as_ref().is_some_and(|x| x.flaw.is_some()) {
                return of(t!("Part of this backup is damaged").into(), Tok::Bad, when);
            }
            if b.missed_some {
                return of(when, Tok::Good, words::of(MISSED).into());
            }
            of(when, Tok::Good, facts.join(", "))
        }
        State::Running(HowFar { is_finishing: true, .. }) => {
            Status { progress: Some(1.0), ..of(t!("Finishing...").into(), Tok::Accent, String::new()) }
        }
        State::Running(far) => {
            let (done, total, facts) = (far.done, far.total, facts(far));
            if total == 0 {
                let line = if done == 0 { String::new() } else { t!("{} so far", format::size_round(done)) };
                return Status { facts, ..of(t!("Backing up...").into(), Tok::Accent, line) };
            }
            let share = (done as f64 / total as f64).clamp(0.0, 1.0);
            let line = t!("{} of {}", format::size_round(done.min(total)), format::size_round(total));
            let head = t!("Backing up, {}%", (share * 100.0) as u32);
            Status { progress: Some(share as f32), facts, ..of(head, Tok::Accent, line) }
        }
        State::Waiting => of(t!("Waiting").into(), Tok::Text2, t!("Starts when the other backup is done").into()),
        State::Failed { why, trouble } => {
            let (head, tone) = match trouble {
                None => (t!("The last backup failed").into(), Tok::Warn),
                Some(Trouble::Failed) => (t!("The last backups failed").into(), Tok::Bad),
                Some(Trouble::Missing { since: None }) => (none(), Tok::Bad),
                Some(Trouble::Missing { since: Some(at) }) => (none_for(-format::days_until(*at)), Tok::Warn),
            };
            of(head, tone, words::of_any(why))
        }
        State::Paused => {
            let last = b
                .last_good
                .map(|at| dated(at, ["Last backup today at {}", "Last backup yesterday at {}", "Last backup on {}"]));
            let facts: Vec<String> = last.into_iter().chain(size).collect();
            of(t!("Paused").into(), Tok::Text2, if facts.is_empty() { none() } else { facts.join(", ") })
        }
    }
}
fn none_for(days: i64) -> String {
    match days {
        ..=1 => t!("No backup for a day").into(),
        days => t!("No backup for {} days", days),
    }
}
/// Whether a backup is still good, as far as anybody knows. "Every file was tested" is only said if each was unpacked and compared. That the saved data is unchanged says less, and nobody may take one for the other.
pub fn is_good(x: &Test) -> String {
    if let Some(now) = x.running {
        return match now.every_file {
            true => t!("Testing every file, {}%", now.percent),
            false => t!("Checking that the saved data is unchanged, {}%", now.percent),
        };
    }
    let found =
        |at| dated(at, ["Damage was found today at {}", "Damage was found yesterday at {}", "Damage was found on {}"]);
    let all = |at| {
        dated(
            at,
            [
                "Every file was tested today at {}",
                "Every file was tested yesterday at {}",
                "Every file was tested on {}",
            ],
        )
    };
    let unchanged = |at| {
        dated(
            at,
            [
                "The saved data was unchanged today at {}",
                "The saved data was unchanged yesterday at {}",
                "The saved data was unchanged on {}",
            ],
        )
    };
    match (x.every_file, x.read) {
        // a backup has come across it, and it hasn't been tested since then
        (None, None) if x.flaw.is_some() => t!("Damage was found during a backup").into(),
        (every_file, read) if x.flaw.is_some() => every_file.max(read).map_or_else(String::new, found),
        (None, None) => t!("Not tested yet").into(),
        (None, Some(read)) => t!("{}. Not every file has been tested yet.", unchanged(read)),
        (Some(at), Some(read)) if read > at => t!("{}. {}.", all(at), unchanged(read)),
        (Some(at), _) => all(at),
    }
}
/// The button that leads to more about it.
pub fn more_about(x: &Flaw) -> String {
    if x.count == 0 {
        t!("What's damaged?").into()
    } else {
        format::plural(x.count.into(), "damaged file", "damaged files")
    }
}
pub fn skipped(n: u32) -> String {
    format::plural(n.into(), "file skipped", "files skipped")
}

pub fn unfollowed(n: u32) -> String {
    format::plural(n.into(), "link wasn't followed", "links weren't followed")
}

/// "Drive C: and everything Windows needs to start"
pub fn what(what: &What, drives: &[Drive]) -> String {
    let join = |all: &[String]| match all {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => t!("{} and {}", first.join(", "), last),
    };
    match what {
        What::Drives(all) => {
            let names = join(&all.iter().map(|x| short(x)).collect::<Vec<_>>());
            let has_windows = drives.iter().any(|d| d.is_system && all.iter().any(|x| same(x, Path::new(&d.root))));
            match (all.len(), has_windows) {
                (1, true) => t!("Drive {} and everything Windows needs to start", names),
                (1, false) => t!("Drive {}", names),
                (_, true) => t!("Drives {}, and everything Windows needs to start", names),
                (_, false) => t!("Drives {}", names),
            }
        }
        What::Files(all) => match &all[..] {
            [one] => one.display().to_string(),
            all => {
                // where they are, each place once
                let mut places: Vec<String> = Vec::new();
                for root in all.iter().filter_map(|x| x.ancestors().last()).map(short) {
                    if !places.contains(&root) {
                        places.push(root);
                    }
                }
                t!("{} items on {}", all.len(), join(&places))
            }
        },
    }
}
pub fn target(target: &Target) -> String {
    match target {
        Target::Folder(to) => to.display().to_string(),
        Target::Server { name, .. } => t!("server \"{}\"", name),
    }
}
pub fn icon(what: &What, to: &Target) -> Icon {
    match (what, to) {
        (What::Drives(_), _) => Icon::Pc,
        (_, Target::Server { .. }) => Icon::Folder,
        (_, Target::Folder(to)) if is_on_network(to) => Icon::NetworkDrive,
        _ => Icon::Usb,
    }
}
pub fn is_on_network(path: &Path) -> bool {
    path.as_os_str().to_string_lossy().starts_with(r"\\")
}
/// For the middle of a sentence, which would go on in the next line after "E:" otherwise.
pub fn in_one_line(path: &Path) -> String {
    path.display().to_string().replace(":\\", ":\u{2060}\\")
}
/// "C:" for "C:\".
pub fn short(drive: &Path) -> String {
    drive.display().to_string().trim_end_matches('\\').into()
}
pub fn same(a: &Path, b: &Path) -> bool {
    let key = |x: &Path| furl_engine::key_of(x.to_string_lossy().trim_end_matches('\\'));
    key(a) == key(b)
}

// ---- what people can choose

/// "7 days, 4 weeks, 12 months"
pub fn keep(k: &Keep) -> String {
    let parts = [
        (k.last, "newest version", "newest versions"),
        (k.days, "day", "days"),
        (k.weeks, "week", "weeks"),
        (k.months, "month", "months"),
        (k.years, "year", "years"),
    ];
    let said = parts.iter().filter(|x| x.0 != 0).map(|&(n, one, many)| format::plural(n.into(), one, many));
    said.collect::<Vec<_>>().join(", ")
}
const NONE: Keep = Keep { last: 0, days: 0, weeks: 0, months: 0, years: 0 };
pub const USUAL: Keep = Keep { days: 7, weeks: 4, months: 12, ..NONE };
/// What is offered, from little to much. Never only a number of versions, see `profile::goes_by_date`. What somebody has now is there as well.
pub fn keeps(now: Option<Keep>) -> Vec<Keep> {
    let mut all =
        vec![Keep { days: 7, weeks: 4, ..NONE }, USUAL, Keep { days: 30, weeks: 12, months: 24, years: 10, ..NONE }];
    all.extend(now.filter(|k| !all.contains(k)));
    all
}
pub const RANKS: [(Rank, &str); 3] = [(Rank::Lowest, "Lowest"), (Rank::Low, "Low"), (Rank::Normal, "Normal")];
pub fn rank(rank: Rank) -> &'static str {
    RANKS.iter().find(|x| x.0 == rank).map_or("", |x| words::of(x.1))
}
/// 0 for no limit.
pub fn network(most_mb: u32) -> String {
    if most_mb == 0 { t!("No limit").into() } else { format!("{most_mb} MB/s") }
}
/// 0 for all that the PC has.
pub fn threads(n: u32) -> String {
    if n == 0 { t!("All").into() } else { n.to_string() }
}
/// What is offered on a PC with so many, and what somebody has now.
pub fn threads_to_choose(all: u32, now: u32) -> Vec<u32> {
    let mut few = vec![1, 2, 3, 4, 6, 8, 12, 16, 24, 32, 48, 64, 96, 128];
    few.retain(|n| *n < all);
    if now != 0 && !few.contains(&now) {
        few.push(now);
        few.sort_unstable();
    }
    few.insert(0, 0);
    few
}
pub fn limit(bytes: u64) -> String {
    if bytes == 0 { t!("No limit").into() } else { format::size_round(bytes) }
}
pub fn every_hours(n: u32) -> String {
    if n == 1 { t!("Every hour").into() } else { t!("Every {} hours", n) }
}

/// "Windows (C:)"
pub fn drive_name(d: &Drive) -> String {
    let letter = short(Path::new(&d.root));
    if d.label.is_empty() { t!("Drive {}", letter) } else { format!("{} ({letter})", d.label) }
}
pub fn drive_about(d: &Drive) -> String {
    let (used, size) = (format::size_round(d.used), format::size_round(d.size));
    match (d.as_image, d.is_system) {
        (false, _) => {
            t!("{} used of {}. Windows can't back up this drive as a whole. Choose folders instead.", used, size)
        }
        (_, true) => t!("{} used of {}, and the hidden partitions that Windows needs to start", used, size),
        _ => t!("{} used of {}", used, size),
    }
}

// ---- other PCs

pub fn pc_about(pc: &Pc) -> String {
    if pc.backups == 0 {
        return t!("No backups").into();
    }
    let backups = format::plural(pc.backups.into(), "backup", "backups");
    if pc.size == 0 { backups } else { format!("{backups}, {}", format::size_round(pc.size)) }
}
/// How it is, and if something is wrong: what that means and what to do.
pub fn pc_status(pc: &Pc) -> (String, Tok, String) {
    if !pc.is_read {
        return pc_backups(pc);
    }
    // whoever hasn't done that himself has to see it, whatever else there is to say
    let reading = t!(
        "Somebody has typed a code from here and can read the backups of {} until tomorrow. If you didn't want that, choose \"Stop restoring\" in its menu.",
        pc.name
    );
    let about = if pc.warning.is_some() { format!("{reading} {}", pc_backups(pc).2) } else { reading };
    (t!("Being restored").into(), Tok::Warn, about)
}
fn pc_backups(pc: &Pc) -> (String, Tok, String) {
    let Some(warning) = &pc.warning else {
        return match pc.last {
            Some(at) => (backed_up(at), Tok::Good, String::new()),
            None => (t!("No backup yet").into(), Tok::Text2, String::new()),
        };
    };
    match warning {
        Warning::Missing { days } => (
            none_for((*days).into()),
            Tok::Warn,
            t!("Check that {} is turned on and connected to your network.", pc.name),
        ),
        Warning::Unusual { backup, is_less, .. } => (
            t!("Unusual backup").into(),
            Tok::Bad,
            if *is_less {
                t!(
                    "The last backup of \"{}\" has less than half of the files of the one before. Somebody may have deleted the files on {}. Nothing was deleted here, and nothing will be until you say it's fine.",
                    backup,
                    pc.name
                )
            } else {
                t!(
                    "The last backup of \"{}\" has far more new data than usual. Somebody may have encrypted the files on {}. Nothing was deleted here, and nothing will be until you say it's fine.",
                    backup,
                    pc.name
                )
            },
        ),
        Warning::Full => (
            t!("Out of space").into(),
            Tok::Bad,
            t!("{} has used all the space it may have here. Give each PC more space above.", pc.name),
        ),
        Warning::Damaged { backup, why } => (
            t!("Problem with a backup").into(),
            Tok::Bad,
            t!(
                "\"{}\": {} Check {} and the drive with the backups, then start a new backup with another name. Old versions of this one stay until you click \"OK, I've seen it\".",
                backup,
                words::of_any(why),
                pc.name
            ),
        ),
        Warning::Untidy { backup, why } => (
            t!("Old versions can't be deleted").into(),
            Tok::Warn,
            t!(
                "Old versions of \"{}\" stay for now, and Furl Backup tries again tomorrow. {}",
                backup,
                words::of_any(why)
            ),
        ),
    }
}
/// What matters most comes first.
pub fn urgency(pc: &Pc) -> u8 {
    match pc.warning {
        Some(Warning::Unusual { .. }) => 0,
        Some(Warning::Damaged { .. }) => 1,
        Some(Warning::Full) => 2,
        Some(Warning::Missing { .. }) => 3,
        Some(Warning::Untidy { .. }) => 4,
        None => 5,
    }
}
pub fn tested(at: u64, wrong: u32) -> String {
    match wrong {
        0 => dated(
            at,
            [
                "Once a month, this PC tests all backups. Last test: today at {}, everything OK.",
                "Once a month, this PC tests all backups. Last test: yesterday at {}, everything OK.",
                "Once a month, this PC tests all backups. Last test: {}, everything OK.",
            ],
        ),
        n => t!("The last test on {} found problems: {}.", format::month_and_day(at), damaged(n)),
    }
}
fn damaged(n: u32) -> String {
    format::plural(n.into(), "damaged backup", "damaged backups")
}

// ---- a new backup

/// What it is called until somebody gives it another name, with the name of this PC in front: backups of several PCs can lie side by side. Names of files are the same in every language. `is_free`: whether no other backup has it.
/// About a backup that is there already, below its name.
pub fn existing(x: &Existing) -> String {
    if !x.refused.is_empty() {
        return words::of_any(&x.refused);
    }
    let versions = format::plural(x.versions.into(), "version", "versions");
    x.last.map_or(versions.clone(), |at| t!("{}, last one {}", versions, from(at)))
}
/// Below the list, if somebody has chosen one of them.
pub fn what_it_means(x: &Existing) -> String {
    let rule = t!(
        "The next backup reads everything and adds what's new. Your choice under \"Old versions\" also goes for the versions that are already there, so a stricter rule deletes some of them."
    );
    if x.has_files && !x.names.is_empty() {
        return format!("{} {rule}", t!("It has {}. Choose on the left where they are now.", x.names.join(", ")));
    }
    rule.into()
}
pub fn suggested_name(what: &What, view: &View, is_free: impl Fn(&str) -> bool) -> String {
    let of_path = |x: &PathBuf| match x.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => format!("Drive {}", short(x).trim_matches([':', '\\']).replace('\\', " ")),
    };
    let name = match what {
        What::Drives(all)
            if all.iter().any(|x| view.drives.iter().any(|d| d.is_system && same(x, Path::new(&d.root)))) =>
        {
            "Whole PC".into()
        }
        What::Drives(all) | What::Files(all) => all.first().map_or_else(|| "Backup".into(), of_path),
    };
    // nobody knows it before the service has answered
    let name = if view.pc.is_empty() { name } else { format!("{} - {name}", view.pc) };
    let another = (2..).map(|n| format!("{name} {n}"));
    std::iter::once(name.clone()).chain(another).find(|x| is_free(x)).unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::pretended;

    #[test]
    fn names_for_new_backups() {
        let view = pretended::many(0);
        let free = |_: &str| true;
        let files = |all: &[&str]| What::Files(all.iter().map(PathBuf::from).collect());
        for (what, name) in [
            (What::Drives(vec![r"c:\".into(), r"G:\".into()]), "Desktop - Whole PC"),
            (What::Drives(vec![r"G:\".into()]), "Desktop - Drive G"),
            (files(&[r"D:\Work\Plans 2026", r"D:\x"]), "Desktop - Plans 2026"),
            (files(&[r"D:\"]), "Desktop - Drive D"),
            (files(&[r"\\NAS\Photos\"]), "Desktop - Drive NAS Photos"),
            (files(&[]), "Desktop - Backup"),
        ] {
            assert_eq!(suggested_name(&what, &view, free), name, "{what:?}");
        }
        let taken = ["Desktop - Whole PC", "Desktop - Whole PC 2"];
        let what = What::Drives(vec![r"C:\".into()]);
        assert_eq!(suggested_name(&what, &view, |x| !taken.contains(&x)), "Desktop - Whole PC 3");
        assert_eq!(suggested_name(&what, &View { pc: String::new(), ..view }, free), "Whole PC");
    }
    #[test]
    fn places() {
        let drives = pretended::many(0).drives;
        let files = |all: &[&str]| what(&What::Files(all.iter().map(PathBuf::from).collect()), &drives);
        let whole = |all: &[&str]| what(&What::Drives(all.iter().map(PathBuf::from).collect()), &drives);
        assert_eq!(whole(&[r"C:\"]), "Drive C: and everything Windows needs to start");
        assert_eq!(whole(&[r"C:\", r"G:\"]), "Drives C: and G:, and everything Windows needs to start");
        assert_eq!((whole(&[r"G:\"]), whole(&[r"F:\", r"G:\"])), ("Drive G:".into(), "Drives F: and G:".into()));
        assert_eq!(files(&[r"D:\Music"]), r"D:\Music");
        assert_eq!(files(&[r"D:\a", r"D:\b"]), "2 items on D:");
        assert_eq!(files(&[r"D:\a", r"E:\b", r"\\NAS\Share\c"]), r"3 items on D:, E: and \\NAS\Share");
    }
    #[test]
    fn a_backup_that_is_going_on() {
        let far = HowFar {
            done: 1_000_000_000,
            total: 4_000_000_000,
            added: 310 << 20,
            files: 3420,
            files_total: 12_041,
            seconds: 75,
            speed: 85 << 20,
            memory: 1_240 << 20,
            is_finishing: false,
        };
        let all = "85 MB/s \u{b7} 3,420 of 12,041 files \u{b7} up to 1.2 GB of memory \u{b7} 310 MB added to the backup \u{b7} running for 1:15 \u{b7} about 3:45 left";
        assert_eq!(facts(&far), all);
        // a drive, and one of which nobody knows how large it is
        assert_eq!(
            facts(&HowFar { files: 0, files_total: 1, added: 0, memory: 0, ..far }),
            "85 MB/s \u{b7} running for 1:15 \u{b7} about 3:45 left"
        );
        assert_eq!(
            facts(&HowFar { total: 0, done: 5, files_total: 0, seconds: 9, added: 0, speed: 0, memory: 0, ..far }),
            "running for 0:09"
        );
        assert!(!facts(&HowFar { done: far.total, ..far }).contains("left") && facts(&HowFar::default()).is_empty());
        let mut b = pretended::many(1).backups.remove(0);
        b.state = State::Running(HowFar { is_finishing: true, ..far });
        assert_eq!((&status(&b).head[..], status(&b).progress), ("Finishing...", Some(1.0)));
    }
    /// Nobody may read that it isn't tested yet, or nothing at all, if a backup has come across damage.
    #[test]
    fn damage_without_a_date() {
        let b = pretended::tested().backups.pop().unwrap();
        assert_eq!(status(&b).head, "Part of this backup is damaged");
        assert_eq!(is_good(b.test.as_ref().unwrap()), "Damage was found during a backup");
    }
    #[test]
    fn how_many_threads() {
        assert_eq!(threads_to_choose(8, 0), [0, 1, 2, 3, 4, 6]);
        // from a PC that had more
        assert_eq!(threads_to_choose(4, 20), [0, 1, 2, 3, 20]);
        assert_eq!((threads_to_choose(1, 0), &threads(0)[..], &threads(6)[..]), (vec![0], "All", "6"));
    }
    #[test]
    fn rules() {
        assert_eq!(keep(&Keep { days: 7, weeks: 1, months: 12, ..NONE }), "7 days, 1 week, 12 months");
        assert_eq!(keep(&Keep { last: 5, ..NONE }), "5 newest versions");
        let own = Keep { years: 3, ..NONE };
        assert!(keeps(Some(own)).contains(&own) && keeps(None).iter().all(|k| *k != NONE));
        assert_eq!(keeps(keeps(None).pop()).len(), keeps(None).len());
    }
}
