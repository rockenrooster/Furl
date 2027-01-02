//! The built-in updater against a pretended GitHub: nothing goes to the network, and nothing is installed.
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windows::Win32::Security::Cryptography::*;
use windows::core::PSTR;

use super::installer::{WITH_BACKUP, WITHOUT_WINDOW, is_installed_copy, start_installer};
use super::key::RELEASE_KEY;
use super::release::{Release, Verdict, newest_release, release_with_installer};
use super::trust::{Sha256, is_signed};
use super::updates::RealUpdates;
use super::web::{Answer, Web, WindowsWeb, get};
use super::{Stage, Updates, Version};

/// A key as the releases have one, only that this one is made anew each time.
struct Signer {
    key: BCRYPT_KEY_HANDLE,
    public: String,
}
impl Signer {
    fn new() -> Self {
        unsafe {
            let (mut rsa, mut key) = (BCRYPT_ALG_HANDLE::default(), BCRYPT_KEY_HANDLE::default());
            BCryptOpenAlgorithmProvider(&mut rsa, BCRYPT_RSA_ALGORITHM, None, Default::default()).ok().unwrap();
            BCryptGenerateKeyPair(rsa, &mut key, 2048, 0).ok().unwrap();
            BCryptFinalizeKeyPair(key, 0).ok().unwrap();
            let mut size = 0;
            let encoding = X509_ASN_ENCODING;
            CryptExportPublicKeyInfoFromBCryptKeyHandle(key, encoding, None, 0, None, None, &mut size).unwrap();
            let mut info = vec![0u64; size as usize / 8 + 1];
            let public = info.as_mut_ptr().cast::<CERT_PUBLIC_KEY_INFO>();
            CryptExportPublicKeyInfoFromBCryptKeyHandle(key, encoding, None, 0, None, Some(public), &mut size).unwrap();
            let what = X509_PUBLIC_KEY_INFO;
            CryptEncodeObject(encoding, what, public.cast::<c_void>(), None, &mut size).unwrap();
            let mut der = vec![0u8; size as usize];
            CryptEncodeObject(encoding, what, public.cast(), Some(der.as_mut_ptr()), &mut size).unwrap();
            let mut length = 0;
            _ = CryptBinaryToStringA(&der, CRYPT_STRING_BASE64, None, &mut length);
            let mut text = vec![0u8; length as usize];
            CryptBinaryToStringA(&der, CRYPT_STRING_BASE64, Some(PSTR(text.as_mut_ptr())), &mut length).unwrap();
            let text = String::from_utf8_lossy(&text[..length as usize]).into_owned();
            let public = format!("-----BEGIN PUBLIC KEY-----\n{text}-----END PUBLIC KEY-----");
            Self { key, public }
        }
    }
    fn sign(&self, data: &[u8]) -> Vec<u8> {
        let hex = sha256_of(data);
        let digest: Vec<u8> = (0..32).map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap()).collect();
        let padding = BCRYPT_PKCS1_PADDING_INFO { pszAlgId: BCRYPT_SHA256_ALGORITHM };
        let (padding, mut out, mut size) = (Some((&raw const padding).cast()), vec![0; 256], 0);
        let signed = unsafe { BCryptSignHash(self.key, padding, &digest, Some(&mut out), &mut size, BCRYPT_PAD_PKCS1) };
        signed.ok().unwrap();
        out.truncate(size as usize);
        out
    }
}
impl Drop for Signer {
    fn drop(&mut self) {
        _ = unsafe { BCryptDestroyKey(self.key) };
    }
}
fn sha256_of(data: &[u8]) -> String {
    let mut sha = Sha256::new();
    sha.add(data);
    sha.finish()
}

const API: &str = "https://api.github.com/repos/rockenrooster/Furl/releases/latest";
/// Leads to the page of the newest release.
const LATEST: &str = "https://github.com/rockenrooster/Furl/releases/latest";
const SETUP: &str = "https://github.com/rockenrooster/Furl/releases/download/v1.1.0/Furl-Setup.exe";
const CHANGES: &str = "https://raw.githubusercontent.com/rockenrooster/Furl/v1.1.0/CHANGELOG.md";
fn manifest() -> String {
    format!("{SETUP}.manifest.json")
}
fn signature() -> String {
    format!("{SETUP}.manifest.sig")
}

#[derive(Default)]
struct Server {
    files: Mutex<HashMap<String, Vec<u8>>>,
    status: Mutex<HashMap<String, u32>>,
    /// An error that every request gets.
    network: Mutex<String>,
    /// The connection breaks in the middle of this one.
    breaks: Mutex<String>,
    requests: AtomicU32,
    /// Downloads come to a halt after 40,000 bytes, until somebody lets them go on.
    halts: AtomicBool,
    /// No request gets an answer.
    hangs: AtomicBool,
    /// Requests come upon a mistake in the program.
    slips: AtomicBool,
}
impl Server {
    fn put(&self, url: &str, data: impl Into<Vec<u8>>) {
        self.files.lock().unwrap().insert(url.into(), data.into());
    }
    fn file(&self, url: &str) -> Vec<u8> {
        self.files.lock().unwrap()[url].clone()
    }
    fn answer(&self, url: &str, status: u32) {
        self.status.lock().unwrap().insert(url.into(), status);
    }
}
struct PretendWeb {
    server: Arc<Server>,
    stopped: AtomicBool,
}
impl PretendWeb {
    fn new(server: &Arc<Server>) -> Self {
        Self { server: server.clone(), stopped: AtomicBool::new(false) }
    }
}
fn no_answer(error: &str) -> Answer {
    Answer { error: error.into(), ..Default::default() }
}
fn answer(status: u32) -> Answer {
    Answer { status, ..Default::default() }
}
impl PretendWeb {
    /// What keeps every request from an answer.
    fn trouble(&self) -> Option<Answer> {
        let s = &self.server;
        assert!(!s.slips.load(SeqCst), "this one is on purpose");
        while s.hangs.load(SeqCst) && !self.stopped.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        if self.stopped.load(SeqCst) {
            return Some(no_answer("The download was stopped."));
        }
        let network = s.network.lock().unwrap().clone();
        (!network.is_empty()).then(|| no_answer(&network))
    }
}
impl Web for PretendWeb {
    fn leads_to(&self, url: &str) -> Option<String> {
        let page = || self.server.files.lock().unwrap().get(url).cloned();
        if self.trouble().is_some() { None } else { page().map(|page| String::from_utf8(page).unwrap()) }
    }
    fn fetch(&self, url: &str, take: &mut dyn FnMut(&[u8]) -> bool) -> Answer {
        let s = &self.server;
        s.requests.fetch_add(1, SeqCst);
        if let Some(trouble) = self.trouble() {
            return trouble;
        }
        if let Some(&status) = s.status.lock().unwrap().get(url) {
            return answer(status);
        }
        let Some(all) = s.files.lock().unwrap().get(url).cloned() else { return answer(404) };
        for (i, part) in all.chunks(1000).enumerate() {
            if *s.breaks.lock().unwrap() == url && i * 1000 > all.len() / 2 {
                return no_answer("The connection was interrupted.");
            }
            while i == 40 && s.halts.load(SeqCst) && !self.stopped.load(SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            if self.stopped.load(SeqCst) || !take(part) {
                return no_answer("The download was stopped.");
            }
        }
        answer(200)
    }
    fn stop(&self) {
        self.stopped.store(true, SeqCst);
    }
    fn resume(&self) {
        self.stopped.store(false, SeqCst);
    }
}

const CHANGELOG: &str = "# Changes\n\n## 1.2.0\n- Not yet\n\n## 1.1.0 - 2027-01-01\n\n- **Faster** `-2`\n  than before\n\
                         - Second\n\n## 1.0.1\n- Between\n\n## 1.0.0\n- First\n";
fn installer() -> Vec<u8> {
    [vec![b'x'; 50_000], b"installer".to_vec()].concat()
}
/// A release as it should be. `change` can spoil its manifest before it is signed.
fn publish(signer: &Signer, tag: &str, change: impl Fn(&mut Value)) -> Arc<Server> {
    let (server, data) = (Arc::new(Server::default()), installer());
    let mut facts = json!({
        "schemaVersion": 1,
        "version": tag.trim_start_matches('v'),
        "tag": tag,
        "assetName": "Furl-Setup.exe",
        "downloadUrl": SETUP,
        "sha256": sha256_of(&data),
        "sizeBytes": data.len(),
        "createdUtc": "2027-01-01T00:00:00.0000000Z",
    });
    change(&mut facts);
    let facts = facts.to_string().into_bytes();
    let asset = |url: &str, size: usize| json!({"name": url.rsplit('/').next().unwrap(), "browser_download_url": url, "size": size});
    let assets = [asset(SETUP, data.len()), asset(&manifest(), facts.len()), asset(&signature(), 256)];
    server.put(LATEST, format!("https://github.com/rockenrooster/Furl/releases/tag/{tag}"));
    server.put(API, json!({"tag_name": tag, "assets": assets}).to_string());
    server.put(SETUP, data);
    server.put(&signature(), signer.sign(&facts));
    server.put(&manifest(), facts);
    server.put(CHANGES, CHANGELOG);
    server
}
fn now() -> Version {
    Version::parse("1.0.0").unwrap()
}
fn ask(signer: &Signer, server: &Arc<Server>) -> Verdict {
    newest_release(&PretendWeb::new(server), now(), &signer.public)
}

#[test]
fn releases() {
    let signer = Signer::new();
    assert!(is_signed(b"data", &signer.sign(b"data"), &signer.public));
    assert!(!is_signed(b"date", &signer.sign(b"data"), &signer.public));
    assert!(!is_signed(b"data", &signer.sign(b"data"), RELEASE_KEY));

    let good = || publish(&signer, "v1.1.0", |_| {});
    let Verdict::Good(release) = ask(&signer, &good()) else { panic!("a good release is offered") };
    let Release { version, url, size, notes, .. } = release;
    assert_eq!((version.to_string().as_str(), size, url.as_str()), ("1.1.0", 50_009, SETUP));
    let notes: Vec<(String, Vec<String>)> = notes.into_iter().map(|n| (n.version.to_string(), n.items)).collect();
    let expected = [("1.1.0", vec!["Faster -2 than before", "Second"]), ("1.0.1", vec!["Between"])];
    let expected = expected.map(|(v, items)| (v.to_string(), items.into_iter().map(String::from).collect()));
    assert_eq!(notes, expected);
    let s = good();
    s.answer(CHANGES, 404);
    assert!(matches!(ask(&signer, &s), Verdict::Good(r) if r.notes.is_empty()), "no notes are no obstacle");

    for tag in ["v1.0.0", "v0.9.9", "v1.0"] {
        let s = publish(&signer, tag, |_| {});
        assert_eq!(
            (ask(&signer, &s), s.requests.load(SeqCst)),
            (Verdict::NothingNewer, 0),
            "{tag}: one small question"
        );
    }
    // when that is of no use, the others are asked as if it had never been
    let page = |rest: &str| format!("https://github.com/rockenrooster/Furl/releases{rest}");
    let elsewhere = "https://example.com/rockenrooster/Furl/releases/tag/v1.0.0".to_string();
    for target in [String::new(), page(""), page("/tag/"), page("/tag/next"), page("/tag/v1.0.0/x"), elsewhere] {
        for (tag, newer) in [("v1.1.0", true), ("v1.0.0", false)] {
            let s = publish(&signer, tag, |_| {});
            s.put(LATEST, target.clone());
            let (verdict, asked) = (ask(&signer, &s), s.requests.load(SeqCst));
            assert_eq!((matches!(verdict, Verdict::Good(_)), asked > 0), (newer, true), "{target}: {verdict:?}");
        }
    }
    let s = good();
    s.answer(API, 404);
    assert_eq!(ask(&signer, &s), Verdict::NothingNewer, "no release at all");
    for status in [403, 429, 500, 302] {
        let s = good();
        s.answer(API, status);
        assert!(matches!(ask(&signer, &s), Verdict::Unknown(why) if !why.is_empty()), "{status}");
    }
    let s = good();
    *s.network.lock().unwrap() = "No network.".into();
    assert_eq!(ask(&signer, &s), Verdict::Unknown("No network.".into()));
    let endless = " ".repeat(3 << 20);
    for text in ["", "{", "[]", "{\"tag_name\":7}", "{\"tag_name\":\"next\"}", "null", &endless] {
        let s = good();
        s.put(API, text);
        assert!(matches!(ask(&signer, &s), Verdict::Unknown(_)), "{}", &text[..text.len().min(30)]);
    }
}

/// Whatever is wrong with it, nothing is offered.
#[test]
fn doubtful_releases() {
    let (signer, other) = (Signer::new(), Signer::new());
    let good = || publish(&signer, "v1.1.0", |_| {});
    let refused = |s: Arc<Server>, what: &str| match ask(&signer, &s) {
        Verdict::Doubtful(version, why) => assert!(version > now() && why.contains("1.1.0"), "{what}: {why}"),
        Verdict::Unknown(why) => assert!(!why.is_empty(), "{what}"),
        verdict => panic!("{what}: {verdict:?}"),
    };
    for missing in [".manifest.json", ".manifest.sig", "Setup.exe\""] {
        let s = good();
        let list = String::from_utf8(s.file(API)).unwrap();
        s.put(API, list.replace(missing, "other\""));
        refused(s, missing);
    }
    let s = good();
    s.put(&signature(), signer.sign(&[&s.file(&manifest())[..], b" "].concat()));
    refused(s, "a wrong signature");
    let s = good();
    s.put(&signature(), other.sign(&s.file(&manifest())));
    refused(s, "signed by somebody else");
    let s = good();
    s.put(&signature(), "");
    refused(s, "an empty signature");
    let s = good();
    s.put(&manifest(), [&s.file(&manifest())[..], b" "].concat());
    refused(s, "a manifest that was changed");
    let s = good();
    s.answer(&manifest(), 404);
    refused(s, "no manifest behind its address");
    // signed, but not for this release
    for (key, value) in [
        ("schemaVersion", json!(2)),
        ("version", json!("1.0.9")),
        ("tag", json!("v1.0.9")),
        ("assetName", json!("Other-Setup.exe")),
        ("downloadUrl", json!("https://example.com/Furl-Setup.exe")),
        ("sha256", json!("")),
        ("sha256", json!("g".repeat(64))),
        ("sizeBytes", json!(1)),
        ("sizeBytes", json!("50009")),
    ] {
        refused(publish(&signer, "v1.1.0", |facts| facts[key] = value.clone()), &format!("{key}: {value}"));
    }
}

/// For Furl Backup, somebody needs the installer of the version that he has. A newer one is fine as well, and an older one never is. Everything else has to be right as always.
#[test]
fn the_installer_for_furl_backup() {
    let signer = Signer::new();
    let publish = |change: fn(&mut Value)| publish(&signer, "v1.1.0", change);
    let ask = |s: &Arc<Server>, current: &str| {
        release_with_installer(&PretendWeb::new(s), Version::parse(current).unwrap(), &signer.public)
    };
    let s = publish(|_| {});
    for (current, notes) in [("1.1.0", 0), ("1.0.0", 2)] {
        let Verdict::Good(r) = ask(&s, current) else { panic!("{current}: {:?}", ask(&s, current)) };
        assert!(r.version.to_string() == "1.1.0" && r.url == SETUP && r.notes.len() == notes, "{r:?}");
    }
    assert!(matches!(ask(&s, "1.2.0"), Verdict::Unknown(why) if why.contains("installer for Furl 1.2.0")));
    s.answer(API, 404);
    assert!(matches!(ask(&s, "1.1.0"), Verdict::Unknown(why) if why.contains("installer for Furl 1.1.0")));
    let s = publish(|facts| facts["version"] = json!("1.0.9"));
    assert!(matches!(ask(&s, "1.1.0"), Verdict::Doubtful(..)));
    let s = publish(|_| {});
    *s.network.lock().unwrap() = "No network.".into();
    assert_eq!(ask(&s, "1.1.0"), Verdict::Unknown("No network.".into()));
    // what Setup hears: Furl Backup comes along, and no box is mentioned, or the others would change as well
    assert!(WITH_BACKUP.ends_with(" /ADDBACKUP") && !WITH_BACKUP.contains("TASKS") && WITH_BACKUP.contains("/SILENT "));
    let setup = include_str!("../../../../installer/Furl.iss");
    assert!(setup.contains("Pos('/ADDBACKUP', Uppercase(GetCmdTail))"));
}
/// The same as a whole, beside an ordinary update, whose installer stays where it is.
#[test]
fn furl_backup_beside_an_update() {
    let folder = Folder(std::env::temp_dir().join(format!("furl-backup-beside-{}", std::process::id())));
    std::fs::create_dir_all(&folder.0).unwrap();
    let signer = Signer::new();
    let s = publish(&signer, "v1.1.0", |_| {});
    let web = || Box::new(PretendWeb::new(&s));
    let updates = RealUpdates::with(web(), &signer.public, now(), folder.0.clone(), Box::new(|| {}));
    let ready = |updates: &RealUpdates| {
        updates.check();
        assert!(until(updates, Stage::Available));
        updates.download();
        assert!(until(updates, Stage::Ready));
    };
    ready(&updates);
    let changed: super::updates::Changed = Box::new(|| {});
    let backup = RealUpdates::for_backup(web(), &signer.public, now(), folder.0.join("Furl Backup"), Arc::new(changed));
    ready(&backup);
    assert!(folder.0.join("Furl-Setup.exe").is_file() && folder.0.join("Furl Backup/Furl-Setup.exe").is_file());
    assert!(!backup.install(), "it's no program");
    assert_eq!((backup.status().stage, updates.status().stage), (Stage::Failed, Stage::Ready));
}

struct Folder(PathBuf);
impl Drop for Folder {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.0);
    }
}
fn until(updates: &RealUpdates, stage: Stage) -> bool {
    let start = Instant::now();
    while updates.status().stage != stage && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(2));
    }
    updates.status().stage == stage
}

#[test]
fn downloads() {
    let folder = Folder(std::env::temp_dir().join(format!("furl-update-test-{}", std::process::id())));
    std::fs::create_dir_all(&folder.0).unwrap();
    let (there, partial) = (folder.0.join("Furl-Setup.exe"), folder.0.join("Furl-Setup.exe.download"));
    let signer = Signer::new();
    let s = publish(&signer, "v1.1.0", |_| {});
    let changes = Arc::new(AtomicU32::new(0));
    let make = |counter: Arc<AtomicU32>| {
        let changed = Box::new(move || _ = counter.fetch_add(1, SeqCst));
        RealUpdates::with(Box::new(PretendWeb::new(&s)), &signer.public, now(), folder.0.clone(), changed)
    };
    std::fs::write(&there, "left behind").unwrap();
    let updates = make(changes.clone());
    assert!(!there.exists(), "an old installer is cleaned up");
    updates.download();
    assert!(updates.status().stage == Stage::Unknown && s.requests.load(SeqCst) == 0, "nobody has looked yet");
    assert!(!updates.install());
    updates.check();
    updates.check();
    assert!(until(&updates, Stage::Available));
    let status = updates.status();
    assert_eq!((status.latest.to_string().as_str(), status.notes.len()), ("1.1.0", 2));
    assert!(changes.load(SeqCst) > 1, "the interface hears of it");
    assert_eq!(s.requests.load(SeqCst), 4, "only one look at a time");

    *s.breaks.lock().unwrap() = SETUP.into();
    updates.download();
    assert!(until(&updates, Stage::Failed) && !there.exists() && !partial.exists(), "it breaks in the middle");
    s.breaks.lock().unwrap().clear();
    let mut another = installer();
    another[100] = b'y';
    let (long, short) = ([installer(), b"more".to_vec()].concat(), installer()[..30_000].to_vec());
    for (wrong, said) in [(another, "couldn't verify"), (long, "couldn't verify"), (short, "was interrupted")] {
        s.put(SETUP, wrong);
        updates.download();
        assert!(until(&updates, Stage::Failed) && !there.exists() && !partial.exists());
        assert!(updates.status().message.contains(said), "{}", updates.status().message);
    }
    s.put(SETUP, installer());
    s.halts.store(true, SeqCst);
    updates.download();
    let start = Instant::now();
    while updates.status().progress == 0.0 && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(updates.status().stage, Stage::Downloading);
    // another window wants to do the same
    let other = make(changes.clone());
    other.check();
    assert!(until(&other, Stage::Available));
    other.download();
    assert!(until(&other, Stage::Failed));
    assert_eq!(other.status().message, "An update is already in progress in another Furl window.");
    drop(other);
    assert_eq!(updates.status().stage, Stage::Downloading, "which does not disturb the first one");
    // every window that opens clears up what earlier updates have left
    drop(make(changes.clone()));
    assert!(partial.exists(), "but not what another one is downloading");
    updates.cancel();
    assert!(until(&updates, Stage::Available) && !partial.exists(), "it can be cancelled");
    s.halts.store(false, SeqCst);
    updates.download();
    assert!(until(&updates, Stage::Ready));
    assert_eq!((std::fs::read(&there).unwrap(), updates.status().progress), (installer(), 1.0));
    updates.check();
    assert_eq!(updates.status().stage, Stage::Ready, "looking again does not lose it");
    // it is no program, so nothing happens here
    let (size, sum) = (installer().len() as u64, sha256_of(&installer()));
    let why = |r: Result<(std::process::Child, std::fs::File), String>| r.err().unwrap_or_default();
    assert!(why(start_installer(&there, size, &sum, WITHOUT_WINDOW)).starts_with("Windows did not allow"));
    assert!(
        why(start_installer(&there, size + 1, &sum, WITHOUT_WINDOW)).starts_with("Furl couldn't verify the installer")
    );
    // somebody exchanges it on the disk
    std::fs::write(&there, vec![b'z'; size as usize]).unwrap();
    assert!(!updates.install() && updates.status().stage == Stage::Failed, "an exchanged one is not started");
    std::fs::remove_file(&there).unwrap();
    assert!(why(start_installer(&there, 1, "", WITHOUT_WINDOW)).starts_with("Furl couldn't open the installer"));

    // One that starts. Nobody can put something else in its place as long as it runs.
    let program = std::fs::read("C:\\Windows\\System32\\where.exe").unwrap();
    std::fs::write(&there, &program).unwrap();
    let (mut process, checked) =
        start_installer(&there, program.len() as u64, &sha256_of(&program), WITHOUT_WINDOW).unwrap();
    process.wait().unwrap();
    let away = there.with_extension("away");
    assert!(std::fs::rename(&there, &away).is_err() && std::fs::write(&there, "x").is_err());
    drop(checked);
    std::fs::remove_file(&there).unwrap();

    // the end comes in the middle of a download
    s.halts.store(true, SeqCst);
    let last = make(changes.clone());
    last.check();
    assert!(until(&last, Stage::Available));
    last.download();
    let start = Instant::now();
    drop(last);
    assert!(start.elapsed() < Duration::from_secs(1), "closing the program does not wait for the server");
    while partial.exists() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!partial.exists(), "and stops the download");
    s.halts.store(false, SeqCst);

    // a server that says nothing
    let last = make(changes);
    last.check();
    assert!(until(&last, Stage::Available));
    s.hangs.store(true, SeqCst);
    last.download();
    std::thread::sleep(Duration::from_millis(20));
    last.cancel();
    assert!(until(&last, Stage::Available), "a download that hangs can be cancelled");
    s.hangs.store(false, SeqCst);
    assert!(!is_installed_copy(), "this program was not installed");
}

/// The disk takes no more in the middle of a download. Nothing of it stays, and when there is room again it works.
#[test]
fn a_disk_that_is_full() {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::LockFile;
    let folder = Folder(std::env::temp_dir().join(format!("furl-update-full-{}", std::process::id())));
    std::fs::create_dir_all(&folder.0).unwrap();
    let (there, partial) = (folder.0.join("Furl-Setup.exe"), folder.0.join("Furl-Setup.exe.download"));
    let signer = Signer::new();
    let s = publish(&signer, "v1.1.0", |_| {});
    let web = Box::new(PretendWeb::new(&s));
    let updates = RealUpdates::with(web, &signer.public, now(), folder.0.clone(), Box::new(|| {}));
    updates.check();
    assert!(until(&updates, Stage::Available));
    s.halts.store(true, SeqCst);
    updates.download();
    // nobody can write to what somebody else has locked, which for the program is the same as no room
    let start = Instant::now();
    let held = loop {
        assert!(start.elapsed() < Duration::from_secs(5), "nothing is downloaded");
        if let Ok(file) = std::fs::File::open(&partial) {
            break file;
        }
    };
    unsafe { LockFile(HANDLE(held.as_raw_handle()), 45_000, 0, 1000, 0) }.unwrap();
    s.halts.store(false, SeqCst);
    assert!(until(&updates, Stage::Failed), "it goes on at {:?}", updates.status().stage);
    assert_eq!(updates.status().message, "Couldn't save the download to disk.");
    drop(held);
    assert!(!there.exists() && !partial.exists(), "something stays behind");
    updates.download();
    assert!(until(&updates, Stage::Ready) && std::fs::read(&there).unwrap() == installer());
}

/// Nobody waits for ever because of a mistake in here, and the next try can go well.
#[test]
fn mistakes_of_the_updater() {
    let folder = Folder(std::env::temp_dir().join(format!("furl-update-slip-{}", std::process::id())));
    let signer = Signer::new();
    let s = publish(&signer, "v1.1.0", |_| {});
    let web = Box::new(PretendWeb::new(&s));
    let updates = RealUpdates::with(web, &signer.public, now(), folder.0.clone(), Box::new(|| {}));
    let fails = |begin: &dyn Fn()| {
        s.slips.store(true, SeqCst);
        begin();
        assert!(until(&updates, Stage::Failed), "it stays at {:?}", updates.status().stage);
        assert!(updates.status().message.contains(furl_engine::INTERNAL_ERROR), "{}", updates.status().message);
        s.slips.store(false, SeqCst);
    };
    fails(&|| updates.check());
    updates.check();
    assert!(until(&updates, Stage::Available));
    fails(&|| updates.download());
    updates.download();
    assert!(until(&updates, Stage::Ready));
}

/// The real way into the web, as far as it can be tried without going there.
#[test]
fn web() {
    let web = Arc::new(WindowsWeb::new("Furl/test"));
    for bad in ["", "nonsense", "http://127.0.0.1/", "file:///C:/Windows/win.ini", "ftp://127.0.0.1/"] {
        let answer = get(&*web, bad, 100);
        assert!(answer.status == 0 && !answer.error.is_empty(), "{bad}");
    }
    // Nobody is there, or somebody who hangs up. A port that was only free a moment ago may belong to another test by now, so
    // this is the one that a caller has: nobody else gets it, and nobody answers there.
    let answers = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let caller = std::net::TcpStream::connect(answers.local_addr().unwrap()).unwrap();
    let nobody = caller.local_addr().unwrap();
    let error = get(&*web, &format!("https://{nobody}/x"), 100).error;
    assert_eq!(error, "Couldn't reach GitHub. Check your internet connection.");
    drop(caller);
    let rude = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("https://{}/x", rude.local_addr().unwrap());
    std::thread::spawn(move || rude.incoming().for_each(drop));
    let error = get(&*web, &url, 100).error;
    assert!(!error.contains("error 0"), "{error}");
    // a server that takes the call and never says a word
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("https://{}/x", server.local_addr().unwrap());
    let (start, caller) = (Instant::now(), {
        let (web, url) = (web.clone(), url.clone());
        std::thread::spawn(move || get(&*web, &url, 100))
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(!caller.is_finished(), "the server keeps us waiting");
    web.stop();
    assert_eq!(caller.join().unwrap().error, "The download was stopped.");
    assert!(start.elapsed() < Duration::from_secs(3), "a request that waits can be ended");
    assert_eq!(get(&*web, &url, 100).error, "The download was stopped.", "and none is begun after that");
}

/// Asks the real GitHub: cargo test -p furl-app -- --ignored --nocapture online
#[test]
#[ignore = "goes to the network"]
fn online() {
    let web = WindowsWeb::new("Furl/test");
    let start = Instant::now();
    let page = web.leads_to(LATEST);
    println!("{page:?} after {:?}", start.elapsed());
    let verdict = newest_release(&web, Version::parse("0.1").unwrap(), RELEASE_KEY);
    println!("{verdict:#?} after {:?}", start.elapsed());
    let Verdict::Good(release) = verdict else { panic!("the newest release is not what it should be") };
    let page = page.expect("the address leads somewhere");
    assert!(page.ends_with(&format!("/releases/tag/v{}", release.version)), "{page}");
    assert_eq!(newest_release(&web, release.version, RELEASE_KEY), Verdict::NothingNewer);
    // an address that leads nowhere
    assert_eq!(web.leads_to("https://github.com/rockenrooster/Furl"), None);
}
