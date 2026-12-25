//! Folders full of files, and what became of them.
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use furl_engine::archive::io::archive_name;
use furl_engine::*;

use crate::system::{attributes_of, modified, unlock};
use crate::{Content, start};

/// A private folder for one test. It goes with it.
pub struct Scratch {
    path: PathBuf,
    count: AtomicU32,
}
impl Scratch {
    pub fn new(name: &str) -> Self {
        start();
        let path = std::env::temp_dir().join(format!("furl-test-{}-{name}", std::process::id()));
        // a program that had this number before may have crashed and left its files here
        _ = remove_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path, count: AtomicU32::new(0) }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn join(&self, name: impl AsRef<Path>) -> PathBuf {
        self.path.join(name)
    }
    /// A folder nobody has used yet.
    pub fn fresh(&self) -> PathBuf {
        let p = self.path.join(format!("x{}", self.count.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(&p).unwrap();
        p
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(e) = remove_all(&self.path) {
            println!("{} stays behind: {e}", self.path.display());
        }
    }
}
/// With files that are read-only.
pub fn remove_all(folder: &Path) -> std::io::Result<()> {
    if !folder.exists() {
        return Ok(());
    }
    each_in(folder, &mut |path, m| unlock(path, m));
    fs::remove_dir_all(folder)
}
pub(crate) fn each_in(folder: &Path, f: &mut dyn FnMut(&Path, &fs::Metadata)) {
    for e in fs::read_dir(folder).unwrap() {
        // what the listing says about folders lags behind
        let path = e.unwrap().path();
        let m = fs::symlink_metadata(&path).unwrap();
        f(&path, &m);
        if m.is_dir() {
            each_in(&path, f);
        }
    }
}

pub fn save(path: impl AsRef<Path>, data: impl AsRef<[u8]>) {
    let path = path.as_ref();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}
pub fn load(path: impl AsRef<Path>) -> Vec<u8> {
    fs::read(path.as_ref()).unwrap_or_else(|e| panic!("{}: {e}", path.as_ref().display()))
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Seen {
    pub folder: bool,
    /// See `system::attributes_of()`.
    pub attributes: u32,
    pub modified: u64,
    /// Of a link: where it leads.
    pub data: Vec<u8>,
}
pub type Tree = BTreeMap<String, Seen>;
pub fn look(root: &Path) -> Tree {
    let mut t = Tree::new();
    each_in(root, &mut |path, m| {
        let own = path.strip_prefix(root).unwrap();
        // what is no Unicode has the name that it gets in archives
        let name = own.to_str().map_or_else(|| archive_name(own.as_os_str()), Into::into);
        let name = name.replace(std::path::MAIN_SEPARATOR, "/");
        let data = match m.is_symlink() {
            true => fs::read_link(path).unwrap().into_os_string().into_encoded_bytes(),
            false if m.is_dir() => Vec::new(),
            false => load(path),
        };
        let seen = Seen { folder: m.is_dir(), attributes: attributes_of(m), modified: modified(m), data };
        t.insert(name, seen);
    });
    t
}
#[track_caller]
pub fn same(a: &Tree, b: &Tree, what: &str) {
    for (name, x) in a {
        let y = b.get(name).unwrap_or_else(|| panic!("{what}: {name} is missing"));
        assert!(x.folder == y.folder && x.data == y.data, "{what}: {name} differs");
        assert_eq!(x.modified, y.modified, "{what}: {name} has another time");
        assert_eq!(x.attributes, y.attributes, "{what}: {name} has other attributes");
    }
    assert_eq!(a.len(), b.len(), "{what}: number of entries");
}

/// Names and contents.
pub type Files = BTreeMap<String, Vec<u8>>;
pub fn files_in(root: &Path) -> Files {
    look(root).into_iter().filter(|(_, x)| !x.folder).map(|(name, x)| (name, x.data)).collect()
}
pub fn files<N: AsRef<str>, D: AsRef<[u8]>>(all: impl IntoIterator<Item = (N, D)>) -> Files {
    all.into_iter().map(|(name, data)| (name.as_ref().to_string(), data.as_ref().to_vec())).collect()
}
#[track_caller]
pub fn same_files(have: &Files, want: &Files, what: &str) {
    let (a, b): (Vec<_>, Vec<_>) = (have.keys().collect(), want.keys().collect());
    assert!(a == b, "{what}: there is {a:?} instead of {b:?}");
    for (name, data) in want {
        assert!(have[name] == *data, "{what}: {name} differs");
    }
}

/// Files of all kinds in a few folders.
pub fn some_files(root: &Path, content: &mut Content, count: usize, most: usize) {
    let folders = ["", "docs", "docs/deep/er", "Größe ünïcode", "日本語", "src/a b c"];
    let ends = [".txt", ".cpp", ".dat", ".exe", "", ".log"];
    for i in 0..count {
        let r = &mut content.rng;
        let size = 1 + r.below(most);
        let (size, folder, end) = (r.below(size), *r.pick(&folders), *r.pick(&ends));
        save(root.join(folder).join(format!("file {i}{end}")), content.any(size));
    }
}

// ---- short forms of what tests do all the time

pub fn never() -> StopToken {
    StopToken::new()
}
/// The contents of the folder, not the folder itself.
pub fn inputs_in(folder: &Path) -> Vec<Input> {
    fs::read_dir(folder).unwrap().map(|e| e.unwrap().path().into()).collect()
}
pub fn input(source: impl Into<PathBuf>, archive_path: &str) -> Input {
    Input { source: source.into(), archive_path: archive_path.into() }
}
pub fn make(archive: impl AsRef<Path>, inputs: &[Input], options: &CreateOptions) -> Result<Stats> {
    create(archive.as_ref(), inputs, options, NO_PROGRESS, &never())
}
pub fn pack(archive: impl AsRef<Path>, folder: &Path, options: &CreateOptions) -> Result<Stats> {
    make(archive, &inputs_in(folder), options)
}
pub fn change(archive: impl AsRef<Path>, request: &UpdateRequest, options: &CreateOptions) -> Result<Stats> {
    update(archive.as_ref(), request, options, NO_PROGRESS, &never())
}
pub fn open_with(archive: impl AsRef<Path>, password: &str) -> Result<Box<dyn Archive>> {
    open(archive.as_ref(), password, &never())
}
/// What can be done with an open archive, with nobody watching.
pub trait Quietly {
    fn extract_all(&self, to: &Path) -> Result<Stats>;
    fn check(&self) -> Result<Stats>;
    fn whole(&self, entry: usize) -> Result<Vec<u8>>;
}
impl Quietly for dyn Archive + '_ {
    fn extract_all(&self, to: &Path) -> Result<Stats> {
        self.extract(&[], to, &ExtractOptions::default(), NO_PROGRESS, &never())
    }
    fn check(&self) -> Result<Stats> {
        self.test(NO_PROGRESS, &never())
    }
    fn whole(&self, entry: usize) -> Result<Vec<u8>> {
        self.read(entry as u32, u64::MAX)
    }
}
pub fn at_level(level: Level) -> CreateOptions {
    CreateOptions { level, ..Default::default() }
}
/// `what`: the start of the message if it did not work.
#[track_caller]
pub fn good<T>(r: Result<T>, what: &str) -> T {
    r.unwrap_or_else(|e| panic!("{what}: {e} ({e:?})"))
}
#[track_caller]
pub fn fails<T>(r: Result<T>, code: Errc, what: &str) -> Error {
    match r {
        Ok(_) => panic!("{what}: succeeded"),
        Err(e) => {
            assert_eq!(e.code, code, "{what}: {e}");
            e
        }
    }
}
/// Packs, tests and unpacks.
#[track_caller]
pub fn round_trip(s: &Scratch, folder: &Path, options: &CreateOptions, what: &str) {
    let archive = s.join("round.furl");
    good(pack(&archive, folder, options), &format!("{what}: create"));
    let a = good(open_with(&archive, &options.password), &format!("{what}: open"));
    good(a.check(), &format!("{what}: test"));
    let to = s.fresh();
    good(a.extract_all(&to), &format!("{what}: extract"));
    same(&look(folder), &look(&to), what);
    remove_all(&to).unwrap();
}
