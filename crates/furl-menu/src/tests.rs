//! The library as Explorer uses it, with real files, on a registry that nobody else looks at. Whether both menus show the same of what the app really writes is a
//! test of the app (`furl-app/src/shell/explorer.rs`), and of the installer.
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::System::Registry::*;

use super::*;

const BOTH: [&str; 2] = ["Furl here", "Furl into an archive..."];
const ARCHIVE: [&str; 4] = ["Unfurl here", "Unfurl to...", "Furl here", "Furl into an archive..."];
const OWN: [&str; 5] = ["Unfurl here", "Unfurl to...", "Test archive", "Furl here", "Furl into an archive..."];

type Started = (String, Vec<String>, String);
thread_local! {
    static PLACE: RefCell<String> = RefCell::default();
    static STARTED: RefCell<Vec<Started>> = RefCell::default();
    static SELECTED: RefCell<Option<IShellItemArray>> = RefCell::default();
}
fn place() -> String {
    PLACE.with_borrow(Clone::clone)
}
/// Takes the place of `HKEY_CLASSES_ROOT`.
pub fn classes() -> (HKEY, String) {
    (HKEY_CURRENT_USER, place() + "\\")
}
/// Takes the place of what starts the app.
pub fn start(_: Option<&IUnknown>, program: &str, lines: &[Vec<u16>], folder: &HSTRING) -> Result<()> {
    let lines = lines.iter().map(|line| String::from_utf16(line).unwrap()).collect();
    STARTED.with_borrow_mut(|all| all.push((program.into(), lines, folder.to_string_lossy())));
    Ok(())
}

/// Takes the place of the window that shows the menu.
pub fn selection(_: Option<&IUnknown>) -> Option<IShellItemArray> {
    SELECTED.with_borrow(Clone::clone)
}

/// COM for the thread of a test, which has to close it as well. If the thread just ends, Windows takes it down while the next test is at work already. The shell stands no refusal
/// at that moment: it ends the program, with the code 0xC0000409.
struct Apartment;
impl Apartment {
    fn new() -> Self {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.unwrap();
        Self
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        SELECTED.set(None); // if the test has failed
        unsafe { CoUninitialize() };
    }
}

/// Files, and what the registry has for them. The objects of the library are counted, so there is only one of these at a time.
struct Desk {
    folder: PathBuf,
    // in this order: the next test only begins when it is closed
    _apartment: Apartment,
    _alone: std::sync::MutexGuard<'static, ()>,
}
impl Desk {
    fn new() -> Self {
        static ALONE: Mutex<()> = Mutex::new(());
        let alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let apartment = Apartment::new();
        PLACE.set(format!("Software\\FurlMenuTest{}", std::process::id()));
        let folder = std::env::temp_dir().join(format!("furl-menu-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let desk = Self { folder, _apartment: apartment, _alone: alone };
        for (key, titles) in [("*", &BOTH[..]), ("Directory", &BOTH), (".zip", &ARCHIVE), (".furl", &OWN)] {
            let class = if key.starts_with('.') { format!("SystemFileAssociations\\{key}") } else { key.into() };
            desk.entry(&format!("{class}\\shell\\Furl"), titles);
        }
        desk
    }
    /// As the app writes it.
    fn entry(&self, key: &str, titles: &[&str]) {
        let put = |key: &str, name: &str, data: &str| {
            let (key, data) = (HSTRING::from(format!("{}\\{key}", place())), HSTRING::from(data));
            let (name, size) = (HSTRING::from(name), data.len() as u32 * 2 + 2);
            let from = Some(data.as_ptr().cast());
            let written = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &key, &name, REG_SZ.0, from, size) };
            assert_eq!(written, ERROR_SUCCESS);
        };
        put(key, "MUIVerb", "Furl");
        put(key, "Icon", "\"C:\\Program Files\\Furl\\FurlApp.exe\",0");
        put(key, "MultiSelectModel", "Player");
        for title in titles {
            let (number, argument) = match *title {
                "Unfurl here" => ("1Extract", "--extract-here"),
                "Unfurl to..." => ("2ExtractTo", "--extract"),
                "Test archive" => ("3Test", "--test"),
                "Furl here" => ("4Create", "--create-here"),
                _ => ("5CreateTo", "--create"),
            };
            let key = format!("{key}\\shell\\{number}");
            put(&key, "MUIVerb", title);
            put(&key, "Icon", "\"C:\\Program Files\\Furl\\FurlApp.exe\",0");
            if number > "4" {
                put(&key, "MultiSelectModel", "Player");
            }
            let command = format!("\"C:\\Program Files\\Furl\\FurlApp.exe\" {argument} \"%1\"");
            put(&format!("{key}\\command"), "", &command);
        }
    }
    fn forget(&self, key: &str) {
        let key = HSTRING::from(format!("{}\\{key}", place()));
        assert_eq!(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &key) }, ERROR_SUCCESS);
    }
    /// Files, or folders if the name ends with "\".
    fn paths(&self, names: &[&str]) -> Vec<PathBuf> {
        let make = |name: &&str| {
            let path = self.folder.join(name.trim_end_matches('\\'));
            if name.ends_with('\\') {
                std::fs::create_dir_all(&path).unwrap()
            } else {
                std::fs::write(&path, "x").unwrap()
            }
            path
        };
        names.iter().map(make).collect()
    }
    fn select(&self, names: &[&str]) -> IShellItemArray {
        items(&self.paths(names))
    }
}
impl Drop for Desk {
    fn drop(&mut self) {
        _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(place())) };
        _ = std::fs::remove_dir_all(&self.folder);
        if !std::thread::panicking() {
            assert_eq!(DllCanUnloadNow(), S_OK, "somebody still has something of it");
        }
    }
}
fn items(paths: &[PathBuf]) -> IShellItemArray {
    unsafe {
        let parse = |path: &PathBuf| {
            let mut item = std::ptr::null_mut();
            SHParseDisplayName(&HSTRING::from(path.as_path()), None, &mut item, 0, None).unwrap();
            item
        };
        let all: Vec<_> = paths.iter().map(parse).collect();
        let list: Vec<_> = all.iter().map(|item| item.cast_const()).collect();
        let array = SHCreateShellItemArrayFromIDLists(&list).unwrap();
        all.iter().for_each(|item| CoTaskMemFree(Some(item.cast())));
        array
    }
}

fn menu() -> IExplorerCommand {
    let mut factory = std::ptr::null_mut();
    unsafe {
        DllGetClassObject(&GUID::zeroed(), &IClassFactory::IID, &mut factory).unwrap();
        IClassFactory::from_raw(factory).CreateInstance(None).unwrap()
    }
}
fn text(from: Result<PWSTR>) -> String {
    let from = from.unwrap();
    let text = unsafe { from.to_string() }.unwrap();
    unsafe { CoTaskMemFree(Some(from.0.cast())) };
    text
}
fn commands(menu: &IExplorerCommand) -> Vec<IExplorerCommand> {
    let all = unsafe { menu.EnumSubCommands() }.unwrap();
    let mut found = Vec::new();
    loop {
        // one by one, as Explorer does
        let (mut next, mut got) = ([None], 7);
        let said = unsafe { all.Next(&mut next, Some(&mut got)) };
        assert_eq!((said, got), if next[0].is_some() { (S_OK, 1) } else { (S_FALSE, 0) });
        let [Some(command)] = next else { return found };
        found.push(command);
    }
}
/// What somebody sees. Nothing if there is no entry.
fn shown(items: &IShellItemArray) -> Option<Vec<String>> {
    let menu = menu();
    unsafe {
        let state = menu.GetState(items, true).unwrap();
        if state == ECS_HIDDEN.0 as u32 {
            assert!(commands(&menu).is_empty());
            return None;
        }
        assert_eq!(state, ECS_ENABLED.0 as u32);
        assert_eq!(text(menu.GetTitle(items)), "Furl");
        assert_eq!(text(menu.GetIcon(items)), "C:\\Program Files\\Furl\\FurlApp.exe,0");
        assert_eq!(menu.GetFlags().unwrap(), ECF_HASSUBCOMMANDS.0 as u32);
        let title = |command: &IExplorerCommand| {
            assert_eq!(command.GetState(items, true).unwrap(), ECS_ENABLED.0 as u32);
            assert_eq!(text(command.GetIcon(items)), "C:\\Program Files\\Furl\\FurlApp.exe,0");
            assert_eq!(command.GetFlags().unwrap(), ECF_DEFAULT.0 as u32);
            text(command.GetTitle(items))
        };
        Some(commands(&menu).iter().map(title).collect())
    }
}

#[test]
fn the_same_commands_as_in_the_other_menu() {
    let desk = Desk::new();
    let all = |name: &str, n: usize| (0..n).map(|i| format!("{i} {name}")).collect::<Vec<_>>();
    let (few, more, many) = (all("a.zip", 100), all("a.zip", 101), all("folder\\", 120));
    let words = |list: &[String]| list.iter().map(|s| s.as_str().to_string().leak() as &str).collect::<Vec<_>>();
    for (names, right) in [
        (vec!["a.txt"], &BOTH[..]),
        (vec!["no extension"], &BOTH),
        (vec!["folder\\"], &BOTH),
        (vec!["folder.zip\\"], &BOTH), // called like an archive, but it is none
        (vec!["a.txt", "folder\\", "b.txt"], &BOTH),
        (vec!["a.zip"], &ARCHIVE),
        (vec!["B.ZIP", "c.d.zip"], &ARCHIVE),
        (vec!["a.furl"], &OWN),
        // only what goes for all of them
        (vec!["a.furl", "a.zip"], &ARCHIVE),
        (vec!["a.zip", "a.furl"], &ARCHIVE),
        (vec!["a.zip", "a.txt"], &BOTH),
        (vec!["folder\\", "a.zip"], &BOTH),
        // each would be extracted in a window of its own
        (words(&few), &ARCHIVE),
        (words(&more), &BOTH),
        (words(&many), &BOTH),
    ] {
        assert_eq!(shown(&desk.select(&names)).unwrap(), right, "{names:?}");
    }
    assert_eq!(shown(&items(&["C:\\".into()])), None, "a drive");

    // switched off for other archives, and then altogether
    desk.forget("SystemFileAssociations\\.zip");
    assert_eq!(shown(&desk.select(&["a.zip"])).unwrap(), BOTH);
    assert_eq!(shown(&desk.select(&["a.furl"])).unwrap(), OWN);
    ["*", "Directory", "SystemFileAssociations"].iter().for_each(|key| desk.forget(key));
    for name in ["a.txt", "folder\\", "a.zip", "a.furl"] {
        assert_eq!(shown(&desk.select(&[name])), None, "{name}");
    }
}

/// Explorer names the first 16 when it asks. What is shown has to go for all that are selected, and nothing is started for files that it does not go for.
#[test]
fn more_are_selected_than_named() {
    let desk = Desk::new();
    let names: Vec<String> = (0..101).map(|i| format!("{i}.zip")).collect();
    let paths = desk.paths(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let named = items(&paths[..16]);
    let mixed = items(&[&paths[..16], &desk.paths(&["a.txt"])].concat());
    let (few, many) = (items(&paths[..100]), items(&paths));
    for (selected, right) in [(&named, &ARCHIVE[..]), (&few, &ARCHIVE), (&many, &BOTH), (&mixed, &BOTH)] {
        SELECTED.set(Some(selected.clone()));
        assert_eq!(shown(&named).unwrap(), right);
        assert_eq!(shown(&items(&paths[..15])).unwrap(), ARCHIVE, "fewer are all there are");
        // a window that does not tell
        SELECTED.set(None);
        assert_eq!(shown(&named).unwrap(), ARCHIVE);
        let menu = menu();
        unsafe { menu.GetState(&named, true) }.unwrap();
        for command in commands(&menu) {
            let title = text(unsafe { command.GetTitle(&named) });
            let started = unsafe { command.Invoke(selected, None) }.is_ok();
            assert_eq!(started, right.contains(&title.as_str()), "{title}");
            assert_eq!(STARTED.take().len(), started as usize);
        }
    }
}

/// The menu behind "Show more options" asks as well, in the thread of its window. It has the entry of the registry already.
#[test]
fn never_two_in_one_menu() {
    let desk = Desk::new();
    for name in ["a.txt", "folder\\", "a.zip"] {
        let (menu, items) = (menu(), desk.select(&[name]));
        unsafe {
            assert_eq!(text(menu.GetTitle(&items)), "Furl"); // it asks for this first
            assert_eq!(menu.GetState(&items, false).unwrap(), ECS_HIDDEN.0 as u32);
        }
        assert!(commands(&menu).is_empty());
    }
}

/// File managers and other programs show the old menu too, but they don't say that nothing may take long. The menu here is one that Windows makes for them, and the view is what
/// Explorer has in its windows.
#[test]
fn never_two_in_the_menu_of_another_program() {
    let desk = Desk::new();
    for name in ["a.txt", "folder\\", "a.zip"] {
        let (menu, items) = (menu(), desk.select(&[name]));
        let shown_by: IObjectWithSite = menu.cast().unwrap();
        let state = |site: Option<&IUnknown>| unsafe {
            shown_by.SetSite(site).unwrap();
            menu.GetState(&items, true).unwrap()
        };
        let old: IContextMenu = unsafe { items.BindToHandler(None, &BHID_SFUIObject) }.unwrap();
        assert_eq!(state(Some(&old.cast().unwrap())), ECS_HIDDEN.0 as u32, "{name}");
        assert!(commands(&menu).is_empty());

        let folder: IShellItem =
            unsafe { SHCreateItemFromParsingName(&HSTRING::from(desk.folder.as_path()), None) }.unwrap();
        let view: IShellView = unsafe { folder.BindToHandler(None, &BHID_SFViewObject) }.unwrap();
        for site in [Some(&view.cast().unwrap()), None] {
            assert_eq!(state(site), ECS_ENABLED.0 as u32, "{name}");
            assert!(!commands(&menu).is_empty());
        }
    }
}

/// Presses a command and returns what has been started.
fn press(items: &IShellItemArray, title: &str) -> Started {
    let menu = menu();
    unsafe {
        menu.GetState(items, true).unwrap();
        let all = commands(&menu);
        let command = all.iter().find(|c| text(c.GetTitle(items)) == title).unwrap();
        command.Invoke(items, None).unwrap();
    }
    let mut started = STARTED.take();
    assert_eq!(started.len(), 1);
    started.remove(0)
}
fn quoted(paths: &[PathBuf]) -> Vec<String> {
    paths.iter().map(|p| format!(" \"{}\"", p.display())).collect()
}

#[test]
fn what_is_started() {
    let desk = Desk::new();
    let paths = desk.paths(&["a b.txt", "folder\\", "\u{8CC7}\u{6599}.txt"]);
    let (program, lines, folder) = press(&items(&paths), "Furl here");
    assert_eq!(program, "C:\\Program Files\\Furl\\FurlApp.exe");
    assert_eq!(lines, [format!("--create-here{}", quoted(&paths).concat())], "all into one archive");
    assert_eq!(Path::new(&folder), desk.folder);

    // Archives are extracted each by itself.
    let paths = desk.paths(&["a.zip", "b.zip", "c.zip"]);
    let (_, lines, _) = press(&items(&paths), "Unfurl to...");
    assert_eq!(lines, quoted(&paths).iter().map(|q| format!("--extract{q}")).collect::<Vec<_>>());

    // A drive among so many files that nobody looks at each of them.
    let names: Vec<String> = (0..100).map(|i| format!("{i}.txt")).collect();
    let mut paths = desk.paths(&names.iter().map(String::as_str).collect::<Vec<_>>());
    paths.push("C:\\".into());
    let (_, lines, _) = press(&items(&paths), "Furl here");
    assert!(lines.len() == 1 && lines[0].ends_with("99.txt\" \"C:\\\\\""), "{lines:?}");

    // More than Windows lets into one command line: several, and every file in one of them, in its place.
    let names: Vec<String> = (0..900).map(|i| format!("{i} {}.txt", "long name ".repeat(9))).collect();
    let paths = desk.paths(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let (_, lines, _) = press(&items(&paths), "Furl into an archive...");
    assert!(lines.len() > 3 && lines.iter().all(|line| line.encode_utf16().count() <= 30_000), "{}", lines.len());
    let rest: Vec<&str> = lines.iter().map(|line| line.strip_prefix("--create").unwrap()).collect();
    assert_eq!(rest.concat(), quoted(&paths).concat());
}

/// Whoever asks something odd gets an answer, and never brings down the process.
#[test]
fn odd_questions() {
    let desk = Desk::new();
    unsafe {
        let mut nothing = std::ptr::null_mut();
        assert_eq!(DllGetClassObject(&GUID::zeroed(), &IShellItem::IID, &mut nothing), E_NOINTERFACE);
        let menu = menu();
        // without files
        assert_eq!(menu.GetState(None, true).unwrap(), ECS_HIDDEN.0 as u32);
        assert!(menu.GetTitle(None).is_err() && menu.GetIcon(None).is_err() && menu.GetToolTip(None).is_err());
        assert!(menu.Invoke(None, None).is_err() && commands(&menu).is_empty());
        // files that are gone meanwhile
        let gone = desk.select(&["a.zip"]);
        std::fs::remove_file(desk.folder.join("a.zip")).unwrap();
        assert_eq!(shown(&gone).unwrap(), ARCHIVE, "it goes by the name");

        let items = desk.select(&["a.furl"]);
        menu.GetState(&items, true).unwrap();
        let all = menu.EnumSubCommands().unwrap();
        let mut five = [const { None }; 7];
        let mut got = 0;
        assert_eq!(all.Next(&mut five, Some(&mut got)), S_FALSE, "there are not so many");
        assert_eq!((got, five.iter().flatten().count()), (5, 5));
        all.Reset().unwrap();
        all.Skip(4).unwrap();
        let copy = all.Clone().unwrap();
        for list in [&all, &copy] {
            let mut last = [None];
            assert_eq!(list.Next(&mut last, None), S_OK);
            assert_eq!(text(last[0].as_ref().unwrap().GetTitle(None)), "Furl into an archive...");
            assert_eq!(list.Next(&mut last, None), S_FALSE);
        }
        let command = five[0].take().unwrap();
        assert!(command.Invoke(None, None).is_err() && command.EnumSubCommands().is_err());
        // it keeps whoever shows it for as long as that wishes
        let site: IObjectWithSite = command.cast().unwrap();
        assert!(site.GetSite::<IUnknown>().is_err());
        site.SetSite(&items).unwrap();
        assert!(site.GetSite::<IShellItemArray>().is_ok());
        site.SetSite(None).unwrap();
        assert!(site.GetSite::<IUnknown>().is_err());
    }
}

/// Commands that are not written as the app writes them are left out.
#[test]
fn foreign_commands() {
    let desk = Desk::new();
    for (name, command) in [("0None", ""), ("6Else", "notepad.exe %1"), ("7Else", "\"C:\\a.exe\" --x"), ("8Else", "\"")]
    {
        let key = format!("{}\\*\\shell\\Furl\\shell\\{name}", place());
        for (key, value, data) in [(key.clone(), "MUIVerb", name), (format!("{key}\\command"), "", command)] {
            let [key, value, data] = [&key, value, data].map(HSTRING::from);
            let size = data.len() as u32 * 2;
            _ = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &key, &value, REG_SZ.0, Some(data.as_ptr().cast()), size) };
        }
    }
    assert_eq!(shown(&desk.select(&["a.txt"])).unwrap(), BOTH);
}
