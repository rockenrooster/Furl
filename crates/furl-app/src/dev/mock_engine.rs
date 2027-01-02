//! A fake engine for working on the app: believable archives and believable timing, no files touched, ever.
//!
//! ```text
//! any.furl      a mixed project of a few thousand entries
//! any.zip       the same as an archive of another kind; the name says which: any.7z, any.tar.gz ...
//! any.rar       and of a kind that can only be read: any.iso, any.tar.lz4, any.gz ...
//! huge.*        1,000,000 entries, half of them in one folder
//! empty.*       nothing at all
//! odd.*         two files with names that Windows does not take
//! alike.*       names that only differ in case, and a file with the name of a folder
//! many.*        40,000 files in one folder: too many for one frame
//! locked.*      needs the password "furl"
//! broken.*      fails with Errc::Corrupt
//! *torn*        opens, but the end is missing: extracting or testing everything says so in the end
//! *kept*        what the end of a torn one leaves in doubt does not replace files that are there
//! *hopeless*    nothing comes out of a torn one
//! *damaged*     one of its files is damaged
//! *mixed*       one of its files has another password
//! *foreign*     nobody here knows how its files are packed, but for the empty ones, and for the first one if it is *mixed* as well
//! *failing*     the disk that it lies on does not read all of it
//! *forgetful*   the memory of the PC is faulty
//! strange.*     fails with Errc::Unsupported
//! any.furl.exe  an archive that unpacks itself; "opens" in its name: and wants to have a program opened afterwards
//! any.exe       the same, but for
//! program.exe   a program without anything in it
//! links.*       has something in it that would get lost, so it cannot be changed whatever its kind
//! *whole pc*    the backup of a PC: nothing but the image of a disk. "*two disks*" has one more, "*odd disks*" some that nobody can look into
//! *drives*      with the one before and with versions: what is on the disk is that of a PC, and one drive is locked
//! *versions*    keeps 14 versions; the older ones have fewer files. Only .furl and .zpaq can do that
//! *lost*        with versions: there was a newer state, but nobody can read it
//! *slow*        with versions, or if it is the image of a disk: it takes two seconds to open it
//! *quick*       jobs take 0.3 s instead of 4 s
//! *clean*       jobs without conflicts and skipped files
//! *again*       all of its files but one are there already, with the same contents
//! *unsound*     a new one that is tested before it counts is not what it should be
//! *outside*     links in what goes into it lead elsewhere
//! *twice*       and so do others in what these lead to
//! *mistake*     jobs come upon a mistake in Furl itself, and mistaken.* cannot even be opened for that
//! ```
//! What `create()` made in this process opens again as the kind it was asked for, with its password.
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use furl_engine::archive::ledger::Lost;
use furl_engine::archive::program::Settings;
use furl_engine::*;

/// As if this were Windows 10, whose library cannot make TAR.ZST archives.
pub static OLD_WINDOWS: AtomicBool = AtomicBool::new(false);
pub fn can_make(format: Format) -> Result<()> {
    if OLD_WINDOWS.load(Relaxed) && format == Format::TarZst {
        return Err(Error::new(Errc::Unsupported, base::system::NEEDS_ZSTD, ""));
    }
    Ok(())
}
/// What the last job that extracts or tests was told about threads.
pub static THREADS: AtomicU32 = AtomicU32::new(0);
const DAY: u64 = 864_000_000_000;
/// A day in December 2025.
const LATEST: u64 = 134_108_352_000_000_000;

fn lower(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}
fn stem_of(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = name[..name.len() - extension_length(&name)].to_lowercase();
    DISK_EXTENSIONS.iter().find_map(|end| name.strip_suffix(end)).map(String::from).unwrap_or(name)
}
/// Whether that is a part of the name, or of that of the archive in which it lies.
fn says(path: &Path, part: &str) -> bool {
    let around = path.parent().filter(|around| format_of(around) == Some(Format::Furl));
    [Some(path), around].into_iter().flatten().any(|path| stem_of(path).contains(part))
}
fn failed<T>(code: Errc, detail: &str, path: &Path, os_code: u32) -> Result<T> {
    Err(error(code, detail, path, os_code))
}
fn error(code: Errc, detail: &str, path: impl Into<PathBuf>, os_code: u32) -> Error {
    Error { code, detail: detail.into(), path: path.into(), os_code }
}

/// A mistake in the program, if the name wants one.
fn slip(path: &Path) {
    assert!(!says(path, "mistake"), "this one is on purpose");
}

// ---- contents

/// `std::mt19937_64`, so that the archives are the same as those of the C++ version of this file were.
struct Random {
    state: [u64; 312],
    at: usize,
}
impl Random {
    fn new(seed: u64) -> Self {
        let mut state = [seed; 312];
        for i in 1..312 {
            let before = state[i - 1];
            state[i] = (before ^ (before >> 62)).wrapping_mul(6_364_136_223_846_793_005).wrapping_add(i as u64);
        }
        Self { state, at: 312 }
    }
    fn next(&mut self) -> u64 {
        if self.at == 312 {
            for i in 0..312 {
                let x = (self.state[i] & !0x7FFF_FFFF) | (self.state[(i + 1) % 312] & 0x7FFF_FFFF);
                let odd = if x & 1 != 0 { 0xB502_6F5A_A966_19E9 } else { 0 };
                self.state[i] = self.state[(i + 156) % 312] ^ (x >> 1) ^ odd;
            }
            self.at = 0;
        }
        let mut x = self.state[self.at];
        self.at += 1;
        x ^= (x >> 29) & 0x5555_5555_5555_5555;
        x ^= (x << 17) & 0x71D6_7FFF_EDA6_0000;
        x ^= (x << 37) & 0xFFF7_EEE0_0000_0000;
        x ^ (x >> 43)
    }
    /// From 0 to 1.
    fn share(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn between(&mut self, a: f64, b: f64) -> f64 {
        self.share() * (b - a) + a
    }
    fn below(&mut self, n: u64) -> u64 {
        loop {
            let product = u128::from(self.next()) * u128::from(n);
            let rest = product as u64;
            if rest >= n || rest >= n.wrapping_neg() % n {
                return (product >> 64) as u64;
            }
        }
    }
    /// Around 1, over orders of magnitude.
    fn spread(&mut self, sigma: f64) -> f64 {
        loop {
            let (a, b) = (2.0 * self.share() - 1.0, 2.0 * self.share() - 1.0);
            let s = a * a + b * b;
            if s < 1.0 && a != 0.0 && b != 0.0 {
                return ((-2.0 * s.ln() / s).sqrt() * a * sigma).exp();
            }
        }
    }
    fn pick(&mut self, from: &[&'static str]) -> &'static str {
        from[self.below(from.len() as u64) as usize]
    }
}

struct Tree {
    random: Random,
    entries: Vec<Entry>,
}
impl Tree {
    fn when(&mut self, days: u64) -> u64 {
        LATEST - days * DAY - (self.random.share() * DAY as f64) as u64
    }
    fn folder(&mut self, path: &str, age_days: u64) {
        let modified = self.when(age_days);
        let (path, kind) = (path.into(), EntryKind::Folder);
        self.entries.push(Entry { path, kind, modified, attributes: 0x10, ..Default::default() });
    }
    fn file(&mut self, path: impl Into<String>, typical_size: f64, ratio: f64) {
        self.file_from(path, typical_size, ratio, 1);
    }
    fn file_from(&mut self, path: impl Into<String>, typical_size: f64, ratio: f64, newest_days: u64) {
        // Sizes in the wild spread over orders of magnitude around a typical one.
        let size = (typical_size * self.random.spread(0.75)).max(0.0) as u64;
        let ratio = (ratio * self.random.between(0.75, 1.25)).clamp(0.02, 1.0);
        let days = newest_days + (self.random.share().powi(3) * 900.0) as u64;
        let modified = self.when(days);
        self.entries.push(Entry {
            path: path.into(),
            kind: EntryKind::File,
            size,
            packed: size.min((size as f64 * ratio) as u64 + 24),
            modified,
            attributes: 0x20,
            checksum: self.random.next(),
            ..Default::default()
        });
    }
    /// "quay_loader"
    fn name(&mut self) -> String {
        let role = self.random.pick(&ROLES);
        format!("{}_{role}", self.random.pick(&NOUNS))
    }
    fn take(mut self) -> Vec<Entry> {
        self.entries.sort_by(|a, b| a.path.encode_utf16().cmp(b.path.encode_utf16()));
        self.entries.dedup_by(|b, a| a.path == b.path);
        self.entries
    }
}

const NOUNS: [&str; 35] = [
    "anchor",
    "beacon",
    "buoy",
    "cargo",
    "chart",
    "compass",
    "crane",
    "current",
    "deck",
    "dock",
    "ferry",
    "fog",
    "harbour",
    "horizon",
    "hull",
    "jetty",
    "keel",
    "lantern",
    "lighthouse",
    "mast",
    "mooring",
    "pier",
    "pilot",
    "quay",
    "rigging",
    "rope",
    "rudder",
    "sail",
    "signal",
    "tide",
    "tug",
    "wake",
    "water",
    "weather",
    "winch",
];
const ROLES: [&str; 22] = [
    "cache",
    "controller",
    "editor",
    "factory",
    "index",
    "layout",
    "loader",
    "model",
    "panel",
    "parser",
    "pool",
    "queue",
    "reader",
    "renderer",
    "scheduler",
    "state",
    "store",
    "system",
    "table",
    "test",
    "view",
    "writer",
];

fn make_project() -> Vec<Entry> {
    let mut t = Tree { random: Random::new(20_251_221), entries: Vec::new() };
    // Source code: many small files that shrink well.
    t.folder("src", 1);
    for module in ["audio", "core", "editor", "engine", "net", "physics", "render", "scripting", "ui", "world"] {
        let base = format!("src/{module}");
        t.folder(&base, 1);
        for _ in 0..74 {
            let name = t.name();
            t.file(format!("{base}/{name}.cpp"), 14_000.0, 0.19);
            t.file(format!("{base}/{name}.hpp"), 3_600.0, 0.26);
        }
        t.folder(&format!("{base}/detail"), 5);
        for _ in 0..18 {
            let name = t.name();
            t.file(format!("{base}/detail/{name}.inl"), 5_200.0, 0.24);
        }
    }
    t.folder("src/render/shaders", 3);
    for i in 0..96 {
        let (b, a) = (t.random.pick(&NOUNS), t.random.pick(&NOUNS));
        t.file(format!("src/render/shaders/{a}_{b}{}", if i % 2 != 0 { ".vert" } else { ".frag" }), 2_900.0, 0.3);
    }

    // Textures, sprites, photographs.
    t.folder("assets", 2);
    t.folder("assets/textures", 2);
    for set in ["harbour", "interior", "ships", "sky", "terrain"] {
        let base = format!("assets/textures/{set}");
        t.folder(&base, 8);
        for i in 1..=38 {
            let noun = t.random.pick(&NOUNS);
            t.file(format!("{base}/{noun}_{i:02}_albedo.png"), 96_000.0, 0.93);
            t.file(format!("{base}/{noun}_{i:02}_normal.dds"), 170_000.0, 0.52);
        }
    }
    t.folder("assets/reference", 30);
    for i in 0..64 {
        t.file_from(format!("assets/reference/IMG_{:04}.jpg", 2217 + i * 3), 310_000.0, 0.985, 20);
    }

    // Sound.
    t.folder("assets/audio", 4);
    t.folder("assets/audio/music", 4);
    t.folder("assets/audio/effects", 4);
    for track in [
        "01 Morning on the quay",
        "02 Slack water",
        "03 The long pier",
        "04 Fog signal",
        "05 Under way",
        "06 Night ferry",
        "07 Lanterns",
        "08 Home before the tide",
    ] {
        t.file_from(format!("assets/audio/music/{track}.flac"), 2_100_000.0, 0.97, 12);
    }
    for i in 0..140 {
        let noun = t.random.pick(&NOUNS);
        t.file(format!("assets/audio/effects/{noun}_{:02}.wav", i % 12 + 1), 88_000.0, 0.58);
    }

    // Programs and libraries.
    t.folder("bin", 1);
    for name in ["harbour.exe", "harbour-editor.exe", "asset-packer.exe"] {
        t.file(format!("bin/{name}"), 4_600_000.0, 0.31);
    }
    for name in ["physics.dll", "audio.dll", "net.dll", "scripting.dll", "d3dcompiler_47.dll", "freetype.dll"] {
        t.file(format!("bin/{name}"), 1_400_000.0, 0.34);
    }
    t.folder("bin/symbols", 1);
    for name in ["harbour.pdb", "harbour-editor.pdb", "physics.pdb"] {
        t.file(format!("bin/symbols/{name}"), 7_200_000.0, 0.17);
    }

    // Writing, in many languages.
    t.folder("docs", 6);
    t.folder("docs/guides", 9);
    t.folder("docs/meeting notes", 2);
    for name in [
        "Getting started.md",
        "Building on Windows.md",
        "Level design.md",
        "Lighting.md",
        "Sound direction.md",
        "Release checklist.md",
        "Style guide.pdf",
        "Contract - final (signed).pdf",
        "Budget 2026.xlsx",
        "Pitch.pptx",
    ] {
        t.file(format!("docs/guides/{name}"), 42_000.0, 0.36);
    }
    for month in 1..=12 {
        for day in [3, 10, 17, 24] {
            t.file(format!("docs/meeting notes/2025-{month:02}-{day:02}.md"), 6_400.0, 0.38);
        }
    }
    t.folder("localisation", 3);
    for name in [
        "English",
        "Deutsch",
        "Français",
        "Español",
        "Português (Brasil)",
        "Polski",
        "Čeština",
        "Türkçe",
        "Ελληνικά",
        "Русский",
        "Українська",
        "العربية",
        "עברית",
        "हिन्दी",
        "ไทย",
        "한국어",
        "日本語",
        "简体中文",
        "繁體中文",
    ] {
        t.file(format!("localisation/{name}.json"), 118_000.0, 0.24);
    }
    t.folder("localisation/港の歌 - 歌詞と注釈", 14);
    for name in ["第一章 朝の埠頭", "第二章 霧笛", "第三章 帰港"] {
        t.file(format!("localisation/港の歌 - 歌詞と注釈/{name}.txt"), 21_000.0, 0.42);
    }

    // Deep folders and long names.
    let mut deep = String::from("tools");
    t.folder(&deep, 5);
    for part in
        "asset-pipeline/plugins/texture-compression/vendor/third-party/bc7enc/test-data/expected-output".split('/')
    {
        deep = format!("{deep}/{part}");
        t.folder(&deep, 40);
        t.file(format!("{deep}/README.md"), 2_800.0, 0.4);
    }
    let long = "A very long file name that somebody exported from a presentation tool without ever looking at it - copy (2) \
                - reviewed.png";
    t.file(format!("{deep}/{long}"), 640_000.0, 0.96);
    for i in 1..=60 {
        t.file(format!("{deep}/case_{i:03}.bin"), 36_000.0, 0.7);
    }
    for _ in 0..40 {
        let name = t.name();
        t.file(format!("tools/{name}.py"), 5_100.0, 0.27);
    }

    t.folder("tests", 2);
    for _ in 0..180 {
        let name = t.name();
        t.file(format!("tests/{name}_test.cpp"), 7_400.0, 0.2);
    }
    t.folder("tests/empty folder", 60);
    for (name, size, ratio) in [
        ("README.md", 7_200.0, 0.4),
        ("LICENSE.txt", 11_300.0, 0.33),
        ("CHANGELOG.md", 48_000.0, 0.31),
        ("CMakeLists.txt", 6_100.0, 0.28),
        ("harbour.sln", 9_400.0, 0.16),
        (".gitignore", 900.0, 0.5),
        ("build.ps1", 3_100.0, 0.4),
        ("cover.png", 740_000.0, 0.95),
        ("trailer.mp4", 9_800_000.0, 0.99),
    ] {
        t.file(name, size, ratio);
    }
    t.take()
}
fn project() -> &'static [Entry] {
    static PROJECT: OnceLock<Vec<Entry>> = OnceLock::new();
    PROJECT.get_or_init(make_project)
}

fn huge() -> Vec<Entry> {
    const ALL: usize = 1_000_000;
    let (mut out, mut random) = (Vec::with_capacity(ALL), Random::new(7));
    let folder = |path: &str| {
        let (path, kind) = (path.into(), EntryKind::Folder);
        Entry { path, kind, modified: LATEST, attributes: 0x10, ..Default::default() }
    };
    let file = |random: &mut Random, path: String, typical: u64, percent: u64| {
        let size = typical / 2 + random.next() % typical;
        let modified = LATEST - random.next() % (DAY * 600);
        let (kind, attributes, checksum) = (EntryKind::File, 0x20, random.next());
        Entry { path, kind, size, packed: size * percent / 100, modified, attributes, checksum, start: 0 }
    };
    out.push(folder("frames"));
    for i in 0..500_000 {
        out.push(file(&mut random, format!("frames/frame_{i:06}.png"), 180_000, 94));
    }
    out.push(folder("sensors"));
    for station in 0..498 {
        let base = format!("sensors/station {station:03}");
        out.push(folder(&base));
        for i in 0..1000 {
            let noun = NOUNS[(random.next() % NOUNS.len() as u64) as usize];
            let path = format!("{base}/{noun}-{i:03}.{}", if i % 5 != 0 { "csv" } else { "json" });
            out.push(file(&mut random, path, 24_000, 11));
        }
    }
    while out.len() < ALL {
        let path = format!("sensors/summary {}.log", out.len());
        out.push(file(&mut random, path, 9_000, 9));
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn odd() -> Vec<Entry> {
    let mut t = Tree { random: Random::new(7), entries: Vec::new() };
    ["aux", "the end."].iter().for_each(|name| t.file(*name, 9_000.0, 0.4));
    t.take()
}

/// Of a drive that Furl can't look into.
fn closed_drive() -> Vec<Entry> {
    let mut t = Tree { random: Random::new(7), entries: Vec::new() };
    t.file("1 Data (ReFS).img", 9e9, 1.0);
    t.take()
}
fn whole_pc(path: &Path) -> Vec<Entry> {
    let mut t = Tree { random: Random::new(7), entries: Vec::new() };
    t.file("Disk with C.vhdx", 90e9, 0.5);
    if says(path, "two disks") {
        t.file("Disk with D.vhdx", 300e9, 0.7);
    }
    if says(path, "odd disks") {
        ["Closed disk.vhdx", "Slow disk.vhdx", "Strange.vhdx"].iter().for_each(|name| t.file(*name, 9e9, 0.7));
    }
    t.take()
}
/// What is on the disk of a PC: files of a person, and many more that are none of his.
fn on_drives() -> Vec<Entry> {
    let of = |folder: &str, x: &Entry| Entry { path: format!("{folder}/{}", x.path), ..x.clone() };
    let mut all: Vec<Entry> = Vec::new();
    for folder in ["Windows/System32", "Users/Anna/AppData/Local", "Users/Anna/Documents/Harbour"] {
        all.extend(project().iter().map(|x| of(&format!("3 Basic data partition/{folder}"), x)));
    }
    let mut t = Tree { random: Random::new(7), entries: Vec::new() };
    t.file("1 EFI system partition/EFI/Boot/bootx64.efi", 3e6, 0.5);
    t.file("3 Basic data partition/Users/Anna/NTUSER.DAT", 9e5, 0.3);
    t.file("3 Basic data partition/pagefile.sys", 9e9, 0.3);
    t.file("4 Archive (BitLocker).img", 9e10, 1.0);
    all.extend(t.take());
    let mut there: BTreeSet<String> = all.iter().filter(|x| x.is_folder()).map(|x| x.path.clone()).collect();
    for path in all.iter().map(|x| x.path.clone()).collect::<Vec<_>>() {
        for (at, _) in path.match_indices('/') {
            if there.insert(path[..at].to_string()) {
                all.push(Entry {
                    path: path[..at].into(),
                    kind: EntryKind::Folder,
                    attributes: 0x10,
                    ..Default::default()
                });
            }
        }
    }
    all.sort_by(|a, b| a.path.cmp(&b.path));
    all
}
fn alike() -> Vec<Entry> {
    let mut t = Tree { random: Random::new(7), entries: Vec::new() };
    for name in ["Docs/a.txt", "docs/b.txt", "notes", "notes/child.txt", "Report.txt"] {
        t.file(name, 9_000.0, 0.4);
    }
    t.take()
}
fn many() -> Vec<Entry> {
    let mut t = Tree { random: Random::new(7), entries: Vec::new() };
    (0..40_000).for_each(|i| t.file(format!("item {i:05}.txt"), 9_000.0, 0.4));
    t.take()
}

// ---- pretend work

/// Counts up to `total` bytes over `seconds`, with a speed that wanders, naming files as it goes.
struct Work<'a> {
    phase: Phase,
    total: u64,
    ratio: f64,
    files: u32,
    seconds: f64,
    progress: Option<ProgressFn<'a>>,
    stop: &'a StopToken,
}
impl Work<'_> {
    /// `name(i)` gives the i-th file; `at_file(i)` may stop the work by returning false.
    fn run(&self, name: impl Fn(u32) -> String, mut at_file: impl FnMut(u32) -> bool) -> bool {
        let (start, mut paused, mut last_file) = (Instant::now(), Duration::ZERO, 0);
        let mut stood_still = Duration::ZERO; // which the real clock does not count either
        let mut told = Progress::default();
        loop {
            let before = Instant::now();
            // the real one says now and then that nothing has changed
            while self.stop.paused() && !self.stop.cancelled() {
                self.progress.iter().for_each(|progress| progress(&told));
                std::thread::sleep(Duration::from_millis(50));
            }
            if self.stop.stopped() {
                return false;
            }
            stood_still += before.elapsed();
            paused += before.elapsed();
            let t = ((start.elapsed() - paused).as_secs_f64() / self.seconds).min(1.0);
            let wander = 0.035 * (t * 9.4248).sin() * (1.0 - t) + 0.02 * (t * 25.1327).sin() * (1.0 - t);
            let done = if t >= 1.0 { 1.0 } else { (t + wander).clamp(0.0, 1.0) };
            let file = self.files.min((done * f64::from(self.files)) as u32);
            while last_file < file {
                let before = Instant::now();
                if !at_file(last_file) {
                    return false;
                }
                paused += before.elapsed();
                last_file += 1;
            }
            let bytes_done = (done * self.total as f64) as u64;
            told = Progress {
                phase: if t >= 1.0 { Phase::Finishing } else { self.phase },
                bytes_total: self.total,
                bytes_done,
                bytes_packed: (bytes_done as f64 * self.ratio) as u64,
                files_total: self.files,
                files_done: file,
                seconds: (start.elapsed() - stood_still).as_secs_f64(),
                current: if self.files > 0 { name(file.min(self.files - 1)) } else { String::new() },
            };
            self.progress.iter().for_each(|progress| progress(&told));
            if t >= 1.0 {
                return true;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}
fn cancelled<T>() -> Result<T> {
    Err(Errc::Cancelled.into())
}
fn duration_for(path: &Path, normal: f64) -> f64 {
    if says(path, "quick") { 0.3 } else { normal }
}

// ---- what happened to archives in this process, so that opening them again shows it

#[derive(Default)]
struct Edits {
    added: Vec<String>,
    removed: Vec<String>,
}
/// What an archive is, by its name or by how it was created.
#[derive(Clone, Default)]
struct Nature {
    format: Format,
    password: String,
    open_after: String,
}
#[derive(Default)]
struct Memory {
    edits: HashMap<String, Edits>,
    created: HashMap<String, Nature>,
    /// Of those that keep any, as soon as somebody has asked.
    versions: HashMap<String, Vec<Version>>,
}
fn memory() -> MutexGuard<'static, Memory> {
    static MEMORY: OnceLock<Mutex<Memory>> = OnceLock::new();
    MEMORY.get_or_init(Mutex::default).lock().unwrap()
}
fn nature_of(path: &Path) -> Nature {
    if let Some(nature) = memory().created.get(&lower(path)) {
        return nature.clone();
    }
    let password = if stem_of(path) == "locked" { "furl" } else { "" };
    Nature { format: format_of(path).unwrap_or(Format::Other), password: password.into(), ..Default::default() }
}
fn is_disk(path: &Path) -> bool {
    let name = path.to_string_lossy().to_lowercase();
    DISK_EXTENSIONS.iter().any(|e| name.ends_with(e))
}
fn name_of(format: Format, path: &Path) -> String {
    if let Some(info) = find_format(format) {
        return info.name.into();
    }
    if is_disk(path) {
        return path.extension().unwrap_or_default().to_string_lossy().to_uppercase();
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = name[name.len() - extension_length(&name) + 1..].to_uppercase();
    if name == "RAR" { "RAR 5".into() } else { name.replacen('.', ", ", 1) }
}

/// Those files that were there then.
fn at_that_time(created: u64) -> impl Fn(&&Entry) -> bool {
    move |e| e.is_folder() || e.modified <= created
}
fn count_up(v: &mut Version, entries: &[Entry]) {
    (v.files, v.folders, v.bytes) = (0, 0, 0);
    for e in entries.iter().filter(at_that_time(v.created)) {
        v.files += u32::from(!e.is_folder());
        v.folders += u32::from(e.is_folder());
        v.bytes += e.size;
    }
}
/// One every nine days.
fn make_versions() -> Vec<Version> {
    let (count, mut before) = (14, 0);
    let version = |number: u32| {
        let created = LATEST + 3 * DAY - u64::from(count - number) * 9 * DAY - u64::from(number % 5) * DAY / 11;
        let mut v = Version { number, created, ..Default::default() };
        count_up(&mut v, project());
        for e in project().iter().filter(|e| e.modified > before && e.modified <= created) {
            v.read += e.size;
            v.added += e.packed;
        }
        before = created;
        match number {
            4 => v.comment = "Before the move to the new renderer".into(),
            9 => v.left_out = 2,
            12 => (v.read, v.added) = (0, 7),
            _ => {}
        }
        v
    };
    (1..=count).map(version).collect()
}
/// Empty if it keeps none.
fn versions_of(path: &Path) -> Vec<Version> {
    let is_zpaq = path.extension().is_some_and(|e| e == "zpaq");
    let named = says(path, "versions") && (is_zpaq || format_of(path) == Some(Format::Furl));
    let mut memory = memory();
    match memory.versions.get(&lower(path)) {
        Some(known) => known.clone(),
        None if named => memory.versions.entry(lower(path)).or_insert(make_versions()).clone(),
        None => Vec::new(),
    }
}
pub fn keeps_versions(path: &Path) -> Option<bool> {
    let own = format_of(path) == Some(Format::Furl) && !says(path, "broken");
    own.then(|| !versions_of(path).is_empty())
}
/// Adds one to those that there are.
fn add_version(path: &Path, read: u64, added: u64, comment: &str) -> Version {
    let mut all = versions_of(path);
    if all.is_empty() {
        // what was in there so far
        let mut first = Version { number: 1, created: LATEST + 3 * DAY, ..Default::default() };
        count_up(&mut first, project());
        (first.read, first.added) = (first.bytes, first.bytes / 7);
        all.push(first);
    }
    let last = all.last().unwrap();
    let mut v = Version { number: last.number + 1, created: last.created + 9 * DAY, read, added, ..Default::default() };
    v.comment = comment.into();
    count_up(&mut v, project());
    all.push(v.clone());
    memory().versions.insert(lower(path), all);
    v
}

fn below(entry: &str, folder: &str) -> bool {
    entry.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}
/// What the engine takes "notes" and "notes/" for, and folders of the same name for Windows.
fn takes(gone: &str, entries: &[Entry]) -> impl Fn(&Entry) -> bool + use<> {
    let (folder, is_file) = (gone.to_lowercase(), entries.iter().any(|e| !e.is_folder() && e.path == gone));
    let gone = gone.to_string();
    move |e| match folder.strip_suffix('/') {
        Some(folder) => below(&e.path.to_lowercase(), folder) && (e.is_folder() || e.path.len() > folder.len()),
        None if is_file => !e.is_folder() && e.path == gone,
        None => below(&e.path.to_lowercase(), &folder),
    }
}
fn apply_edits(path: &Path, entries: &mut Vec<Entry>) {
    let memory = memory();
    let Some(edits) = memory.edits.get(&lower(path)) else { return };
    for gone in &edits.removed {
        let takes = takes(gone, entries);
        entries.retain(|e| !takes(e));
    }
    for added in &edits.added {
        entries.retain(|e| e.path != *added);
        entries.push(Entry {
            path: added.clone(),
            kind: EntryKind::File,
            size: 184_000,
            packed: 61_000,
            modified: LATEST + 5 * DAY,
            attributes: 0x20,
            checksum: 1,
            ..Default::default()
        });
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
}

// ---- the archive

const DAMAGED_FILE: &str = "assets/audio/music/04 Fog signal.flac";
const FOREIGN: &str = "Furl doesn't support Brotli compression.";
const LOCKED_FILE: &str = "assets/audio/music/07 Lanterns.flac";
struct MockArchive {
    path: PathBuf,
    info: ArchiveInfo,
    entries: Vec<Entry>,
}
impl MockArchive {
    fn new(path: &Path, mut entries: Vec<Entry>, format: Format, encrypted: bool) -> Self {
        let own = format.is_own();
        let format_name = name_of(format, path);
        let mut info = ArchiveInfo {
            format,
            can_change: format != Format::Other && !says(path, "links") && !says(path, "torn"),
            encrypted,
            has_checksums: format != Format::Tar && format_name != "ISO" && !is_disk(path),
            is_disk: is_disk(path),
            format_name,
            ..Default::default()
        };
        for e in &mut entries {
            if !own {
                e.checksum = 0;
            }
            if format == Format::Tar || is_disk(path) {
                e.packed = e.size;
            }
        }
        let mut methods: Vec<MethodShare> = Vec::new();
        for e in &entries {
            if e.is_folder() {
                info.folders += 1;
                continue;
            }
            info.files += 1;
            info.bytes_unpacked += e.size;
            info.bytes_packed += e.packed;
            let ratio = if e.size != 0 { e.packed as f64 / e.size as f64 } else { 0.0 };
            let name = match () {
                _ if format == Format::Zip => {
                    if ratio > 0.9 {
                        "Stored"
                    } else {
                        "Deflate"
                    }
                }
                _ if !own => &info.format_name,
                _ if ratio > 0.9 => "Stored",
                _ if ratio > 0.45 => "Picture and sound",
                _ if e.path.ends_with(".exe") || e.path.ends_with(".dll") => "Executable",
                _ => "Text",
            };
            let i = methods.iter().position(|m| m.name == name).unwrap_or_else(|| {
                methods.push(MethodShare { name: name.into(), ..Default::default() });
                methods.len() - 1
            });
            methods[i].bytes_in += e.size;
            methods[i].bytes_packed += e.packed;
        }
        methods.sort_by_key(|m| std::cmp::Reverse(m.bytes_in));
        info.methods = methods;
        info.bytes_packed += 412 + u64::from(info.files) * if own { 6 } else { 600 };
        if info.files > 0 && find_format(format).is_some_and(|f| f.comments) {
            info.comment = "Nightly build of the harbour project, with symbols.".into();
        }
        if own {
            info.created = LATEST + 3 * DAY;
            info.format_version = 1;
            info.blocks = (info.bytes_unpacked / (4 << 20)) as u32 + u32::from(info.files > 0);
            info.bytes_deduplicated = info.bytes_unpacked / 37;
        }
        info.more_behind = says(path, "joined");
        Self { path: path.into(), info, entries }
    }
    fn with_versions(mut self, versions: Vec<Version>, shown: u32) -> Self {
        let last = versions.last().unwrap().number;
        self.info.format_version = 4;
        self.info.comment.clear();
        self.info.can_change &= shown == last;
        self.info.damaged = says(&self.path, "lost");
        if self.info.damaged {
            self.info.flaw = Lost::Unreadable.text(last);
        }
        self.info.bytes_packed = 26_000 + versions.iter().map(|v| v.added).sum::<u64>();
        (self.info.versions, self.info.version) = (versions, shown);
        self
    }
    fn files_in(&self, which: &[u32]) -> Vec<u32> {
        let all = 0..self.entries.len() as u32;
        let wanted = |i: &u32| {
            let e = &self.entries[*i as usize];
            !e.is_folder()
                && (which.is_empty() || which.iter().any(|&w| below(&e.path, &self.entries[w as usize].path)))
        };
        all.filter(wanted).collect()
    }
}
/// A file that begins with "new", as large and as old as the archive says.
fn write_new(path: &Path, e: &Entry) -> std::io::Result<()> {
    std::fs::write(path, "new")?;
    let file = std::fs::File::options().write(true).open(path)?;
    file.set_len(e.size)?;
    let since_1970 = Duration::from_nanos((e.modified - 116_444_736_000_000_000) * 100);
    file.set_modified(std::time::UNIX_EPOCH + since_1970)
}
impl Archive for MockArchive {
    fn path(&self) -> &Path {
        &self.path
    }
    fn info(&self) -> &ArchiveInfo {
        &self.info
    }
    fn entries(&self) -> &[Entry] {
        &self.entries
    }
    fn extract(
        &self, which: &[u32], destination: &Path, options: &ExtractOptions<'_>, progress: Option<ProgressFn<'_>>,
        stop: &StopToken,
    ) -> Result<Stats> {
        THREADS.store(options.threads, Relaxed);
        slip(&self.path);
        let (start, files) = (Instant::now(), self.files_in(which));
        let of = |i: u32| &self.entries[files[i as usize] as usize];
        let total = files.len() as u32;
        let mut stats = Stats { files: total, ..Default::default() };
        for i in 0..total {
            stats.bytes_in += of(i).size;
            stats.bytes_packed += of(i).packed;
        }
        stats.unchanged = if says(&self.path, "again") { total - 1 } else { 0 };
        let clean = says(&self.path, "clean") || total == 1;
        let work = Work {
            phase: Phase::Extracting,
            total: stats.bytes_in,
            ratio: if stats.bytes_in != 0 { stats.bytes_packed as f64 / stats.bytes_in as f64 } else { 1.0 },
            files: total,
            seconds: if total == 1 { 0.12 } else { duration_for(&self.path, 4.0) },
            progress,
            stop,
        };
        let mut skipped = Vec::new();
        let finished = work.run(
            |i| of(i).path.clone(),
            |i| {
                let e = of(i);
                let target = destination.join(e.path.rsplit('/').next().unwrap());
                let mut skip =
                    |code, why| skipped.push(Skipped { path: target.clone(), reason: error(code, why, &target, 0) });
                if says(&self.path, "damaged") && e.path == DAMAGED_FILE {
                    skip(Errc::Corrupt, "Checksum mismatch.");
                }
                if says(&self.path, "mixed") && e.path == LOCKED_FILE {
                    skip(Errc::WrongPassword, DAMAGED_OR_LOCKED);
                }
                if says(&self.path, "foreign") && e.size != 0 {
                    skip(Errc::Unsupported, FOREIGN);
                }
                // What is opened afterwards is asked about if it is there indeed, and then really written.
                let path = destination.join(&e.path);
                if says(&self.path, "taken") && e.path == settings_of(&self.path).open && path.exists() {
                    let (destination, existing_size, existing_modified) = (&path, e.size, e.modified);
                    let conflict = ConflictInfo { destination, existing_size, existing_modified, incoming: e };
                    let choice = options.on_conflict.map_or(Conflict::Replace, |ask| ask(&conflict));
                    let to = if choice == Conflict::Rename { path.with_extension("2.exe") } else { path };
                    if matches!(choice, Conflict::Replace | Conflict::Rename) {
                        write_new(&to, e).unwrap();
                    }
                    return choice != Conflict::Abort;
                }
                // Three files are "already there".
                let there = !clean && total > 8 && (i == total / 5 || i == total / 3 || i == total / 2);
                let Some(ask) = options.on_conflict.filter(|_| there) else { return true };
                let conflict = ConflictInfo {
                    destination: &target,
                    existing_size: e.size + e.size / 9,
                    existing_modified: e.modified - 40 * DAY,
                    incoming: e,
                };
                let choice = ask(&conflict);
                if choice == Conflict::Skip {
                    skip(Errc::AlreadyExists, "Kept the file that was already there.");
                }
                choice != Conflict::Abort
            },
        );
        if !finished {
            return cancelled();
        }
        if says(&self.path, "full") {
            return failed(Errc::DiskFull, "", destination, 112);
        }
        if says(&self.path, "torn") && total >= self.info.files {
            let what = match () {
                () if says(&self.path, "kept") => OLDER_ONES_STAY,
                () if says(&self.path, "half") => PART_RECOVERED,
                () if says(&self.path, "hopeless") => NOTHING_RECOVERED,
                () => "",
            };
            return failed(Errc::Corrupt, what, &self.path, 0);
        }
        if !clean && total > 100 {
            let target = destination.join("bin").join("harbour.exe");
            let why = "harbour.exe is running. Close it and extract it again.";
            skipped.push(Skipped { reason: error(Errc::AccessDenied, why, &target, 32), path: target });
        }
        // as the real one: also for a folder, but not for single files
        let whole = which.is_empty() || which.iter().any(|&i| self.entries[i as usize].is_folder());
        if whole && !self.info.flaw.is_empty() {
            let reason = error(Errc::NotFound, &self.info.flaw, &self.path, 0);
            skipped.push(Skipped { path: self.path.clone(), reason });
        }
        stats.skipped = skipped;
        stats.disk_fails = says(&self.path, "failing");
        stats.memory_fails = says(&self.path, "forgetful");
        stats.seconds = start.elapsed().as_secs_f64();
        Ok(stats)
    }
    fn test_with_threads(&self, threads: u32, progress: Option<ProgressFn<'_>>, stop: &StopToken) -> Result<Stats> {
        THREADS.store(threads, Relaxed);
        slip(&self.path);
        let (start, files, info) = (Instant::now(), self.files_in(&[]), &self.info);
        let work = Work {
            phase: Phase::Testing,
            total: info.bytes_unpacked,
            ratio: info.bytes_packed as f64 / info.bytes_unpacked.max(1) as f64,
            files: info.files,
            seconds: duration_for(&self.path, 2.4),
            progress,
            stop,
        };
        if !work.run(|i| self.entries[files[i as usize] as usize].path.clone(), |_| true) {
            return cancelled();
        }
        if says(&self.path, "torn") || !info.flaw.is_empty() {
            return failed(Errc::Corrupt, &info.flaw, &self.path, 0);
        }
        let mut skipped = Vec::new();
        if says(&self.path, "damaged") {
            let reason =
                error(Errc::Corrupt, "Part of the archive needed to extract this file is damaged.", &self.path, 0);
            skipped.push(Skipped { path: DAMAGED_FILE.into(), reason });
        }
        let (is_mixed, is_foreign) = (says(&self.path, "mixed"), says(&self.path, "foreign"));
        if is_mixed && !is_foreign {
            let reason = error(Errc::WrongPassword, DAMAGED_OR_LOCKED, &self.path, 0);
            skipped.push(Skipped { path: LOCKED_FILE.into(), reason });
        }
        if is_foreign {
            let reason = error(Errc::Unsupported, FOREIGN, &self.path, 0);
            let all = self.entries.iter().filter(|e| !e.is_folder() && (e.size != 0 || is_mixed));
            let all = all.skip(usize::from(is_mixed));
            skipped.extend(all.map(|e| Skipped { path: e.path.clone().into(), reason: reason.clone() }));
        }
        Ok(Stats {
            bytes_in: info.bytes_unpacked,
            bytes_packed: info.bytes_packed,
            files: info.files - skipped.len() as u32,
            skipped,
            disk_fails: says(&self.path, "failing"),
            memory_fails: says(&self.path, "forgetful"),
            folders: info.folders,
            seconds: start.elapsed().as_secs_f64(),
            ..Default::default()
        })
    }
    fn read(&self, entry: u32, limit: u64) -> Result<Vec<u8>> {
        let Some(e) = self.entries.get(entry as usize) else {
            return failed(Errc::InvalidArgument, "No such entry.", Path::new(""), 0);
        };
        Ok(vec![b'~'; e.size.min(limit).min(1 << 20) as usize])
    }
}

pub fn is_archive(path: &Path) -> bool {
    is_archive_name(&path.to_string_lossy())
        || (format_of(path) == Some(Format::SelfExtracting) && stem_of(path) != "program")
}
pub fn open(path: &Path, password: &str, version: Option<u32>, stop: &StopToken) -> Result<Box<dyn Archive>> {
    open_as(path, password, version, stop, false)
}
pub fn ends_early(path: &Path, _: &StopToken) -> bool {
    says(path, "cut")
}
/// The same without a password, too, if the names in the archive can be read. Furl's own archives encrypt these as well.
pub fn look_into(path: &Path, password: &str, version: Option<u32>, stop: &StopToken) -> Result<Box<dyn Archive>> {
    let nature = nature_of(path);
    let locked = password.is_empty() && !nature.password.is_empty() && nature.format != Format::Furl;
    open_as(path, if locked { &nature.password } else { password }, version, stop, locked)
}
fn open_as(
    path: &Path, password: &str, version: Option<u32>, stop: &StopToken, locked: bool,
) -> Result<Box<dyn Archive>> {
    let stem = stem_of(path);
    for _ in (0..100).filter(|_| (version.is_some() || is_disk(path)) && says(path, "slow")) {
        if stop.stopped() {
            return cancelled();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if !is_archive(path) && !is_disk(path) {
        return failed(Errc::NotAnArchive, "No known signature at the start.", path, 0);
    }
    match &stem[..] {
        "mistaken" => slip(path),
        "missing" => return failed(Errc::NotFound, "The system cannot find the file specified.", path, 2),
        "broken" | "broken cut" => {
            let why = "The index does not match its checksum (expected 9F2C 11D0, found 0000 0000).";
            return failed(Errc::Corrupt, why, path, 0);
        }
        "strange" => {
            return failed(Errc::Unsupported, "Furl doesn't support this archive's compression method.", path, 0);
        }
        _ => {}
    }
    let nature = nature_of(path);
    if password != nature.password && !nature.password.is_empty() {
        let code = if password.is_empty() { Errc::PasswordRequired } else { Errc::WrongPassword };
        return failed(code, "", path, 0);
    }
    let mut entries = match &stem[..] {
        "huge" => huge(),
        "empty" => Vec::new(),
        "odd" => odd(),
        "alike" => alike(),
        "many" => many(),
        "closed disk" => closed_drive(),
        _ if says(path, "whole pc") && !is_disk(path) => whole_pc(path),
        _ if is_disk(path) && path.parent().is_some_and(|around| says(around, "drives")) => on_drives(),
        _ => project().to_vec(),
    };
    // an image has none of its own: what it has in it is what was there then
    let (versions, encrypted) =
        (if is_disk(path) { Vec::new() } else { versions_of(path) }, !nature.password.is_empty());
    if let Some(version) = version.filter(|_| is_disk(path)) {
        let around = versions_of(path.parent().unwrap_or(path));
        let Some(v) = around.iter().find(|v| v.number == version) else {
            return failed(Errc::NotFound, "There is no such version.", path, 0);
        };
        entries.retain(|e| at_that_time(v.created)(&e));
    }
    let Some(last) = versions.last() else {
        apply_edits(path, &mut entries);
        let mut archive = MockArchive::new(path, entries, nature.format, encrypted);
        archive.info.locked = locked;
        return Ok(Box::new(archive));
    };
    let shown = version.unwrap_or(last.number);
    let Some(v) = versions.iter().find(|v| v.number == shown) else {
        return failed(Errc::NotFound, "There is no such version.", path, 0);
    };
    if shown == last.number {
        apply_edits(path, &mut entries);
    } else if !says(path, "whole pc") {
        entries.retain(|e| at_that_time(v.created)(&e));
        // what is newer than that version was not always new: some files had other contents then, some lay elsewhere, and some are gone since
        let later = last.number - shown;
        for (i, e) in entries.iter_mut().enumerate().filter(|(_, e)| !e.is_folder()) {
            match i % 97 {
                x if x < later as usize => (e.size, e.checksum) = (e.size * 9 / 10, e.checksum ^ 1),
                x if x > 97 - later as usize / 3 => e.path = format!("{} (draft)", e.path),
                _ => {}
            }
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
    } else if says(path, "drives") {
        entries.iter_mut().for_each(|e| e.checksum ^= u64::from(shown));
    }
    Ok(Box::new(MockArchive::new(path, entries, nature.format, encrypted).with_versions(versions, shown)))
}

pub fn settings_of(archive: &Path) -> Settings {
    let made = memory().created.get(&lower(archive)).map(|nature| nature.open_after.clone());
    let named = if says(archive, "opens") { "bin/harbour.exe" } else { "" };
    Settings { open: made.unwrap_or(named.into()) }
}

/// As the engine does it before it begins to pack. Returns how many files come from there.
fn ask_about_links(archive: &Path, inputs: &[Input], options: &CreateOptions) -> Result<u32> {
    let (LinksOutside::Ask(ask), Some(first)) = (&options.links_outside, inputs.first()) else { return Ok(0) };
    if !says(archive, "outside") {
        return Ok(0);
    }
    let link = |name: &str, to: &str| LinkOutside { path: first.source.join(name), to: to.into() };
    let first = [
        link("assets\\Fonts", "C:\\Windows\\Fonts"),
        link(
            "notes.txt",
            "C:\\Users\\Kim\\Documents\\Letters and other private things\\Notes for the harbour, 2025.txt",
        ),
        link("Old plans", "D:\\Archive\\Plans"),
    ];
    match ask(&first, false) {
        AboutLinks::Follow if says(archive, "twice") => {}
        AboutLinks::Follow => return Ok(320),
        AboutLinks::LeaveOut => return Ok(0),
        AboutLinks::Abort => return cancelled(),
    }
    match ask(&[link("Old plans\\Costs", "E:\\Costs")], true) {
        AboutLinks::Follow => Ok(420),
        AboutLinks::LeaveOut => Ok(320),
        AboutLinks::Abort => cancelled(),
    }
}

pub fn create(
    archive: &Path, inputs: &[Input], options: &CreateOptions, progress: Option<ProgressFn<'_>>, stop: &StopToken,
) -> Result<Stats> {
    let Some(first) = inputs.first() else {
        return failed(Errc::InvalidArgument, "There is nothing to put into the archive.", Path::new(""), 0);
    };
    slip(archive);
    if says(archive, "full") {
        return failed(Errc::DiskFull, "There is not enough space on the disk.", archive, 112);
    }
    let format = options.format.or_else(|| format_of(archive)).unwrap_or(Format::Furl);
    let Some(kind) = find_format(format) else {
        return failed(Errc::Unsupported, "That kind can only be read.", archive, 0);
    };
    if !options.password.is_empty() && !kind.passwords {
        let why = format!("{} archives cannot have a password.", kind.name);
        return failed(Errc::Unsupported, &why, archive, 0);
    }
    let outside = ask_about_links(archive, inputs, options)?;
    let (ratio, pace) = match options.level {
        _ if format == Format::Tar => (1.0, 1.0),
        Level::Fast => (0.27, 0.5),
        Level::Maximum => (0.19, 1.6),
        Level::Ultra => (0.17, 2.4),
        _ => (0.21, 1.0),
    };
    let (start, names, total) = (Instant::now(), project(), 212 << 20);
    let mut stats = Stats {
        files: 1284 + outside,
        folders: 96,
        bytes_in: total,
        bytes_packed: (total as f64 * ratio) as u64,
        ..Default::default()
    };
    let work = Work {
        phase: Phase::Compressing,
        total,
        ratio,
        files: stats.files,
        seconds: duration_for(archive, 4.0 * pace),
        progress,
        stop,
    };
    let name = |i: u32| names[i as usize * 3 % names.len()].path.clone();
    if !work.run(name, |_| true) {
        return cancelled();
    }
    if options.prove {
        let so_far = start.elapsed().as_secs_f64();
        let on = |p: &Progress| progress.iter().for_each(|f| f(&Progress { seconds: so_far + p.seconds, ..p.clone() }));
        let again = Work { phase: Phase::Testing, seconds: work.seconds / 3.0, progress: Some(&on), ..work };
        if !again.run(name, |_| true) {
            return cancelled();
        }
        if says(archive, "unsound") {
            return failed(
                Errc::Io,
                "The test has shown that not everything would come out again as it was packed, so this was not kept. The memory or a disk of this PC may be faulty.",
                archive,
                0,
            );
        }
    }
    if !says(archive, "clean") {
        for (path, code, os_code) in [
            ("Outlook.pst", Errc::AccessDenied, 32),
            ("cache\\index.lock", Errc::AccessDenied, 5),
            ("Temp\\~WRL2714.tmp", Errc::NotFound, 2),
        ] {
            let path = first.source.join(path);
            stats.skipped.push(Skipped { reason: error(code, "", &path, os_code), path });
        }
    }
    stats.seconds = start.elapsed().as_secs_f64();
    stats.archive = if says(archive, "taken") { numbered_archive(archive, 2) } else { archive.into() };
    let nature = Nature { format, password: options.password.clone(), open_after: options.open_after.clone() };
    let mut memory = memory();
    memory.versions.remove(&lower(&stats.archive));
    memory.created.insert(lower(&stats.archive), nature);
    Ok(stats)
}

pub fn snapshot(
    archive: &Path, inputs: &[Input], options: &CreateOptions, progress: Option<ProgressFn<'_>>, stop: &StopToken,
) -> Result<Stats> {
    let there = archive.exists() || !versions_of(archive).is_empty() || memory().created.contains_key(&lower(archive));
    if !there {
        let mut stats = create(archive, inputs, options, progress, stop)?;
        let mut v = Version { number: 1, created: LATEST + 3 * DAY, ..Default::default() };
        count_up(&mut v, project());
        (v.read, v.added, v.bytes) = (stats.bytes_in, stats.bytes_packed, stats.bytes_in);
        v.left_out = stats.skipped.len() as u32;
        memory().versions.insert(lower(&stats.archive), vec![v.clone()]);
        stats.version = Some(v);
        return Ok(stats);
    }
    if says(archive, "full") {
        return failed(Errc::DiskFull, "There is not enough space on the disk.", archive, 112);
    }
    if options.password != nature_of(archive).password {
        let code = if options.password.is_empty() { Errc::PasswordRequired } else { Errc::WrongPassword };
        return failed(code, "", archive, 0);
    }
    let outside = ask_about_links(archive, inputs, options)?;
    let (start, read, names) = (Instant::now(), 903_646, project());
    let work = Work {
        phase: Phase::Compressing,
        total: read,
        ratio: 0.2,
        files: 50,
        seconds: duration_for(archive, 1.2),
        progress,
        stop,
    };
    if !work.run(|i| names[i as usize * 31 % names.len()].path.clone(), |_| true) {
        return cancelled();
    }
    let v = add_version(archive, read, 3_153, &options.comment);
    Ok(Stats {
        bytes_in: read,
        bytes_packed: v.added,
        files: 50 + outside,
        seconds: start.elapsed().as_secs_f64(),
        archive: archive.into(),
        version: Some(v),
        ..Default::default()
    })
}
pub fn forget(
    archive: &Path, numbers: &[u32], _: &CreateOptions, progress: Option<ProgressFn<'_>>, stop: &StopToken,
) -> Result<Stats> {
    let (start, mut all) = (Instant::now(), versions_of(archive));
    all.retain(|v| !numbers.contains(&v.number));
    if all.is_empty() {
        return failed(Errc::InvalidArgument, "One version has to stay.", archive, 0);
    }
    let (total, seconds) = (40 << 20, duration_for(archive, 0.9));
    let work = Work { phase: Phase::Compressing, total, ratio: 0.2, files: 0, seconds, progress, stop };
    if !work.run(|_| String::new(), |_| true) {
        return cancelled();
    }
    memory().versions.insert(lower(archive), all);
    Ok(Stats { seconds: start.elapsed().as_secs_f64(), archive: archive.into(), ..Default::default() })
}

pub fn update(
    archive: &Path, request: &UpdateRequest, options: &CreateOptions, progress: Option<ProgressFn<'_>>,
    stop: &StopToken,
) -> Result<Stats> {
    if nature_of(archive).format == Format::Other || says(archive, "links") {
        return failed(Errc::Unsupported, "That one can only be read.", archive, 0);
    }
    ask_about_links(archive, &request.add, options)?;
    let (start, total) = (Instant::now(), (request.add.len() as u64 + 1) * 6_400_000);
    let mut stats = Stats {
        files: (request.add.len() + request.remove.len()) as u32,
        bytes_in: total,
        bytes_packed: total / 4,
        ..Default::default()
    };
    let name = |input: &Input| match &input.archive_path[..] {
        "" => input.source.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        path => path.into(),
    };
    let mut names = request.remove.clone();
    names.extend(request.add.iter().map(name));
    if names.is_empty() {
        names.push("comment".into());
    }
    let work = Work {
        phase: Phase::Compressing,
        total,
        ratio: 0.25,
        files: names.len() as u32,
        seconds: duration_for(archive, 0.9),
        progress,
        stop,
    };
    if !work.run(|i| names[i as usize].clone(), |_| true) {
        return cancelled();
    }
    let mut memory = memory();
    let edits = memory.edits.entry(lower(archive)).or_default();
    for gone in &request.remove {
        edits.added.retain(|added| !below(added, gone));
        edits.removed.push(gone.clone());
    }
    for input in &request.add {
        // One name stands for files that are open in another program.
        if input.source.ends_with("Outlook.pst") {
            let path = input.source.clone();
            stats.skipped.push(Skipped { reason: error(Errc::AccessDenied, "", &path, 32), path });
            continue;
        }
        let name = name(input);
        edits.removed.retain(|gone| *gone != name);
        edits.added.push(name);
    }
    stats.seconds = start.elapsed().as_secs_f64();
    drop(memory);
    if !versions_of(archive).is_empty() {
        stats.version = Some(add_version(archive, stats.bytes_in, stats.bytes_packed, ""));
    }
    Ok(stats)
}
