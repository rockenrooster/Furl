//! What the app remembers between runs: %LOCALAPPDATA%\Furl\settings.json.
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use furl_engine::{Format, Level, find_format, format_of};
use serde_json::{Map, Value, json};
use windows::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

use crate::base::kinds::Kind;
use crate::gfx::roll::Stripe;
use crate::shell::explorer::{OldRecord, RegistryValue};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}
const THEMES: [&str; 3] = ["system", "light", "dark"];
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
    /// When Furl starts, once a day.
    pub look_for_updates: bool,
    /// FILETIME of the last time.
    pub updates_checked: u64,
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
            updates_checked: 0,
            old_records: Default::default(),
            unreadable: false,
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
    /// Whether it is time to look for a new version again.
    pub fn updates_due(&self, now: u64) -> bool {
        const DAY: u64 = 864_000_000_000;
        // A time in the future comes from a clock that was wrong; it must not put this off for years.
        self.look_for_updates && now.checked_sub(self.updates_checked).is_none_or(|since| since >= DAY)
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
            "updatesChecked": self.updates_checked.to_string(),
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
        let d = Self::default();
        let Ok(v) = serde_json::from_str::<Value>(json.trim_start_matches('\u{feff}')) else { return d };
        let pick = |names: &[&str], v: &Value| names.iter().position(|n| v.as_str() == Some(n));
        let place = |name: &str| v["window"][name].as_f64().unwrap_or(0.0).clamp(-1e6, 1e6) as i32;
        let themes = [ThemeChoice::System, ThemeChoice::Light, ThemeChoice::Dark];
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
        Self {
            theme: pick(&THEMES, &v["theme"]).map_or(d.theme, |i| themes[i]),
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
            updates_checked: time(&v["updatesChecked"]),
            old_records: OLD_RECORDS.map(|name| record(&v[name])),
            unreadable: false,
        }
    }

    pub fn default_file() -> Option<PathBuf> {
        Some(local_folder()?.join("settings.json"))
    }
    pub fn load(file: Option<&Path>) -> Self {
        let Some(file) = file else { return Self::default() };
        let mut json = fs::read(file);
        // a backup program or a virus scanner may have it at the moment
        for _ in 0..20 {
            if !json.as_ref().is_err_and(|e| e.kind() != ErrorKind::NotFound) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
            json = fs::read(file);
        }
        let unreadable = json.as_ref().is_err_and(|e| e.kind() != ErrorKind::NotFound);
        Self { unreadable, ..Self::from_json(&String::from_utf8_lossy(&json.unwrap_or_default())) }
    }
    pub fn save(&self, file: &Path) -> bool {
        if self.unreadable {
            return false; // what is in there must not get lost
        }
        // Written beside the old file and swapped in, so a crash or a full disk cannot leave half a file.
        let mut new = file.as_os_str().to_owned();
        new.push(".new");
        _ = file.parent().map(fs::create_dir_all);
        fs::write(&new, self.to_json()).and_then(|()| fs::rename(&new, file)).is_ok()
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
            updates_checked: u64::MAX,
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
        assert_eq!((s.close_after, s.updates_checked), (Some(1), 17));
        assert_eq!((s.old_records[1].values.len(), &s.old_records[1].keys[0][..]), (1, "*\\shell"));
        assert!(s.old_records[0].is_empty());
    }

    #[test]
    fn broken_files() {
        assert_eq!(Settings::from_json(""), Settings::default());
        assert_eq!(Settings::from_json("{\"theme\": \"li"), Settings::default());
        let odd = "{\"theme\": 5, \"level\": \"x\", \"format\": \".rar\", \"cores\": -3, \"window\": [], \"columns\": \"a\", \
                   \"recent\": {}, \"closeAfter\": \"soon\", \"updatesChecked\": \"99999999999999999999999\"}";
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
    fn when_to_look_for_updates() {
        let day = 864_000_000_000;
        let s = Settings { updates_checked: 10 * day, ..Default::default() };
        assert!(!s.updates_due(10 * day + 5) && s.updates_due(11 * day) && s.updates_due(9 * day));
        assert!(!Settings { look_for_updates: false, ..s }.updates_due(20 * day));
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
