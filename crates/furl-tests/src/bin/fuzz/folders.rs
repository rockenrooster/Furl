//! Folders as people have them, with the same files in several places. Nobody spoils anything here: what has been packed has to come out again, whatever
//! the level, the size of groups, the way to the disk. Also when files are added, and from every version.
use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering::Relaxed;

use furl_engine::archive::group::PATIENCE;
use furl_engine::*;
use furl_tests::{
    Content, Files, Quietly, Rng, SmallGroups, a_folder, contents_of, files_in, inputs_in, leave_in_memory, make,
    open_with, save,
};

use crate::desk::{Desk, Unmapped};
use crate::watch::{begin_case, check, clear, count, end_case, full, note, options, print_tally, run_cases};

/// Everything that is in an archive, one way and the other, against what should be there.
fn is_all_there(desk: &Desk, a: &dyn Archive, want: &Files, rng: &mut Rng, what: &str) {
    let tested = a.check();
    if !check(tested.is_ok(), format!("{what}: test fails with {}", full(&tested.err()))) {
        return;
    }
    let files: Vec<usize> = (0..a.entries().len()).filter(|&i| !a.entries()[i].is_folder()).collect();
    check(files.len() == want.len(), format!("{what}: {} files instead of {}", files.len(), want.len()));
    // one by one takes long, as each needs all of its group
    for _ in 0..2.min(files.len()) {
        let i = *rng.pick(&files);
        let name = &a.entries()[i].path;
        let same = a.whole(i).is_ok_and(|data| want.get(name) == Some(&data));
        check(same, format!("{what}: {name} is not what it was"));
    }
    // which goes other ways
    clear(&desk.out);
    let r = a.extract_all(&desk.out);
    check(r.is_ok(), format!("{what}: extract fails with {}", full(&r.err())));
    check(files_in(&desk.out) == *want, format!("{what}: other files on the disk"));
}
fn open_and_look(desk: &Desk, password: &str, want: &Files, rng: &mut Rng, what: &str) {
    match open_with(&desk.archive, password) {
        Ok(a) => is_all_there(desk, &*a, want, rng, what),
        Err(e) => _ = check(false, format!("{what}: open fails with {}", full(&e))),
    }
}
fn put(folder: &Path, files: &Files) {
    clear(folder);
    files.iter().for_each(|(name, data)| save(folder.join(name), data));
}

pub fn run(seconds: f64) {
    let desk = Desk::new();
    let folder = desk.more.join("folder");
    let mut content = Content::new("folders");
    let usual = [&PATIENCE.file, &PATIENCE.folder, &PATIENCE.few].map(|x| x.load(Relaxed));
    run_cases("folders", seconds, |rng| {
        content.rng = Rng::from(rng.number());
        let mut files = a_folder(&mut content);
        put(&folder, &files);
        // photos are for the highest level alone
        let level = if rng.one_in(2) { *rng.pick(&[Level::Maximum, Level::Ultra]) } else { *rng.pick(&Level::ALL) };
        let megabytes = *rng.pick(&[0, 0, 1, 2]);
        let _small = (megabytes != 0).then(|| SmallGroups::of(megabytes));
        // as for large files, and as for large folders
        let are_large = rng.one_in(2);
        PATIENCE.file.store(if are_large { 0 } else { usual[0] }, Relaxed);
        PATIENCE.few.store(if are_large { 0 } else { usual[2] }, Relaxed);
        PATIENCE.folder.store(*rng.pick(&[usual[1], u64::MAX]), Relaxed);
        let password = if rng.one_in(6) { "secret" } else { "" };
        let threads = *rng.pick(&[1, options().threads]);
        let options = CreateOptions { level, threads, password: password.into(), ..Default::default() };
        note(format!("{} files, {level:?}, groups of {megabytes} MB, {threads} threads", files.len()));
        let _unmapped = Unmapped::if_(rng.one_in(4));
        begin_case();
        _ = fs::remove_file(&desk.archive);
        let versions = rng.one_in(4);
        let pack = |to: &Path| match versions {
            true => snapshot(to, &inputs_in(&folder), &options, NO_PROGRESS, &StopToken::new()),
            false => make(to, &inputs_in(&folder), &options),
        };
        let made = pack(&desk.archive);
        if check(made.is_ok(), format!("cannot be packed: {}", full(&made.err()))) {
            count(format!("{level:?}{}", if versions { ", versions" } else { "" }));
            open_and_look(&desk, password, &files, rng, "new");
            // the same once more, after others have left something in memory
            if password.is_empty() && !versions && rng.one_in(3) {
                count("twice");
                let again = desk.more.join("again.furl");
                leave_in_memory(rng.pick(&["somebody wrote these words before ", "0123456789 ", "\0\x01"]));
                let made = pack(&again).is_ok();
                check(made && contents_of(&again) == contents_of(&desk.archive), "another archive than the first time");
                _ = fs::remove_file(&again);
            }
            // and something is added, which may have much in common with what is there
            if rng.one_in(3) {
                let first = files.clone();
                let more = if rng.one_in(2) { a_folder(&mut content) } else { files.clone() };
                files.extend(
                    more.into_iter().filter(|_| !rng.one_in(3)).map(|(name, data)| (format!("more/{name}"), data)),
                );
                put(&folder, &files);
                let r = match versions {
                    true => pack(&desk.archive),
                    false => {
                        let u = UpdateRequest { add: inputs_in(&folder), ..Default::default() };
                        update(&desk.archive, &u, &options, NO_PROGRESS, &StopToken::new())
                    }
                };
                if check(r.is_ok(), format!("nothing can be added: {}", full(&r.err()))) {
                    count("added");
                    open_and_look(&desk, password, &files, rng, "with more");
                    if versions {
                        match open_version(&desk.archive, password, 1, &StopToken::new()) {
                            Ok(a) => is_all_there(&desk, &*a, &first, rng, "the first version"),
                            Err(e) => _ = check(false, format!("the first version: {}", full(&e))),
                        }
                    }
                }
            }
        }
        end_case();
        clear(&desk.out);
    });
    PATIENCE.file.store(usual[0], Relaxed);
    PATIENCE.folder.store(usual[1], Relaxed);
    PATIENCE.few.store(usual[2], Relaxed);
    clear(&folder);
    print_tally();
}
