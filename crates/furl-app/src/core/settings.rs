//! What the app remembers between runs: %LOCALAPPDATA%\Furl\settings.json.
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use furl_engine::{Format, Level, find_format, format_of};
use serde_json::{Map, Value, json};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::w;

use super::archive_model::{Column, Sort};
use crate::base::kinds::Kind;
use crate::base::words::Language;
use crate::gfx::roll::Stripe;
use crate::gfx::theme::{DARK, LIGHT, SystemColors, Theme, high_contrast};
use crate::shell::explorer::{OldRecord, RegistryValue};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}
const THEMES: [&str; 3] = ["system", "light", "dark"];
impl ThemeChoice {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    /// If Windows is dark or not, and has a contrast theme or not.
    pub fn theme(self, dark: bool, contrast: bool) -> Theme {
        match self {
            _ if contrast => high_contrast(&SystemColors::read()),
            Self::System if dark => DARK.clone(),
            Self::System | Self::Light => LIGHT.clone(),
            Self::Dark => DARK.clone(),
        }
    }
}
/// Ultra is chosen for a single archive and never kept.
const LEVELS: [&str; 4] = ["store", "fast", "balanced", "maximum"];

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Recent {
    pub path: PathBuf,
    /// Unpacked.
    pub size: u64,
    pub packed: u64,
    /// FILETIME
    pub opened: u64,
    /// So the roll can be drawn without opening the archive.
    pub stripes: Vec<Stripe>,
}

/// Pixels, normal position; a width of 0 means never saved.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct WindowPlace {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub maximized: bool,
}

/// Under these names versions up to 1.1 wrote down what they had put into the registry.
const OLD_RECORDS: [&str; 4] = ["explorerOpen", "explorerMenu", "explorerOpenOthers", "explorerMenuOthers"];

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    pub theme: ThemeChoice,
    pub level: Level,
    /// Of new archives: what was used last.
    pub format: Format,
    /// New archives go next to the files ...
    pub beside: bool,
    /// ... or here.
    pub folder: PathBuf,
    /// 0 = all cores
    pub threads: u32,
    pub window: WindowPlace,
    /// Widths in the archive list, empty = defaults.
    pub columns: Vec<f32>,
    pub sort_column: usize,
    pub sort_descending: bool,
    /// Newest first.
    pub recent: Vec<Recent>,
    /// Archives that keep versions, and what goes into the next one. The latest first.
    pub sources: Vec<(PathBuf, Vec<PathBuf>)>,
    /// Seconds that the small window of a job from Explorer shows its result. None = until somebody closes it.
    pub close_after: Option<u32>,
    /// Each time Furl starts.
    pub look_for_updates: bool,
    /// Everything smaller, so that more fits into a window.
    pub compact: bool,
    /// The level Ultra can be chosen. It is an experiment, so nobody meets it without having asked for it.
    pub ultra: bool,
    /// See `CreateOptions::prove`.
    pub prove: bool,
    /// None: the one of Windows.
    pub language: Option<Language>,
    /// FILETIME of the last "Later".
    pub update_put_off: u64,
    /// The archive that was open when an update closed Furl.
    pub reopen: Option<PathBuf>,
    /// Furl Backup shows an icon beside the clock.
    pub backup_icon: bool,
    pub old_records: [OldRecord; 4],
    /// There is a file, but it could not be read.
    pub unreadable: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::System,
            level: Level::Balanced,
            format: Format::Furl,
            beside: true,
            folder: PathBuf::new(),
            threads: 0,
            window: WindowPlace::default(),
            columns: Vec::new(),
            sort_column: 0,
            sort_descending: false,
            recent: Vec::new(),
            sources: Vec::new(),
            close_after: Some(1),
            look_for_updates: true,
            compact: false,
            ultra: false,
            prove: false,
            language: None,
            update_put_off: 0,
            reopen: None,
            backup_icon: true,
            old_records: Default::default(),
            unreadable: false,
        }
    }
}

/// Several windows save one after the other: each has to see what the one before has written.
struct Turn(Option<HANDLE>);
impl Turn {
    fn take() -> Self {
        unsafe {
            let turn = CreateMutexW(None, false, w!("Local\\FurlSavesSettings")).ok();
            // nobody needs that long, and to save without a turn is better than not at all
            turn.iter().for_each(|&turn| _ = WaitForSingleObject(turn, 2000));
            Self(turn)
        }
    }
}
impl Drop for Turn {
    fn drop(&mut self) {
        if let Some(turn) = self.0 {
            unsafe {
                _ = ReleaseMutex(turn);
                _ = CloseHandle(turn);
            }
        }
    }
}

/// %LOCALAPPDATA%\Furl
pub fn local_folder() -> Option<PathBuf> {
    unsafe {
        let folder = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None).ok()?;
        let path = folder.to_string().ok();
        CoTaskMemFree(Some(folder.0.cast()));
        Some(PathBuf::from(path?).join("Furl"))
    }
}
fn same_path(a: &Path, b: &Path) -> bool {
    let wide = |p: &Path| -> Vec<u16> { p.to_string_lossy().encode_utf16().collect() };
    unsafe { CompareStringOrdinal(&wide(a), &wide(b), true) == CSTR_EQUAL }
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").into()
}
fn number(v: &Value) -> u64 {
    v.as_u64().or_else(|| v.as_f64().map(|v| v.max(0.0) as u64)).unwrap_or(0)
}
fn items(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
/// Times are written as text, because a number in JSON does not have enough digits for all readers.
fn time(v: &Value) -> u64 {
    v.as_str().and_then(|t| t.parse().ok()).unwrap_or(0)
}
fn stripes(v: &Value) -> Vec<Stripe> {
    let stripe = |v: &Value| {
        let kind = *Kind::ALL.get(usize::try_from(v.get(0)?.as_u64()?).ok()?)?;
        let share = v.get(1)?.as_f64()? as f32;
        (share > 0.0 && share <= 1.0).then_some(Stripe { kind, share })
    };
    items(v).iter().filter_map(stripe).take(64).collect()
}
fn record(v: &Value) -> OldRecord {
    let value = |v: &Value| match items(v) {
        [key, name, data] => Some(RegistryValue { key: text(key), name: text(name), data: text(data) }),
        _ => None,
    };
    let keys = items(&v["keys"]).iter().map(text).filter(|k| !k.is_empty());
    OldRecord { values: items(&v["values"]).iter().filter_map(value).collect(), keys: keys.collect() }
}

impl Settings {
    const MOST_RECENT: usize = 8;
    const MOST_SOURCES: usize = 32;

    /// The order of the list in an archive.
    pub fn sort(&self) -> Sort {
        Sort { column: Column::ALL[self.sort_column.min(Column::ALL.len() - 1)], descending: self.sort_descending }
    }
    /// The kind that the next new archive has as well, also those that "Furl here" makes without asking. One that
    /// unpacks itself is only wanted for the archive it was chosen for: what was remembered before stays.
    pub fn remember_format(&mut self, format: Format) {
        if format != Format::SelfExtracting {
            self.format = format;
        }
    }
    /// Moves it to the front.
    pub fn remember(&mut self, item: Recent) {
        self.forget(&item.path);
        self.recent.insert(0, item);
        self.recent.truncate(Self::MOST_RECENT);
    }
    pub fn forget(&mut self, path: &Path) {
        self.recent.retain(|r| !same_path(&r.path, path));
    }
    pub fn remember_sources(&mut self, archive: &Path, from: Vec<PathBuf>) {
        self.sources.retain(|s| !same_path(&s.0, archive));
        self.sources.insert(0, (archive.into(), from));
        self.sources.truncate(Self::MOST_SOURCES);
    }
    /// Where the files of the last version came from, if that was made here.
    pub fn sources_of(&self, archive: &Path) -> Option<&[PathBuf]> {
        self.sources.iter().find(|s| same_path(&s.0, archive)).map(|s| &s.1[..])
    }
    /// Whether somebody has said "Later" within the last day.
    pub fn update_is_put_off(&self, now: u64) -> bool {
        const DAY: u64 = 864_000_000_000;
        // A time in the future comes from a clock that was wrong; it must not keep this quiet for years.
        now.checked_sub(self.update_put_off).is_some_and(|since| since < DAY)
    }

    pub fn to_json(&self) -> String {
        let recent = |r: &Recent| {
            let share = |s: f32| (f64::from(s) * 10000.0).round() / 10000.0;
            json!({
                "path": r.path.to_string_lossy(),
                "size": r.size,
                "packed": r.packed,
                "opened": r.opened.to_string(),
                "roll": r.stripes.iter().map(|s| json!([s.kind as u32, share(s.share)])).collect::<Vec<_>>(),
            })
        };
        let sources = |(archive, from): &(PathBuf, Vec<PathBuf>)| {
            let from: Vec<_> = from.iter().map(|p| p.to_string_lossy()).collect();
            json!({"archive": archive.to_string_lossy(), "from": from})
        };
        let mut out = json!({
            "theme": THEMES[self.theme as usize],
            "compact": self.compact,
            "ultra": self.ultra,
            "testNewArchives": self.prove,
            "language": self.language.map_or("system", Language::code),
            "level": LEVELS[self.level as usize],
            "format": find_format(self.format).map_or("", |f| f.extension),
            "besideFiles": self.beside,
            "folder": self.folder.to_string_lossy(),
            "cores": self.threads,
            "columns": self.columns,
            "sortColumn": self.sort_column,
            "sortDescending": self.sort_descending,
            "recent": self.recent.iter().map(recent).collect::<Vec<_>>(),
            "sources": self.sources.iter().map(sources).collect::<Vec<_>>(),
            "closeAfter": self.close_after.map_or(json!(false), |s| json!(s)),
            "lookForUpdates": self.look_for_updates,
            "updatePutOff": self.update_put_off.to_string(),
            "reopen": self.reopen.as_ref().map(|p| p.to_string_lossy()),
            "backupIcon": self.backup_icon,
        });
        let all: &mut Map<String, Value> = out.as_object_mut().unwrap();
        let w = &self.window;
        if w.w > 0 {
            let place = json!({"x": w.x, "y": w.y, "width": w.w, "height": w.h, "maximized": w.maximized});
            all.insert("window".into(), place);
        }
        for (name, r) in OLD_RECORDS.iter().zip(&self.old_records).filter(|(_, r)| !r.is_empty()) {
            let values: Vec<Value> = r.values.iter().map(|v| json!([v.key, v.name, v.data])).collect();
            all.insert(name.to_string(), json!({"values": values, "keys": r.keys}));
        }
        serde_json::to_string_pretty(&out).unwrap_or_default()
    }

    /// Falls back to defaults piece by piece.
    pub fn from_json(json: &str) -> Self {
        Self::parse(json).unwrap_or_default()
    }
    /// None if it makes no sense at all.
    fn parse(json: &str) -> Option<Self> {
        let d = Self::default();
        let v = serde_json::from_str::<Value>(json.trim_start_matches('\u{feff}')).ok().filter(Value::is_object)?;
        let pick = |names: &[&str], v: &Value| names.iter().position(|n| v.as_str() == Some(n));
        let place = |name: &str| v["window"][name].as_f64().unwrap_or(0.0).clamp(-1e6, 1e6) as i32;
        let recent = items(&v["recent"]).iter().map(|r| Recent {
            path: text(&r["path"]).into(),
            size: number(&r["size"]),
            packed: number(&r["packed"]),
            opened: time(&r["opened"]),
            stripes: stripes(&r["roll"]),
        });
        let sources = items(&v["sources"]).iter().map(|s| {
            let from = items(&s["from"]).iter().map(|p| PathBuf::from(text(p)));
            (PathBuf::from(text(&s["archive"])), from.filter(|p| !p.as_os_str().is_empty()).collect::<Vec<_>>())
        });
        let columns = items(&v["columns"]).iter().map(|w| w.as_f64().unwrap_or(100.0).clamp(40.0, 4000.0) as f32);
        Some(Self {
            theme: pick(&THEMES, &v["theme"]).map_or(d.theme, |i| ThemeChoice::ALL[i]),
            compact: v["compact"].as_bool().unwrap_or(d.compact),
            ultra: v["ultra"].as_bool().unwrap_or(d.ultra),
            prove: v["testNewArchives"].as_bool().unwrap_or(d.prove),
            language: Language::ALL.into_iter().find(|l| v["language"].as_str() == Some(l.code())),
            level: pick(&LEVELS, &v["level"]).map_or(d.level, |i| Level::ALL[i]),
            format: format_of(Path::new(&format!("new{}", text(&v["format"]))))
                // 1.4.0 remembered that, too
                .filter(|f| *f != Format::SelfExtracting)
                .unwrap_or(d.format),
            beside: v["besideFiles"].as_bool().unwrap_or(d.beside),
            folder: text(&v["folder"]).into(),
            threads: number(&v["cores"]).min(1024) as u32,
            window: WindowPlace {
                x: place("x"),
                y: place("y"),
                w: place("width"),
                h: place("height"),
                maximized: v["window"]["maximized"].as_bool().unwrap_or(false),
            },
            columns: columns.collect(),
            sort_column: number(&v["sortColumn"]) as usize,
            sort_descending: v["sortDescending"].as_bool().unwrap_or(false),
            recent: recent.filter(|r| !r.path.as_os_str().is_empty()).take(Self::MOST_RECENT).collect(),
            sources: sources
                .filter(|(archive, from)| !archive.as_os_str().is_empty() && !from.is_empty())
                .take(Self::MOST_SOURCES)
                .collect(),
            close_after: match &v["closeAfter"] {
                Value::Bool(false) => None,
                Value::Number(n) => n.as_u64().map(|n| n.min(60) as u32).or(d.close_after),
                _ => d.close_after,
            },
            look_for_updates: v["lookForUpdates"].as_bool().unwrap_or(d.look_for_updates),
            update_put_off: time(&v["updatePutOff"]),
            reopen: v["reopen"].as_str().filter(|p| !p.is_empty()).map(PathBuf::from),
            backup_icon: v["backupIcon"].as_bool().unwrap_or(d.backup_icon),
            old_records: OLD_RECORDS.map(|name| record(&v[name])),
            unreadable: false,
        })
    }

    pub fn default_file() -> Option<PathBuf> {
        Some(local_folder()?.join("settings.json"))
    }
    pub fn load(file: Option<&Path>) -> Self {
        match file.map_or(Ok(None), Self::read) {
            Ok(there) => there.unwrap_or_default(),
            Err(_) => Self { unreadable: true, ..Self::default() },
        }
    }
    /// What this window has changed since `before`, on top of what the others have saved meanwhile. Each window only reads the file when it
    /// opens, so all that it knows of the rest may be old: whatever somebody has switched off in one window must not come back when
    /// another one is closed. `before` is what this one knows to be saved, from now on all of it.
    pub fn save_changes(&self, before: &mut Self, file: &Path) -> bool {
        let _turn = Turn::take();
        let there = match Self::read(file) {
            Err(_) => return false, // what is in there must not get lost, and the changes are for the next time
            Ok(there) => there,
        };
        let new = Self { unreadable: false, ..there.map_or_else(|| self.clone(), |there| self.changes(before, there)) };
        let done = new.save(file);
        if done {
            *before = self.clone();
        }
        done
    }
    fn changes(&self, before: &Self, mut to: Self) -> Self {
        // All of them by name, or this does not compile: one that is forgotten here works as long as the window is open, and is never saved.
        macro_rules! changed {
            ($($field:ident)*; $($other:ident)*) => {
                let Self { $($field,)* $($other: _,)* } = self;
                $( if *$field != before.$field { to.$field = $field.clone(); } )*
            };
        }
        changed!(theme level format beside folder threads window columns sort_column sort_descending close_after
            look_for_updates compact ultra prove language update_put_off reopen backup_icon old_records; recent sources unreadable);
        // a list that is full has lost its last one to a new one, and nobody has taken that out
        if self.recent.len() < Self::MOST_RECENT {
            let gone = before.recent.iter().filter(|r| !self.recent.iter().any(|x| same_path(&x.path, &r.path)));
            gone.for_each(|r| to.forget(&r.path));
        }
        let new = self.recent.iter().rev().filter(|r| !before.recent.contains(r));
        new.for_each(|r| to.remember(r.clone()));
        let new = self.sources.iter().rev().filter(|s| !before.sources.contains(s));
        new.for_each(|(archive, from)| to.remember_sources(archive, from.clone()));
        to
    }
    /// None if there is none, or if nobody can make sense of it.
    fn read(file: &Path) -> std::io::Result<Option<Self>> {
        let mut json = fs::read(file);
        // a backup program or a virus scanner may have it at the moment
        for _ in 0..20 {
            if !json.as_ref().is_err_and(|e| e.kind() != ErrorKind::NotFound) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
            json = fs::read(file);
        }
        match json {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            json => Ok(Self::parse(&String::from_utf8_lossy(&json?))),
        }
    }
    pub fn save(&self, file: &Path) -> bool {
        if self.unreadable {
            return false; // what is in there must not get lost
        }
        // Written beside the old file and swapped in, so a crash or a full disk cannot leave half a file. When several windows
        // are closed at once every one of them does that, and two of them must not write into the same file.
        let mut new = file.as_os_str().to_owned();
        new.push(format!(".{}.new", std::process::id()));
        _ = file.parent().map(fs::create_dir_all);
        let done = fs::write(&new, self.to_json()).and_then(|()| fs::rename(&new, file)).is_ok();
        if !done {
            _ = fs::remove_file(&new);
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use furl_engine::CREATABLE_FORMATS;

    fn full() -> Settings {
        let recent = |i: u64| Recent {
            path: format!("C:\\Größe {i}\\a.furl").into(),
            size: 1 << 53 | i,
            packed: i,
            opened: 133_800_000_000_000_001 + i,
            stripes: vec![Stripe { kind: Kind::Media, share: 0.25 }, Stripe { kind: Kind::Text, share: 0.75 }],
        };
        let value = RegistryValue { key: "a\\b".into(), name: "n".into(), data: "\"d\"".into() };
        let record = OldRecord { values: vec![value], keys: vec!["a".into()] };
        Settings {
            theme: ThemeChoice::Dark,
            level: Level::Fast,
            format: Format::TarZst,
            beside: false,
            folder: "D:\\Archives".into(),
            threads: 12,
            window: WindowPlace { x: -8, y: 3, w: 1200, h: 800, maximized: true },
            columns: vec![100.0, 57.5],
            sort_column: 3,
            sort_descending: true,
            recent: (0..3).map(recent).collect(),
            sources: vec![("D:\\a.furl".into(), vec!["C:\\Größe".into(), "C:\\b".into()])],
            close_after: None,
            look_for_updates: false,
            compact: true,
            ultra: true,
            prove: true,
            backup_icon: false,
            language: Some(Language::Chinese),
            update_put_off: u64::MAX,
            reopen: Some("D:\\Größe\\open.furl".into()),
            old_records: [record, Default::default(), Default::default(), Default::default()],
            unreadable: false,
        }
    }

    #[test]
    fn there_and_back() {
        for s in [Settings::default(), full(), Settings { close_after: Some(0), ..full() }] {
            assert_eq!(Settings::from_json(&s.to_json()), s);
        }
    }

    /// Onto a file that is there already, as it is for everybody but the first time. The switch for Ultra had been forgotten.
    #[test]
    fn every_setting_is_saved() {
        assert_eq!(full().changes(&Settings::default(), Settings::default()), full());
        // where files came from is remembered all the same
        let back = Settings { sources: full().sources, ..Default::default() };
        assert_eq!(Settings::default().changes(&full(), full()), back);
    }

    /// As version 1.1.1 wrote it.
    #[test]
    fn old_files() {
        let s = Settings::from_json(
            "\u{feff}{\n  \"theme\": \"light\",\n  \"level\": \"maximum\",\n  \"format\": \".7z\",\n  \"besideFiles\": true,\n  \
             \"folder\": \"\",\n  \"cores\": 4,\n  \"window\": {\"x\": 10, \"y\": 20, \"width\": 900, \"height\": 700, \
             \"maximized\": false},\n  \"columns\": [310, 90.5],\n  \"sortColumn\": 1,\n  \"sortDescending\": true,\n  \
             \"recent\": [{\"path\": \"C:\\\\a.furl\", \"size\": 5000000000, \"packed\": 12, \"opened\": \
             \"133800000000000000\", \"roll\": [[0, 0.5], [9, 0.1], [1, 0.5]]}, {\"path\": \"\"}, 7],\n  \"explorerMenu\": \
             {\"values\": [[\"*\\\\shell\\\\Furl.Create\", \"Icon\", \"x\"]], \"keys\": [\"*\\\\shell\"]},\n  \
             \"explorerOthers\": true,\n  \"lookForUpdates\": true,\n  \"updatesChecked\": \"17\"\n}",
        );
        assert_eq!((s.theme, s.level, s.format, s.threads), (ThemeChoice::Light, Level::Maximum, Format::SevenZip, 4));
        assert_eq!(s.window, WindowPlace { x: 10, y: 20, w: 900, h: 700, maximized: false });
        assert_eq!((s.columns, s.sort_column, s.sort_descending), (vec![310.0, 90.5], 1, true));
        assert_eq!((s.recent.len(), s.recent[0].size, s.recent[0].opened), (1, 5_000_000_000, 133_800_000_000_000_000));
        assert_eq!(s.recent[0].stripes.len(), 2);
        assert_eq!((s.close_after, s.look_for_updates, s.update_put_off), (Some(1), true, 0));
        assert_eq!((s.old_records[1].values.len(), &s.old_records[1].keys[0][..]), (1, "*\\shell"));
        assert!(s.old_records[0].is_empty());
    }

    #[test]
    fn broken_files() {
        assert_eq!(Settings::from_json(""), Settings::default());
        assert_eq!(Settings::from_json("{\"theme\": \"li"), Settings::default());
        let odd = "{\"theme\": 5, \"level\": \"x\", \"format\": \".rar\", \"cores\": -3, \"window\": [], \"columns\": \"a\", \
                   \"recent\": {}, \"closeAfter\": \"soon\", \"updatePutOff\": \"99999999999999999999999\", \
                   \"reopen\": [\"C:\\\\a.furl\"]}";
        assert_eq!(Settings::from_json(odd), Settings::default());
    }

    #[test]
    fn self_extracting_is_never_remembered() {
        let mut s = Settings::default();
        s.remember_format(Format::Zip);
        s.remember_format(Format::SelfExtracting);
        assert_eq!(s.format, Format::Zip);
        assert_eq!(Settings::from_json("{\"format\": \".furl.exe\"}").format, Format::Furl);
        for f in CREATABLE_FORMATS.iter().filter(|f| f.format != Format::SelfExtracting) {
            s.remember_format(f.format);
            assert_eq!(Settings::from_json(&s.to_json()).format, f.format);
        }
    }

    #[test]
    fn a_file_that_nobody_can_read_now() {
        let folder = std::env::temp_dir().join(format!("furl-unreadable-{}", std::process::id()));
        let file = folder.join("settings.json");
        assert!(full().save(&file) && Settings::load(Some(&file)) == full());
        {
            use std::os::windows::fs::OpenOptionsExt;
            let _held = fs::File::options().read(true).share_mode(0).open(&file).unwrap();
            let s = Settings::load(Some(&file));
            assert!(s.theme == ThemeChoice::System && !s.save(&file));
        }
        assert_eq!(Settings::load(Some(&file)), full(), "it is still there");
        fs::remove_dir_all(&folder).unwrap();
        assert!(!Settings::load(Some(&file)).unreadable, "none at all is no reason to worry");
    }

    /// Two windows that were open at the same time, and save one after the other.
    #[test]
    fn several_windows() {
        let folder = std::env::temp_dir().join(format!("furl-windows-{}", std::process::id()));
        let file = folder.join("settings.json");
        let archive = |i: u64| Recent { path: format!("C:\\{i}.furl").into(), opened: i, ..Default::default() };
        let mut start = Settings { threads: 4, ..Settings::default() };
        (0..3).for_each(|i| start.remember(archive(i)));
        assert!(start.save(&file));
        let open = || (Settings::load(Some(&file)), Settings::load(Some(&file)));
        let ((mut a, mut a_saved), (mut b, mut b_saved)) = (open(), open());

        b.look_for_updates = false;
        b.level = Level::Maximum;
        b.remember(archive(7));
        b.remember_sources(Path::new("C:\\7.furl"), vec!["C:\\x".into()]);
        b.forget(Path::new("C:\\1.furl"));
        assert!(b.save_changes(&mut b_saved, &file));
        a.threads = 8;
        a.remember(archive(8));
        a.window.w = 900;
        assert!(a.save_changes(&mut a_saved, &file) && a.save_changes(&mut a_saved, &file));
        let s = Settings::load(Some(&file));
        assert_eq!((s.look_for_updates, s.level, s.threads, s.window.w), (false, Level::Maximum, 8, 900));
        let recent: Vec<u64> = s.recent.iter().map(|r| r.opened).collect();
        assert_eq!((recent, s.sources.len()), (vec![8, 7, 2, 0], 1));
        // what is changed back counts as well
        b.level = Level::Balanced;
        assert!(b.save_changes(&mut b_saved, &file));
        let s = Settings::load(Some(&file));
        assert_eq!((s.level, s.threads, s.recent.len()), (Level::Balanced, 8, 4));
        // A list that is full loses its oldest one, and only that one.
        (10..17).for_each(|i| a.remember(archive(i)));
        assert!(a.save_changes(&mut a_saved, &file));
        let recent: Vec<u64> = Settings::load(Some(&file)).recent.iter().map(|r| r.opened).collect();
        assert_eq!(recent, [16, 15, 14, 13, 12, 11, 10, 8]);

        // While nobody can read it nothing is changed, and what this window knows is not lost.
        {
            use std::os::windows::fs::OpenOptionsExt;
            let _held = fs::File::options().read(true).share_mode(0).open(&file).unwrap();
            a.threads = 2;
            assert!(!a.save_changes(&mut a_saved, &file));
        }
        assert!(a.save_changes(&mut a_saved, &file) && Settings::load(Some(&file)).threads == 2);
        // damaged, or gone: then all of it is written
        for text in ["{\"theme\": \"li", "", "null", "[1]"] {
            fs::write(&file, text).unwrap();
            assert!(a.save_changes(&mut a_saved, &file));
            assert_eq!(Settings::load(Some(&file)), a, "after {text}");
        }
        fs::remove_file(&file).unwrap();
        assert!(a.save_changes(&mut a_saved, &file) && Settings::load(Some(&file)) == a);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn recent_archives() {
        let mut s = Settings::default();
        for i in 0..20 {
            s.remember(Recent { path: format!("C:\\{i}.furl").into(), ..Default::default() });
        }
        assert_eq!((s.recent.len(), &s.recent[0].path), (8, &PathBuf::from("C:\\19.furl")));
        s.remember(Recent { path: "c:\\15.FURL".into(), size: 3, ..Default::default() });
        assert_eq!((s.recent.len(), s.recent[0].size), (8, 3));
    }

    #[test]
    fn later_is_a_day() {
        let day = 864_000_000_000;
        let s = Settings { update_put_off: 10 * day, ..Default::default() };
        assert!(s.update_is_put_off(10 * day + 5) && !s.update_is_put_off(11 * day) && !s.update_is_put_off(9 * day));
        assert!(!Settings::default().update_is_put_off(10 * day), "nobody has ever said so");
    }

    #[test]
    fn on_disk() {
        let folder = std::env::temp_dir().join(format!("furl-settings-{}", std::process::id()));
        let file = folder.join("deep").join("settings.json");
        assert_eq!(Settings::load(Some(&file)), Settings::default());
        assert!(full().save(&file) && full().save(&file));
        assert_eq!(Settings::load(Some(&file)), full());
        assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
        fs::remove_dir_all(&folder).unwrap();
        assert!(Settings::default_file().unwrap().ends_with("Furl\\settings.json"));
    }
}
