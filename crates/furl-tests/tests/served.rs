//! All tests of archives that keep versions once more, but a backup server keeps the archives, and everything goes through the protocol. Only those with a password and those of an older Furl lie where they lie, as the server does not take
//! them. `server::around` sees to that, and it goes by the name of this program.
#[path = "versions.rs"]
mod versions;

use furl_tests::*;

/// Or all of these tests would say nothing.
#[test]
fn the_server_is_asked() {
    let s = Scratch::new("asked");
    let (archive, folder) = (s.join("a.furl"), s.join("in"));
    let o = at_level(furl_engine::Level::Fast);
    for number in 1..=3 {
        save(folder.join(format!("{number}.txt")), format!("file number {number}"));
        let before = server::count();
        good(elsewhere::snapshot(&archive, &inputs_in(&folder), &o, None, &never()), "a version");
        assert_eq!(server::count(), before + 1, "to add version {number}");
        good(open_with(&archive, "").and_then(|a| a.check()), "open");
        assert_eq!(server::count(), before + 2, "to read it");
    }
}
