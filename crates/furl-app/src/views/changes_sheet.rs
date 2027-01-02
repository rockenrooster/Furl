//! What is different in one version of an archive from another one.
use std::cell::RefCell;
use std::rc::{Rc, Weak};

use furl_engine::archive::attributes::is_link;
use furl_engine::{Archive, Change, Errc, Result, StopToken, Version, differences, differences_by_date};

use crate::base::format;
use crate::base::geom::*;
use crate::core::app::App;
use crate::core::names::is_disk_image;
use crate::gfx::canvas::Canvas;
use crate::gfx::icons::Icon;
use crate::gfx::text::{TextEngine, Type};
use crate::gfx::theme::Tok;
use crate::ui::controls::{Look, Segmented};
use crate::ui::dialog::Dialog;
use crate::ui::list::{List, ListState, RowLook};
use crate::ui::widget::*;

const ROW: f32 = 32.0;
/// More than these scroll.
const MOST_ROWS: usize = 12;

struct Row {
    change: Change,
    folder: bool,
    path: String,
    /// Where it was before, or how large.
    before: String,
    size: u64,
    /// On a drive: one that somebody has made himself, and not Windows or a program.
    is_own: bool,
}

/// What has become of the files, ready to be shown. Made in another thread.
pub struct Changes {
    from: Version,
    to: Version,
    rows: Vec<Row>,
    /// They are about the files on a drive whose image is in there, and that isn't known as exactly.
    is_about_a_drive: bool,
    /// Drives and images that Furl can't look into.
    closed: Vec<String>,
}
/// The name of a file on a drive, without that of the drive.
fn on_drive<'a>(path: &'a str, drives: &[String]) -> &'a str {
    match path.split_once('/') {
        Some((drive, rest)) if drives.iter().any(|x| x == drive) => rest,
        _ => path,
    }
}
impl Changes {
    /// `open`: a file in both of them as an archive of its own, for images of drives.
    pub fn between(
        before: &dyn Archive, after: &dyn Archive, open: impl Fn(&str) -> Result<[Box<dyn Archive>; 2]>,
        stop: &StopToken,
    ) -> Result<Self> {
        let version = |a: &dyn Archive| {
            let i = a.info();
            i.versions.iter().find(|v| v.number == i.version).cloned().unwrap_or_default()
        };
        let row = |d: &furl_engine::Difference, before: &dyn Archive, after: &dyn Archive, names: &[Vec<String>; 2]| {
            let was = d.before.and_then(|i| before.entries().get(i as usize));
            let is = d.after.and_then(|i| after.entries().get(i as usize));
            let e = is.or(was)?;
            let before = match (d.change, was) {
                (Change::Changed, Some(was)) if was.size != e.size => t!("{} before", format::size(was.size)),
                (Change::Moved, Some(was)) => t!("from {}", on_drive(&was.path, &names[0])),
                _ => String::new(),
            };
            let bare = on_drive(&e.path, &names[usize::from(is.is_some())]);
            let is_own = !is_link(e.attributes) && is_of_people(bare);
            Some(Row { change: d.change, folder: e.is_folder(), path: e.path.clone(), before, size: e.size, is_own })
        };
        let (mut rows, mut of_drives, mut closed) = (Vec::new(), Vec::new(), Vec::new());
        let mut is_about_a_drive = false;
        for d in differences(before, after, stop)? {
            let Some(image) = row(&d, before, after, &Default::default()) else { continue };
            // That an image has changed says nothing. What people want to know is which files on the drive have.
            let inner = if d.change == Change::Changed && is_disk_image(&image.path) {
                open(&image.path)
            } else {
                Err(Errc::Unsupported.into())
            };
            match inner {
                Ok([was, is]) => {
                    let mut all = differences_by_date(&*was, &*is)?;
                    let first = of_drives.len();
                    of_drives.extend(all.files.iter().filter_map(|d| row(d, &*was, &*is, &all.names)));
                    // which drive that is only matters if there are own files on several of them
                    let names = all.names.concat();
                    let drive = |x: &Row| names.iter().position(|y| x.path.starts_with(&format!("{y}/")));
                    let mut own = of_drives[first..].iter().filter(|x| x.is_own).map(drive);
                    let one = own.next().flatten().filter(|one| own.all(|x| x == Some(*one)));
                    if let Some(one) = one {
                        for x in of_drives[first..].iter_mut().filter(|x| drive(x) == Some(one)) {
                            x.path.drain(..=names[one].len());
                        }
                    }
                    // a whole drive is one thing, however much there is on it
                    rows.extend(all.drives.drain(..).map(|(change, name, files)| {
                        let before = t!("a whole drive, {} files", format::count(files));
                        let path = if name.is_empty() { image.path.clone() } else { name };
                        Row { change, folder: true, path, before, size: 0, is_own: true }
                    }));
                    closed.append(&mut all.closed);
                    is_about_a_drive = true;
                }
                Err(e) if matches!(e.code, Errc::Cancelled | Errc::OutOfMemory) => return Err(e),
                // one that Furl can't look into stays what it is: a file that has changed
                Err(_) => {
                    if d.change == Change::Changed && is_disk_image(&image.path) {
                        closed.push(image.path.clone());
                    }
                    rows.push(image);
                }
            }
        }
        // Windows changes thousands of its own files every day
        of_drives.sort_by_key(|x| !x.is_own);
        rows.append(&mut of_drives);
        Ok(Self { from: version(before), to: version(after), rows, is_about_a_drive, closed })
    }
    /// How many of a person's own, if there are others as well.
    fn own(&self) -> Option<usize> {
        let own = self.rows.iter().filter(|x| x.is_own).count();
        (self.is_about_a_drive && own != 0 && own != self.rows.len()).then_some(own)
    }
    /// "4 new", "1 gone", and what that is about.
    fn counts(&self) -> Vec<(Change, String)> {
        let count = |change: Change| self.rows.iter().filter(|r| r.change == change).count() as u64;
        let mut all = Vec::new();
        for (change, text) in [
            (Change::New, t!("{} new", format::count(count(Change::New)))),
            (Change::Changed, t!("{} changed", format::count(count(Change::Changed)))),
            (Change::Moved, t!("{} moved", format::count(count(Change::Moved)))),
            (Change::Gone, t!("{} gone", format::count(count(Change::Gone)))),
        ] {
            if count(change) != 0 {
                all.push((change, text));
            }
        }
        all
    }
}

/// Whether somebody has made this file himself, as far as its place tells: what lies in the folder of a person, and not what programs keep there. On other drives it's all but what programs put there. `path`: on its drive.
fn is_of_people(path: &str) -> bool {
    const OF_WINDOWS: [&str; 30] = [
        "Windows",
        "Windows.old",
        "$Windows.~BT",
        "$Windows.~WS",
        "$WinREAgent",
        "$SysReset",
        "$GetCurrent",
        "$Recycle.Bin",
        "System Volume Information",
        "Recovery",
        "Boot",
        "EFI",
        "PerfLogs",
        "ESD",
        "Config.Msi",
        "MSOCache",
        "inetpub",
        "OneDriveTemp",
        "Documents and Settings",
        "ProgramData",
        "Program Files",
        "Program Files (x86)",
        "Program Files (Arm)",
        // what games and the store put on other drives
        "WindowsApps",
        "WpSystem",
        "WUDownloadCache",
        "XboxGames",
        "SteamLibrary",
        "Epic Games",
        "DeliveryOptimization",
    ];
    const AT_THE_TOP: [&str; 8] = [
        "pagefile.sys",
        "swapfile.sys",
        "hiberfil.sys",
        "DumpStack.log",
        "DumpStack.log.tmp",
        "bootmgr",
        "BOOTNXT",
        "BOOTSECT.BAK",
    ];
    // nobody's: new people on this PC begin with these
    const NOBODY: [&str; 4] = ["Default", "Default User", "All Users", "defaultuser0"];
    let is_in = |all: &[&str], x: &str| all.iter().any(|y| y.eq_ignore_ascii_case(x));
    let parts: Vec<&str> = path.split('/').collect();
    let name = parts.last().copied().unwrap_or_default();
    if is_in(&OF_WINDOWS, parts[0]) || is_in(&["desktop.ini", "Thumbs.db"], name) {
        return false;
    }
    if parts.len() == 1 {
        return !is_in(&AT_THE_TOP, name);
    }
    if !parts[0].eq_ignore_ascii_case("Users") {
        return true;
    }
    let is_registry = name.get(..10).is_some_and(|x| x.eq_ignore_ascii_case("ntuser.dat"));
    match parts[1..] {
        [person, ..] if is_in(&NOBODY, person) => false,
        [_, _] => !is_registry && !name.eq_ignore_ascii_case("ntuser.ini"),
        // ".nuget" and the like
        [_, folder, ..] => !folder.eq_ignore_ascii_case("AppData") && !folder.starts_with('.'),
        _ => true,
    }
}
fn word(change: Change) -> &'static str {
    match change {
        Change::New => t!("New"),
        Change::Changed => t!("Changed"),
        Change::Moved => t!("Moved"),
        Change::Gone => t!("Gone"),
    }
}

/// Where things go in a row.
struct Places {
    sign: Rect,
    word: Rect,
    path: Rect,
    before: Rect,
    size: Rect,
}
impl Places {
    fn of(text: &TextEngine, r: Rect, x: &Row) -> Self {
        let (mut line, room) = (r.inset_by(14.0, 0.0), text.room());
        let sign = line.cut_left(16.0, 8.0);
        let word = line.cut_left(64.0 * room, 8.0);
        let size = if x.folder { Rect::default() } else { line.cut_right(74.0 * room, 12.0) };
        let mut before = Rect::default();
        if !x.before.is_empty() {
            let wanted = text.measure(&x.before, Type::Caption).w + 2.0;
            before = line.cut_right(wanted.min(line.w * 0.45), 12.0);
        }
        Self { sign, word, path: line, before, size }
    }
}

#[derive(Clone, Copy)]
enum Show {
    Own,
    All,
    Only(Change),
}
pub struct ChangeList {
    base: Base,
    list: ListState,
    rows: Vec<Row>,
    /// Those on the screen, as somebody may only want to see the new ones.
    shown: RefCell<Vec<u32>>,
}
impl ChangeList {
    fn new(rows: Vec<Row>) -> Rc<Self> {
        let list = Rc::new_cyclic(|me: &Weak<Self>| Self {
            base: Base::new(me),
            list: ListState::new(ROW, false, false),
            shown: RefCell::new((0..rows.len() as u32).collect()),
            rows,
        });
        let me: Weak<dyn List> = Rc::downgrade(&list) as _;
        list.set_up(me);
        list.set_tag("change-list");
        list
    }
    fn show_only(&self, show: Show) {
        let is_one = |x: &Row| match show {
            Show::Own => x.is_own,
            Show::All => true,
            Show::Only(change) => x.change == change,
        };
        *self.shown.borrow_mut() = (0..).zip(&self.rows).filter(|(_, x)| is_one(x)).map(|(i, _)| i).collect();
        self.select_none();
        self.rows_changed(false);
    }
    fn at(&self, row: usize) -> &Row {
        &self.rows[self.shown.borrow()[row] as usize]
    }
}
impl List for ChangeList {
    fn list(&self) -> &ListState {
        &self.list
    }
    fn count(&self) -> usize {
        self.shown.borrow().len()
    }
    fn paint_row(&self, c: &Canvas, row: usize, r: Rect, look: RowLook) {
        let x = self.at(row);
        let card = r.inset_by(4.0, 1.0);
        if look.hot || look.selected {
            c.fill(card, c[if look.selected { Tok::Surface3 } else { Tok::Surface2 }], 6.0);
        }
        if look.ring {
            c.stroke_wide(card, c[Tok::Focus], 6.0, 2.0);
        }
        let (icon, colour) = match x.change {
            Change::New => (Icon::Add, Tok::Good),
            Change::Changed => (Icon::Edit, Tok::Warn),
            Change::Moved => (Icon::Forward, Tok::Accent),
            Change::Gone => (Icon::Delete, Tok::Bad),
        };
        let (p, quiet) = (Places::of(c.text_engine, r, x), c[Tok::Text2]);
        c.icon_sized(p.sign, icon, c[colour], 13.0);
        c.text(p.word, word(x.change), Type::Row, quiet);
        if !x.folder {
            c.text(p.size, &format::size(x.size), Type::Row.end().tabular(), quiet);
        }
        if !x.before.is_empty() {
            let before = c.text_engine.fit_middle(&x.before, Type::Caption, p.before.w);
            c.text(p.before, &before, Type::Caption.end(), quiet);
        }
        // the end of a path says more than its middle
        let ink = c[if x.change == Change::Gone { Tok::Text2 } else { Tok::Text1 }];
        c.text(p.path, &c.text_engine.fit_middle(&x.path, Type::Row, p.path.w), Type::Row, ink);
    }
    fn row_tooltip(&self, row: usize) -> String {
        let (x, ui) = (self.at(row), self.ui());
        let (text, p) = (ui.text(), Places::of(ui.text(), self.row_rect(row), x));
        let is_cut = |words: &str, kind, place: Rect| text.measure(words, kind).w > place.w;
        match (is_cut(&x.path, Type::Row, p.path), is_cut(&x.before, Type::Caption, p.before)) {
            (false, false) => String::new(),
            _ if x.before.is_empty() => x.path.clone(),
            _ => format!("{}\n{}", x.path, x.before),
        }
    }
    fn row_label(&self, row: usize) -> String {
        let x = self.at(row);
        let mut text = format!("{}, {}", word(x.change), x.path);
        if !x.folder {
            text += &format!(", {}", format::size(x.size));
        }
        if !x.before.is_empty() {
            text += &format!(", {}", x.before);
        }
        text
    }
}
impl Widget for ChangeList {
    fn base(&self) -> &Base {
        &self.base
    }
    fn behaviour(&self) -> Behaviour<'_> {
        Behaviour::List(self)
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, self.rows.len().min(MOST_ROWS) as f32 * ROW + 8.0)
    }
    fn layout(&self) {
        self.layout_list();
    }
    fn paint(&self, c: &Canvas) {
        c.fill(self.rect(), c[if c.theme.dark { Tok::Bg } else { Tok::Surface1 }], 8.0);
        c.stroke(self.rect(), c[Tok::Line], 8.0);
        self.paint_list(c);
    }
    fn label(&self) -> String {
        t!("Changes").into()
    }
}

/// The list, and above it what to show of it if there is a choice. It stays as high as it is with all of them.
struct ChangesBody {
    base: Base,
    choice: Option<Rc<Segmented>>,
    list: Rc<ChangeList>,
}
impl ChangesBody {
    const CHOICE: f32 = 32.0;
    const GAP: f32 = 10.0;

    /// `own`: how many of them are a person's own. They are what he sees first.
    fn new(counts: Vec<(Change, String)>, own: Option<usize>, rows: Vec<Row>) -> Rc<Self> {
        let mut choices: Vec<(Show, String)> = Vec::new();
        choices.extend(own.map(|n| (Show::Own, t!("Your files: {}", format::count(n as u64)))));
        choices.push((Show::All, t!("All {}", format::count(rows.len() as u64))));
        if counts.len() > 1 {
            choices.extend(counts.into_iter().map(|(change, text)| (Show::Only(change), text)));
        }
        let list = ChangeList::new(rows);
        list.show_only(choices[0].0);
        let choice = (choices.len() > 1).then(|| {
            let (kinds, texts): (Vec<Show>, Vec<String>) = choices.into_iter().unzip();
            let choice = Segmented::new(t!("Show"), &texts.iter().map(|x| &x[..]).collect::<Vec<_>>());
            choice.set_tag("show-changes");
            let show = move |list: &ChangeList, &i: &usize| list.show_only(kinds[i]);
            choice.on_change.set_with(when_told(&Rc::downgrade(&list), show));
            choice
        });
        let body = Rc::new_cyclic(|me: &Weak<Self>| Self { base: Base::new(me), choice, list });
        if let Some(choice) = &body.choice {
            body.add(choice.clone());
        }
        body.add(body.list.clone());
        body
    }
}
impl Widget for ChangesBody {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        let above = if self.choice.is_some() { Self::CHOICE + Self::GAP } else { 0.0 };
        size(max_width, above + self.list.rows.len().min(MOST_ROWS) as f32 * ROW + 8.0)
    }
    fn layout(&self) {
        let mut r = self.rect();
        if let Some(choice) = &self.choice {
            let line = r.cut_top(Self::CHOICE, Self::GAP);
            choice.place(rect(line.x, line.y, choice.measure(line.w).w.min(line.w), line.h));
        }
        self.list.place(r);
    }
    fn paint(&self, c: &Canvas) {
        self.paint_children(c);
    }
    fn role(&self) -> Role {
        Role::Group
    }
}

/// `picked`: what was selected in the list of versions, for whoever goes back to it.
pub fn changes_sheet(app: &Weak<App>, changes: Changes, picked: Vec<u32>) -> Rc<Dialog> {
    let (from, to) = (changes.from.number, changes.to.number);
    let when_made = format::date(changes.from.created);
    let (counts, own) = (changes.counts(), changes.own());
    let note = match &counts[..] {
        [] => t!("No file is different from version {} of {}.", from, when_made),
        [one] => t!("Since version {} of {}: {}.", from, when_made, one.1),
        // the list says how many of each
        _ => t!("Compared with version {} of {}.", from, when_made),
    };
    let mut note = note.to_string();
    if changes.is_about_a_drive {
        note += &format!(" {}", t!("Files with the same size and date count as unchanged."));
        if !changes.rows.is_empty() && !changes.rows.iter().any(|x| x.is_own) {
            note += &format!(" {}", t!("None of these are your own files."));
        }
    }
    if !changes.closed.is_empty() {
        let names = changes.closed.join(", ");
        note += &format!(" {}", t!("Furl can't look into {}, so it can't tell what has changed there.", names));
    }
    let dialog = Dialog::new(t!("Changes in version {}", to), note, 720.0);
    dialog.set_tag("changes-sheet");
    if !changes.rows.is_empty() {
        let body = dialog.set_body(ChangesBody::new(counts, own, changes.rows));
        dialog.set_first_focus(&*body.list);
    }
    dialog.add_button(t!("Close"), Look::Accent, || {}).set_tag("cancel");
    dialog
        .add_button(t!("Versions"), Look::Plain, when(app, move |app: &App| app.show_versions_with(&picked)))
        .set_tag("back-to-versions");
    dialog
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Names from a Windows 11 on which somebody has worked, and a few of other drives.
    #[test]
    fn whose_file_it_is() {
        let own = [
            "Users/Anna/Documents/letter.docx",
            "users/anna/Desktop/plan.txt",
            "Users/Public/Pictures/a.jpg",
            "Users/Anna/notes.txt",
            "Work/files/1.bin",
            "Windows photos/a.jpg",
            "Films/Windows/a.mkv",
            "letter.txt",
        ];
        let others = [
            "Windows/System32/config/SOFTWARE",
            "WINDOWS/explorer.exe",
            "Windows",
            "Program Files/Furl/Furl.exe",
            "Program Files (x86)/a.dll",
            "ProgramData/Microsoft/a.db",
            "Users/Anna/AppData/Local/Temp/a.tmp",
            "Users/Anna/appdata/a",
            "Users/Anna/NTUSER.DAT",
            "Users/Anna/ntuser.dat.LOG1",
            "Users/Anna/NTUSER.DAT{53b39e88}.TM.blf",
            "Users/Anna/ntuser.ini",
            "Users/Anna/.nuget/packages/a.dll",
            "Users/Anna/Documents/desktop.ini",
            "Users/Default/NTUSER.DAT",
            "Users/Default/Documents/a",
            "$Recycle.Bin/S-1-5-21/$R1.docx",
            "System Volume Information/tracking.log",
            "Recovery/WindowsRE/Winre.wim",
            "EFI/Boot/bootx64.efi",
            "pagefile.sys",
            "DumpStack.log.tmp",
            "SteamLibrary/steamapps/common/a.pak",
        ];
        assert!(own.iter().all(|x| is_of_people(x)), "{:?}", own.iter().find(|x| !is_of_people(x)));
        assert!(!others.iter().any(|x| is_of_people(x)), "{:?}", others.iter().find(|x| is_of_people(x)));
    }
}
