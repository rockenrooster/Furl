//! Hostile archives: takes good ones, spoils them in ways that leave every checksum right, and watches what the engine
//! makes of them. It may refuse them. It must not crash, hang, eat up the memory, write outside the chosen folder, panic,
//! or report success when something is missing or wrong.
//!
//! ```text
//! cargo fuzz [--quick] [--seconds N] [--seed N] [--only attacks|codecs|archives|leftovers|folders|versions|server|images|formats] [--case N] [--from N]
//!            [--threads N] [--processors N] [--patience SECONDS] [--memory MB] [--folder PATH] [--keep] [--stay] [--guard]
//!
//! --processors  stay on so many       --patience, --memory  what a case may take      --folder  where to work
//! --keep        in "furl-fuzz" there, which stays             --stay  wait for a debugger when something hangs
//! --guard       every block of memory lies between pages that nobody may touch, and is gone when it is given back; slower
//!
//! attacks   archives made by hand, one for every trick that came to mind, and a system that fails
//! codecs    spoiled input for each decoder on its own, between pages that nobody may touch
//! archives  random damage to the blocks, index, header and names of whole archives
//! leftovers  archives that were damaged on their way: all that can still be had comes out at once
//! folders   nothing is spoiled: folders with the same files in several places have to come out of the archive as they were
//! versions  the same for archives that keep versions, and the power fails while one is added or taken out
//! server    what somebody can send to a backup server who has taken over a PC, and what a server can say to a PC
//! images    disks and volumes with nonsense in their tables, of which somebody wants to have an image, or to have them on a smaller drive
//! formats   ZIP, TAR, GZIP, LZ4, ZPAQ and 7z files and disks put together from random parts; FURL_WITHOUT_7ZIP=1 and FURL_OLD_LIBRARY=1 as for the tests
//! ```
//!
//! A failure prints the command that repeats it. When the process dies, "now.txt" in its folder says what it was doing.
mod attacks;
mod codecs;
mod damage;
mod desk;
mod faults;
mod folders;
mod formats;
mod images;
mod leftovers;
mod model;
mod older;
mod restore;
mod server;
mod system;
mod vandal;
mod versions;
mod watch;
mod zpaq;

use std::process::{Command, Output, Stdio, exit};
use std::sync::atomic::Ordering::Relaxed;
use std::time::Instant;
use std::{env, fs, path::PathBuf};

use furl_engine::Level;
use furl_engine::archive::index::Codec;
use furl_engine::archive::io;
use furl_engine::archive::program::{MARK, PLACE};
use furl_engine::archive::read::KEEP_AT_MOST;
use furl_engine::base::{Buffer, SLACK, guard, memory};
use furl_engine::card::Program;
use furl_tests::handmade::program;
use furl_tests::{Content, Kind, Mistake, Packer, Pretended, Rng, SmallGroups, Wrap, pretended};

use desk::{Desk, Expected};
use model::{Base, NewFile, honestly, make_base, unlikely, write};
use vandal::Vandal;
use watch::{Options, begin_story, clear, literal, note, options, print_tally, run_cases};

/// Archives to begin with, with something for every lane.
fn bases(c: &mut Content, rng: &mut Rng) -> (Vec<Base>, usize) {
    use Kind::*;
    use Level::*;
    // The first files are as large as can be, and of the first kinds, so that every lane has something to do.
    let mut files = |count: usize, most: usize, kinds: &[Kind]| -> Vec<NewFile> {
        let folders = ["", "docs/", "docs/deep/er/", "src/a b c/"];
        (0..count)
            .map(|i| {
                let first = i < 2;
                let kind = if first { kinds[i % kinds.len()] } else { *rng.pick(kinds) };
                let size = if first { most } else { rng.size(most) };
                let (folder, end) = (*rng.pick(&folders), *rng.pick(&[".txt", ".dat"]));
                NewFile::new(format!("{folder}file {i}{end}"), c.make(kind, size))
            })
            .collect()
    };
    let all = Kind::ALL;
    let mut of = |name, count, most, kinds: &[Kind], level| {
        let password = if name == "encrypted" { "secret" } else { "" };
        make_base(name, &files(count, most, kinds), level, password)
    };
    let mut list = vec![
        of("text", 12, 200_000, &[Text, Code], Balanced),
        of("UTF-16", 8, 300_000, &[Wide, Wide, Text], Balanced),
        of("UTF-16, fast", 4, 500_000, &[Wide], Fast),
        of("tables", 5, 300_000, &[Table], Balanced),
        of("programs", 6, 500_000, &[Program], Balanced),
        of("programs, fast", 4, 700_000, &[Program], Fast),
        of("sound and pictures", 6, 400_000, &[Sound, Picture], Balanced),
        of("random", 6, 100_000, &[Random], Balanced),
        of("dense", 4, 1_200_000, &[Dense], Balanced),
        of("photographs", 6, 250_000, &[Photos], Maximum),
        of("repeats", 8, 200_000, &[Repeats, Zeros], Balanced),
        of("mixed", 20, 100_000, &all, Fast),
        of("mixed, dense", 8, 150_000, &all, Maximum),
        of("mixed, smallest", 8, 150_000, &all, Ultra),
        of("mixed, stored", 10, 50_000, &all, Store),
        of("many", 120, 3_000, &all, Balanced),
        of("encrypted", 8, 60_000, &all, Balanced),
        of("packed files", 10, 120_000, &[Packed, Packed, Text, Table], Balanced),
        of("packed files, smallest", 8, 200_000, &[Packed], Maximum),
    ];
    let mut holes = files(8, 80_000, &[Text, Code, Table, Program, Random]);
    (holes[3].locked, holes[6].locked) = (true, true);
    list.push(make_base("holes", &holes, Balanced, ""));
    let folders = ["a/", "a/b/", "nothing", "c/d"].map(|name| NewFile::new(name, Vec::new()));
    list.push(make_base("folders", &folders, Balanced, ""));
    // Text with fields in a fixed order, as in JSON. That is what goes to the codec that mixes contexts; what the other kinds make up goes elsewhere.
    let mut records = |lines: usize, noise: usize, wide: bool| -> Vec<u8> {
        let mut text = String::new();
        for i in 0..lines {
            let (a, b, on) = (rng.below(100_000), rng.below(500), rng.one_in(3));
            text += &format!("{{\"id\": {i}, \"user\": \"name{b}\", \"score\": {a}, \"active\": {on}, \"hash\": \"");
            (0..noise).for_each(|_| text += &format!("{:016x}", rng.number()));
            text += "\"},\n";
        }
        if wide { text.encode_utf16().flat_map(u16::to_le_bytes).collect() } else { text.into_bytes() }
    };
    // with random numbers in every second file, little text gets shorter in another way
    let several =
        (0..6).map(|i| NewFile::new(format!("{i}.json"), records(300 + 200 * i, usize::from(i == 1), i % 3 == 2)));
    let few = make_base("records", &several.collect::<Vec<_>>(), Ultra, "");
    let large: Vec<_> = (0..4).map(|i| NewFile::new(format!("{i}.json"), records(8000, i % 2, i == 3))).collect();
    let small_groups = SmallGroups::of(1);
    let many = make_base("records in several groups", &large, Ultra, "secret");
    drop(small_groups);
    for (b, least) in [(&few, 1), (&many, 2)] {
        let mixed = b.model.index.groups.iter().flat_map(|g| &g.blocks).filter(|k| k.codec == Codec::Mixed).count();
        watch::check(mixed >= least, format!("only {mixed} blocks of \"{}\" are mixed", b.name));
    }
    list.extend([few, many]);
    // enough programs for several LZ blocks, most of which a single file does not need
    let libraries: Vec<_> =
        (0..8).map(|i| NewFile::new(format!("lib {i}.dll"), c.make(Program, 300_000 + 25_000 * i))).collect();
    list.push(make_base("libraries", &libraries, Fast, ""));
    // several groups, most of which repeat something of others: whole files, the ends of files, and some with changes
    let mut versions = Vec::new();
    for (i, kind) in [Program, Text, Table, Random, Code].into_iter().enumerate() {
        let first = c.make(kind, 380_000 + 10_000 * i);
        let changed = [&first[..100_001], b"something new", &first[130_000..]].concat();
        for (version, b) in [first.clone(), changed, first[200_000..].to_vec(), first].into_iter().enumerate() {
            versions.push(NewFile::new(format!("version {version}/file {i}.dat"), b));
        }
    }
    // the same files once more, but packed as in a ZIP file
    let mut with_packed = versions.clone();
    for (i, f) in versions.iter().enumerate().step_by(3) {
        let stream = Packer::usual(i % 5).pack(&f.data, rng);
        with_packed.push(NewFile::new(format!("packed {i}.dat"), Wrap::Zip.around(&stream, &f.data, rng)));
    }
    let small_groups = SmallGroups::of(1);
    list.push(make_base("versions", &versions, Balanced, ""));
    list.push(make_base("versions, fast", &versions, Fast, ""));
    list.push(make_base("versions, smallest", &versions, Maximum, "secret"));
    drop(small_groups);
    let small_groups = SmallGroups::of(2);
    list.push(make_base("versions, packed as well", &with_packed, Maximum, ""));
    drop(small_groups);
    // the usual level leaves some that peculiar packers have made as they are, and now and then all of them
    let again = |b: &Base| b.model.index.groups.iter().map(|g| g.remakes.len()).sum::<usize>();
    let packed: usize = list.iter().filter(|b| b.name.starts_with("packed")).map(again).sum();
    let as_well: usize = list.iter().filter(|b| b.name.ends_with("as well")).map(again).sum();
    watch::check(packed != 0 && as_well != 0, format!("only {packed} and {as_well} streams are made again"));
    for b in &list[list.len() - 4..] {
        let far = b.model.index.groups.iter().filter(|g| g.far_copies().next().is_some()).count();
        watch::check(far >= 2, format!("only {far} groups of \"{}\" copy from others", b.name));
    }
    let small = list.len();
    if !options().quick {
        // several blocks per lane, which refer to each other, and enough text for teams of threads
        let mut of = |name, files: &[(&str, Kind, usize)], level| {
            let files: Vec<_> = files.iter().map(|(name, kind, n)| NewFile::new(*name, c.make(*kind, *n))).collect();
            make_base(name, &files, level, "")
        };
        let big = [
            ("book.txt", Text, 9_000_000),
            ("lib.dll", Program, 3_500_000),
            ("log.txt", Code, 6_000_000),
            ("table.bin", Table, 2_000_000),
            ("photo", Dense, 3_000_000),
            ("song.wav", Sound, 2_000_000),
        ];
        list.push(of("big", &big, Balanced));
        let big = [("lib.dll", Program, 5_000_000), ("copies", Repeats, 2_500_000), ("log.txt", Code, 3_000_000)];
        list.push(of("big, fast", &big, Fast));
    }
    (list, small)
}

/// Sometimes, as if it could unpack itself.
fn behind_a_program(file: Vec<u8>, rng: &mut Rng) -> Vec<u8> {
    if !rng.one_in(6) {
        return file;
    }
    let by = if rng.one_in(2) { MARK } else { "Furl unpacks itself, 0.9." };
    let mut all = program(0x400 + rng.below(70_000), by);
    note(format!("behind a program of {} bytes{}", all.len(), if by == MARK { "" } else { ", an old one" }));
    all.resize(all.len() + if rng.one_in(2) { 0 } else { rng.below(5000) }, 0);
    all.extend_from_slice(&file);
    all
}

fn archives(seconds: f64) {
    let mut rng = Rng::from(options().seed);
    let mut content = Content::new("archives");
    let (bases, small) = bases(&mut content, &mut rng);
    let mut blocks = std::collections::BTreeMap::new();
    for b in bases.iter().flat_map(|b| &b.model.index.groups).flat_map(|g| &g.blocks) {
        *blocks.entry(format!("{:?}", b.codec)).or_insert(0) += 1;
    }
    println!("beginning with {} archives, blocks: {blocks:?}", bases.len());
    let desk = Desk::new();
    let all = Expected { good: true, all_steps: true, refused: false };
    // first as they are: what cannot be put together again says nothing about the engine
    if options().one.is_none() && options().from == 0 {
        for b in &bases {
            begin_story(&format!("the unspoiled archive \"{}\"", b.name));
            let mut m = b.model.clone();
            desk.try_everything(&write(&mut m, &mut honestly), &m.password, &mut rng, all);
        }
    }
    // still longer than the processors take for a block
    pretended::PAUSE.store(50, Relaxed);
    run_cases("archives", seconds, |rng| {
        // what later groups need is kept, or restored again
        KEEP_AT_MOST.store(if rng.one_in(2) { 0 } else { u64::MAX }, Relaxed);
        // sorted blocks go to a graphics card, one that may make mistakes
        let mistakes = Mistake::ALL.into_iter().filter(|m| *m != Mistake::Late).collect::<Vec<_>>();
        let how = rng.one_in(2).then(|| *rng.pick(&mistakes));
        let _card = how.map(|how| Pretended::card(Some(how), 0, Program::GoesOn { note: None }));
        if let Some(how) = how {
            note(format!("with a card, mistake: {how:?}"));
        }
        if rng.one_in(8) {
            note("an unlikely archive");
            memory::trim();
            content.rng = Rng::from(rng.number());
            let mut model = unlikely::make(&mut content, rng);
            let is_too_much = unlikely::needs_too_many_lines(&model);
            if is_too_much {
                note("its pictures need more lines than the format allows");
            }
            let file = behind_a_program(write(&mut model, &mut honestly), rng);
            let expected = Expected { good: !is_too_much, refused: is_too_much, all_steps: rng.one_in(2) };
            return desk.try_everything(&file, "", rng, expected);
        }
        let most = if rng.one_in(25) { bases.len() } else { small };
        let b = &bases[rng.below(most)];
        note(format!("\"{}\"", b.name));
        memory::trim(); // so that every case is charged for what it takes itself
        let mut v = Vandal::new(b, rng);
        let file = v.work();
        let file = behind_a_program(file, v.rng);
        let password = std::mem::take(&mut v.model.password);
        desk.try_everything(&file, &password, rng, Expected::default());
    });
    print_tally();
}

fn read_options() -> Options {
    let mut o = Options {
        seed: 1,
        seconds: 60.0,
        quick: false,
        keep: false,
        stay: false,
        only: String::new(),
        one: None,
        from: 0,
        threads: 8,
        processors: 0,
        patience: 20.0,
        memory: 3000,
        folder: env::temp_dir(),
    };
    let mut args = env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = || {
            args.next().unwrap_or_else(|| {
                println!("{a} needs a value");
                exit(1);
            })
        };
        fn number<T: std::str::FromStr>(s: String) -> T {
            s.parse().unwrap_or_else(|_| {
                println!("{s} is not a number");
                exit(1);
            })
        }
        match a.as_str() {
            "--quick" => (o.quick, o.seconds) = (true, 3.0),
            "--keep" => o.keep = true,
            "--stay" => o.stay = true,
            "--guard" => guard::switch_on(),
            "--stumble" => stumble(number(value())),
            "--seconds" => o.seconds = number(value()),
            "--seed" => o.seed = number(value()),
            "--only" => o.only = value(),
            "--case" => o.one = Some(number(value())),
            "--from" => o.from = number(value()),
            "--threads" => o.threads = number(value()),
            "--processors" => o.processors = number(value()),
            "--patience" => o.patience = number(value()),
            "--memory" => o.memory = number(value()),
            // gets a folder of ours: it is cleared in the end
            "--folder" => o.folder = std::path::absolute(PathBuf::from(value())).unwrap(),
            _ => {
                println!("unknown: {a}");
                exit(1);
            }
        }
    }
    let name = if o.keep { "furl-fuzz".into() } else { format!("furl-fuzz-{}", std::process::id()) };
    o.folder.push(name);
    o
}

/// Makes one of the mistakes that the guard is there for, and does not come back if it finds out.
fn stumble(way: u32) -> ! {
    system::watch_for_crashes();
    let small = vec![1u8; 100];
    let large = Buffer::<u8>::with_size(1 << 20);
    let (at, far) = (small.as_ptr().cast_mut(), large.ptr().cast_mut());
    unsafe {
        match way {
            0 => at.add(100).write_volatile(1),
            1 => far.add(large.len() + SLACK).write_volatile(1),
            2 => _ = far.add(large.len() + SLACK).read_volatile(),
            3 => {
                drop(small);
                at.write_volatile(1);
            }
            4 => {
                drop(large);
                at.write_volatile(far.read_volatile());
            }
            5 => {
                at.sub(1).write_volatile(0);
                drop(small);
            }
            _ => exit(1),
        }
    }
    exit(0)
}
/// The guard itself: each of these mistakes has to end the program.
fn try_guard() {
    let program = env::current_exe().unwrap();
    for way in 0..6 {
        let mut same = Command::new(&program);
        let r = same.args(["--guard", "--stumble", &way.to_string()]).stdout(Stdio::null()).output();
        // It ends like that because of the mistake, and not before it for another reason: for some days it did, and all was said to be well.
        // What was written around a block shows when that is given back. The guard says so itself then and ends the program, which is no crash that anybody could catch.
        let says_so = |r: &Output| String::from_utf8_lossy(&r.stderr).contains("somebody has written around a block");
        let noticed =
            r.is_ok_and(|r| if way == 5 { !r.status.success() && says_so(&r) } else { r.status.code() == Some(2) });
        watch::check(noticed, format!("the guard does not notice mistake number {way}"));
    }
}

fn main() {
    let start = Instant::now();
    _ = watch::OPTIONS.set(read_options());
    let o = options();
    fs::create_dir_all(literal(&o.folder)).unwrap();
    watch::keep_story_in(&o.folder.join("now.txt"));
    faults::install();
    io::set_part_size(1 << 20);
    watch::watch_for_crashes();
    watch::behave();
    watch::limit_memory((o.memory + 5000) << 20);
    watch::start_watching();
    println!("seed {}", o.seed);
    furl_tests::start(); // FURL_WITHOUT_7ZIP, FURL_OLD_LIBRARY
    if guard::is_on() {
        try_guard();
    }
    // archives of older versions that unpack themselves get this one when they are changed
    let module = o.folder.join("Furl.sfx");
    fs::write(literal(&module), program(20_000, MARK)).unwrap();
    *PLACE.lock().unwrap() = Some(module);
    let stage = |name: &str, share: f64, run: &dyn Fn(f64)| {
        if o.only.is_empty() || o.only == name {
            run(if o.only.is_empty() { o.seconds * share } else { o.seconds });
        }
    };
    stage("attacks", 0.0, &|_| attacks::run());
    stage("codecs", 0.15, &codecs::run);
    stage("archives", 0.25, &archives);
    stage("leftovers", 0.05, &leftovers::run);
    stage("folders", 0.1, &folders::run);
    stage("versions", 0.15, &versions::run);
    stage("server", 0.1, &server::run);
    stage("images", 0.05, &images::run);
    stage("formats", 0.15, &formats::run);
    let (failed, checks, seconds) = (watch::failures(), watch::checks(), start.elapsed().as_secs_f64());
    if failed != 0 {
        println!("{failed} of {checks} checks FAILED, {seconds:.1} s");
    } else {
        println!("all {checks} checks passed, {seconds:.1} s");
    }
    if !o.keep {
        _ = env::set_current_dir(env::temp_dir());
        watch::let_go_of_story();
        clear(&literal(&o.folder));
        _ = fs::remove_dir(literal(&o.folder));
    }
    exit(i32::from(failed != 0));
}
