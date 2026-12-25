//! The parts of the self-test that need no window: the app on its stage, with the fake engine.
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use furl_engine::{CREATABLE_FORMATS, Format, Level};

use super::pretend_updates::PretendUpdates;
use super::selftest::Report;
use super::stage::{Setup, Stage};
use crate::base::geom::*;
use crate::core::app::Wishes;
use crate::core::job::JobKind;
use crate::core::settings::Settings;
use crate::shell::explorer::pretend::Pretend;
use crate::shell::explorer::{self, RegistryStore, RegistryValue};
use crate::ui::controls::Button;
use crate::ui::list::List;
use crate::ui::menu::Menu;
use crate::ui::text_field::TextField;
use crate::ui::widget::*;
use crate::update::{Stage as Step, Updates, Version, VersionNotes};
use crate::views::archive_view::ArchiveView;
use crate::views::create_view::CreateView;
use crate::views::home_view::HomeView;
use crate::views::job_view::JobView;
use crate::views::opening_view::OpeningView;
use crate::views::unfurl_view::UnfurlView;
use crate::views::versions_sheet::{ONE_STAYS, VersionList};

pub const ALL: [(&str, fn(&Report)); 9] = [
    ("command-line", command_line),
    ("small-window", small_window),
    ("self-extracting", self_extracting),
    ("formats", formats),
    ("other-archives", other_archives),
    ("versions", versions),
    ("explorer", explorer_switches),
    ("updates", updates),
    ("labels", labels),
];

fn stage() -> Stage {
    Stage::new(Setup::default()).expect("a stage")
}
fn command(arguments: &[&str]) -> Stage {
    let s = stage();
    s.app.run_command_line(&arguments.iter().map(|a| a.into()).collect::<Vec<_>>());
    s
}
fn job_view(s: &Stage) -> Option<Rc<JobView>> {
    s.app.view_as()
}
/// Waits for the result of the job that is running. Returns its headline.
fn finished(s: &Stage) -> String {
    s.wait_for(|| job_view(s).is_some_and(|v| v.finished()) || s.host.closed.get());
    job_view(s).map_or("no job".into(), |v| v.headline())
}
fn archive(s: &Stage) -> Rc<ArchiveView> {
    s.app.view_as().expect("an archive is shown")
}
fn create_view(s: &Stage) -> Rc<CreateView> {
    s.app.view_as().expect("the view for new archives is shown")
}
fn session_path(s: &Stage) -> PathBuf {
    s.app.session.borrow().as_ref().map_or_else(PathBuf::new, |session| session.path.clone())
}
fn open(s: &Stage, path: &str) {
    s.app.open_archive(Path::new(path));
    let there =
        || s.app.view_as::<ArchiveView>().is_some() && s.app.model().is_some() && session_path(s) == Path::new(path);
    s.wait_for(|| s.app.ui.modal() || there());
    s.advance(0.3);
}
/// What screen readers are told.
fn listen(s: &Stage) -> Rc<RefCell<String>> {
    let said: Rc<RefCell<String>> = Rc::default();
    let to = said.clone();
    s.app.ui.on_message.set_with(move |text: &str| *to.borrow_mut() = text.into());
    said
}
fn text_of(s: &Stage, tag: &str) -> String {
    let Some(w) = s.find(tag) else { return String::new() };
    match (w.as_a::<Button>(), w.as_a::<TextField>()) {
        (Some(button), _) => button.text(),
        (_, Some(field)) => field.text(),
        _ => w.label(),
    }
}
fn shows(s: &Stage, tag: &str) -> bool {
    s.find(tag).is_some_and(|w| w.visible())
}
fn enabled(s: &Stage, tag: &str) -> bool {
    s.find(tag).is_some_and(|w| w.enabled())
}
fn is_on(s: &Stage, tag: &str) -> bool {
    s.find(tag).is_some_and(|w| w.checked() == Some(true))
}
fn has_focus(s: &Stage, tag: &str) -> bool {
    s.find(tag).is_some_and(|w| s.app.ui.has_focus(w.id()))
}
fn top(s: &Stage) -> Option<Rc<dyn Widget>> {
    s.app.ui.top().map(|o| o as Rc<dyn Widget>)
}
/// The entries of the menu that is open.
fn menu_items(s: &Stage) -> Vec<Item> {
    top(s).filter(|w| w.as_a::<Menu>().is_some()).map_or_else(Vec::new, |w| w.items().map(|i| w.item(i)).collect())
}
fn named(s: &Stage, name: &str) -> Option<Item> {
    menu_items(s).into_iter().find(|i| i.name == name)
}
fn item_enabled(s: &Stage, name: &str) -> bool {
    named(s, name).is_some_and(|i| i.enabled)
}
fn escape(s: &Stage) {
    s.key(key::ESCAPE);
    s.advance(0.3);
}
fn unfurl_menu(s: &Stage) {
    let r = s.rect_of("extract");
    s.click_at(point(r.right() - 12.0, r.centre().y));
    s.advance(0.2);
}
fn name_of(path: &str) -> String {
    Path::new(path).file_name().unwrap().to_string_lossy().into_owned()
}

fn command_line(r: &Report) {
    r.section("Command line");
    {
        let s = command(&["D:\\Backups\\Harbour.furl"]);
        s.wait_for(|| s.app.view_as::<ArchiveView>().is_some() && s.app.model().is_some());
        r.check(s.app.view_as::<ArchiveView>().is_some(), "an archive opens");
    }
    {
        let s = command(&["--create", "D:\\x\\a.txt", "D:\\x\\b.txt"]);
        let items = || s.app.draft_or_new().borrow().items.len();
        let named = s.app.draft_or_new().borrow().name == "x";
        r.check(
            s.app.view_as::<CreateView>().is_some() && items() == 2 && named,
            "--create fills in the New archive view",
        );
        s.app.add_paths_late(vec!["D:\\x\\c.txt".into()]);
        r.check(items() == 3, "and takes files that arrive later");
    }
    {
        let s = command(&["--extract-here", "D:\\Backups\\quick clean.furl"]);
        r.check(finished(&s).starts_with("Unfurled in"), "--extract-here extracts at once");
        s.app.view().unwrap().back();
        r.check(s.host.closed.get(), "and Done closes the window");
    }
    {
        let s = command(&["--extract", "D:\\Backups\\quick clean.furl"]);
        s.wait_for(|| s.app.model().is_some());
        s.advance(0.3);
        r.check(
            s.host.asked_for_folder.get() == 1 && finished(&s).starts_with("Unfurled in"),
            "--extract asks where, then extracts",
        );
    }
    {
        let s = command(&["--test", "D:\\Backups\\quick.furl"]);
        r.check(finished(&s) == "No problems found", "--test tests");
    }
    {
        let s = command(&["--test", "D:\\Backups\\missing.furl"]);
        s.wait_for(|| s.app.ui.modal());
        r.check(s.app.ui.modal() && !s.host.closed.get(), "a missing file is reported");
        s.key(key::ESCAPE);
        r.check(s.host.closed.get(), "and that ends it");
    }
}

/// Jobs from the right-click menu have a window of their own, which goes by itself.
fn small_window(r: &Report) {
    r.section("Small window");
    let least = |s: &Stage| s.app.small_size();
    {
        let s = command(&["--extract-here", "D:\\Backups\\quick clean.furl"]);
        let size = least(&s);
        s.resize(size);
        r.check(
            s.app.view_as::<OpeningView>().is_some() && s.app.is_small() && size.w < 500.0 && size.h < 260.0,
            "it is there from the start, and small",
        );
        r.check(!shows(&s, "settings") && !shows(&s, "maximize") && shows(&s, "close"), "with the least of buttons");
        finished(&s);
        s.advance(0.9);
        r.check(!s.host.closed.get(), "the result can be read for a moment");
        s.advance(0.3);
        r.check(s.host.closed.get(), "and after one second the window is gone");
    }
    let with = |close_after: Option<u32>, path: &str| {
        let s = stage();
        s.app.settings.borrow_mut().close_after = close_after;
        s.app.run_command_line(&["--extract-here".into(), path.into()]);
        s.resize(s.app.small_size());
        finished(&s);
        s
    };
    {
        let s = with(Some(0), "D:\\Backups\\quick clean.furl");
        s.advance(0.3);
        r.check(s.host.closed.get(), "at once, if somebody wants that");
        let s = with(Some(3), "D:\\Backups\\quick clean.furl");
        s.advance(2.8);
        let early = s.host.closed.get();
        s.advance(0.4);
        r.check(!early && s.host.closed.get(), "or later");
        let s = with(None, "D:\\Backups\\quick clean.furl");
        s.advance(60.0);
        r.check(!s.host.closed.get(), "or never");
        s.click("done");
        r.check(s.host.closed.get(), "but for the button");
    }
    {
        let s = with(Some(1), "D:\\Backups\\quick clean.furl");
        s.advance(0.3);
        s.hover_at(point(200.0, 100.0));
        s.advance(0.1);
        s.hover_at(point(210.0, 104.0));
        s.advance(5.0);
        r.check(!s.host.closed.get(), "a mouse that moves over it keeps it open");
        let s = with(Some(1), "D:\\Backups\\quick clean torn.furl");
        s.advance(5.0);
        r.check(
            !s.host.closed.get() && job_view(&s).unwrap().headline() == "Not everything was extracted",
            "what went wrong stays until somebody has seen it",
        );
        let s = with(Some(1), "D:\\Backups\\quick damaged clean.furl");
        s.advance(5.0);
        r.check(!s.host.closed.get(), "files that were left out as well");
        let before = size(JobView::SMALL.w, JobView::SMALL.h);
        let wants = least(&s);
        r.check(wants.w > before.w && wants.h > before.h + 40.0, "it grows, and shows which ones");
        s.resize(wants);
        s.advance(0.3);
        let view = job_view(&s).unwrap();
        let list = view.children().into_iter().find(|w| w.role() == Role::List && w.visible()).unwrap();
        r.check(list.rect().h >= 32.0 && !list.item(0).name.is_empty(), "in a list that everybody can read");
        r.check(view.label().contains("skipped"), "and the screen reader says so");
        let s = with(Some(1), "D:\\Backups\\quick clean.furl");
        s.advance(0.5);
        s.key(key::TAB);
        s.advance(3.0);
        r.check(!s.host.closed.get(), "it stays for somebody who uses the keyboard");
    }
    {
        let s = command(&["D:\\Backups\\Harbour.furl"]);
        s.wait_for(|| s.app.view_as::<ArchiveView>().is_some() && s.app.model().is_some());
        let view = s.app.view_as::<ArchiveView>().unwrap();
        // from one place to another whose name is shorter, by letters that take several bytes
        for to in [
            "localisation/港の歌 - 歌詞と注釈",
            "assets/audio/music",
            "localisation/港の歌 - 歌詞と注釈",
            "localisation",
        ] {
            view.browse(to, true);
            s.advance(0.1);
        }
        r.check(view.list().focus_row().is_some(), "the folder where one comes from is the one to stand on");
        view.browse("assets/audio/effects", true);
        s.advance(0.3);
        let (list, before) = (view.list().rect(), view.list().selected_count());
        s.press_at(point(list.x + 700.0, view.list().row_rect(2).centre().y));
        s.hover_at(point(list.x + 400.0, list.bottom() + 25.0));
        s.advance(1.5);
        let (scrolled, many) = (view.list().scroll_offset(), view.list().selected_count());
        s.app.ui.mouse_up(&MouseEvent::default());
        r.check(
            before == 0 && scrolled > 0.0 && many > 10,
            "a rubber band beyond the edge scrolls and goes on selecting",
        );
    }
    {
        // a rubber band that begins before the archive has been read
        let s = command(&["D:\\Backups\\huge.furl"]);
        for _ in 0..400 {
            if s.app.view_as::<ArchiveView>().is_some() {
                break;
            }
            s.advance(0.02);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        s.app.ui.layout_now();
        let early = s.app.model().is_none();
        let list = s.app.view_as::<ArchiveView>().unwrap().list().rect();
        s.press_at(point(list.x + 500.0, list.y + 40.0));
        s.hover_at(point(list.x + 460.0, list.y + 60.0));
        s.wait_for(|| s.app.model().is_some());
        s.advance(0.1);
        s.hover_at(point(list.x + 450.0, list.y + 70.0));
        r.check(early && s.app.model().is_some(), "a rubber band from before the list was there");
    }
    {
        // "Furl into an archive..." asks for more, and that must not be lost
        let start = |name: &str| {
            let s = command(&["--create", "S:\\x\\Harbour"]);
            {
                let draft = s.app.draft_or_new();
                let mut draft = draft.borrow_mut();
                (draft.folder, draft.name, draft.name_typed) = (std::env::temp_dir(), name.into(), true);
            }
            create_view(&s).create();
            s.advance(0.2);
            s
        };
        let is_back = |s: &Stage, name: &str| {
            s.app.view_as::<CreateView>().is_some()
                && s.app.draft_or_new().borrow().name == name
                && !s.host.closed.get()
        };
        let s = start("quick full");
        r.check(finished(&s) == "The archive was not created", "an archive that does not fit");
        s.click("done");
        r.check(is_back(&s, "quick full"), "leads back to the form");
        let s = start("Harbour clean");
        s.click("cancel");
        s.wait_for(|| !s.app.working());
        r.check(is_back(&s, "Harbour clean"), "cancelling does, too");
        let s = start("quick clean taken");
        finished(&s);
        let summary = job_view(&s).unwrap().summary();
        r.check(summary.ends_with("it is called quick clean taken (2).furl"), "another file keeps its name");
        let recent = s.app.settings.borrow().recent[0].path.clone();
        r.check(recent.ends_with("quick clean taken (2).furl"), "and the archive is found under its own");
        r.check(!s.app.add_paths_late(vec!["S:\\x\\late.txt".into()]), "files that come too late are not taken");
    }
    {
        let s = command(&["--extract-here", "D:\\Backups\\locked.furl"]);
        let before = least(&s);
        s.wait_for(|| s.app.ui.modal());
        let asked = least(&s);
        s.resize(asked);
        s.advance(0.3);
        let card = top(&s).unwrap().rect();
        r.check(asked.h > before.h && card.w <= asked.w && enabled(&s, "password"), "it grows for the password");
        s.type_in("furl");
        s.key(key::ENTER);
        s.wait_for(|| job_view(&s).is_some());
        s.advance(0.3);
        r.check(least(&s) == before, "and shrinks again");
        s.app.cancel_job();
        s.wait_for(|| s.host.closed.get());
        r.check(s.host.closed.get(), "a cancelled job closes it");
        let s = command(&["--extract-here", "D:\\Backups\\locked.furl"]);
        s.wait_for(|| s.app.ui.modal());
        escape(&s);
        r.check(s.host.closed.get(), "without the password there is nothing to do");
        let s = command(&["--test", "D:\\Backups\\huge.furl"]);
        s.click("cancel");
        r.check(s.host.closed.get(), "it can be cancelled while the archive is still being opened");
    }
    {
        // More of the same selection arrive one by one.
        let folder = std::env::temp_dir().join(format!("furl-selftest-{}", std::process::id()));
        _ = std::fs::create_dir_all(&folder);
        std::fs::write(folder.join("quick clean.furl"), "x").unwrap();
        let path = |name: &str| folder.join(name).display().to_string();
        let s = command(&["--create-here", &path("quick clean.txt")]);
        let calls = Rc::new(Cell::new(0));
        let counted = calls.clone();
        s.app.on_gathered.set(move || counted.set(counted.get() + 1));
        s.advance(0.2);
        r.check(s.app.view_as::<OpeningView>().is_some() && !s.app.working(), "packing waits for the whole selection");
        s.app.add_paths_late(vec![path("b.txt").into()]);
        s.advance(0.8);
        let waited = !s.app.working() && calls.get() == 0; // longer, as there are several
        s.advance(0.4);
        let work = s.app.last_work.borrow().clone();
        r.check(
            waited && s.app.working() && calls.get() == 1 && work.inputs.len() == 2,
            "then begins by itself, without a question",
        );
        let own = folder.file_name().unwrap().to_string_lossy().into_owned();
        r.check(
            work.archive == folder.join(format!("{own}.furl")) && work.options.format == Some(Format::Furl),
            "with the name of the folder that they are in",
        );
        s.app.cancel_job();
        s.wait_for(|| s.host.closed.get());
        let s = command(&["--create-here", &path("quick clean.txt")]);
        {
            let mut settings = s.app.settings.borrow_mut();
            (settings.beside, settings.folder) = (false, "D:\\Backups".into());
        }
        s.advance(0.6);
        let work = s.app.last_work.borrow().clone();
        r.check(
            work.archive == folder.join("quick clean (2).furl"),
            "one file has its own, and nothing that is there already is replaced",
        );
        r.check(!s.app.settings.borrow().beside, "here is here, also if other new archives go somewhere else");
        r.check(finished(&s).starts_with("Furled in"), "and is packed");
        s.advance(1.3);
        r.check(s.host.closed.get(), "after which the window goes");
        _ = std::fs::remove_file(folder.join("quick clean.furl"));
        _ = std::fs::remove_dir(&folder);
    }
}

/// Choosing what kind of archive to create.
/// Archives that unpack themselves: the window that they show, how they are made, and what the app does with them.
fn self_extracting(r: &Report) {
    r.section("Self-extracting archives");
    let folder = std::env::temp_dir().join(format!("furl-selftest-self-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let start = |name: &str, wishes: Wishes| {
        let s = stage();
        s.app.unpack_itself(&folder.join(name), wishes);
        s.wait_for(|| s.app.view_as::<UnfurlView>().is_some() || s.app.ui.modal() || s.app.working());
        s.resize(s.app.small_size());
        s.advance(0.1);
        s
    };
    let page = |s: &Stage| s.app.view_as::<UnfurlView>();
    {
        let s = start("quick clean.furl.exe", Wishes::default());
        let label = page(&s).unwrap().label();
        r.check(
            label.starts_with("quick clean. ") && label.contains(" files, ") && label.contains("Nightly build"),
            "it says what is in it, with the comment",
        );
        let suggested = folder.join("quick clean");
        r.check(text_of(&s, "folder") == suggested.display().to_string(), "and suggests a folder beside itself");
        r.check(has_focus(&s, "unfurl") && !shows(&s, "open-after"), "Enter is enough");
        let size = s.app.small_size();
        r.check(size.w < 500.0 && size.h > 260.0 && size.h < 400.0, "in a small window");
        r.check(!shows(&s, "settings") && !shows(&s, "back") && s.app.settings.borrow().recent.is_empty(), "alone");
        s.key(key::ENTER);
        r.check(finished(&s).starts_with("Unfurled in"), "it unpacks");
        r.check(s.app.last_work.borrow().destination == suggested && s.app.went_well(), "into that folder");
        r.check(s.app.small_size() == size, "the window does not jump");
        s.advance(60.0);
        r.check(!s.host.closed.get() && shows(&s, "show"), "and stays, for whoever wants to know where it is");
        s.click("done");
        r.check(s.host.closed.get() && s.app.settings.borrow().recent.is_empty(), "until it is closed");
    }
    {
        let s = start("clean.exe", Wishes::default());
        s.find("folder").unwrap().as_a::<TextField>().unwrap().set_text("somewhere");
        s.click("unfurl");
        r.check(!s.app.working() && has_focus(&s, "folder"), "a folder that is none is pointed at");
        s.click("browse");
        r.check(
            s.host.asked_for_folder.get() == 1 && text_of(&s, "folder") == "D:\\Backups",
            "another one can be chosen",
        );
        s.click("unfurl");
        s.advance(0.3);
        r.check(s.app.working() && s.app.last_work.borrow().destination == Path::new("D:\\Backups"), "and is used");
        s.click("cancel");
        s.wait_for(|| page(&s).is_some());
        r.check(page(&s).is_some() && !s.host.closed.get(), "after cancelling one can choose again");
        r.check(text_of(&s, "folder") == "D:\\Backups", "from where one was");
        s.click("cancel");
        r.check(s.host.closed.get() && !s.app.went_well(), "or give up");
    }
    {
        let s = start("quick clean torn.furl.exe", Wishes::default());
        s.click("unfurl");
        let headline = finished(&s);
        r.check(headline == "Not everything was extracted" && !s.app.went_well(), "damage is told");
        s.click("back");
        r.check(page(&s).is_some(), "with a way back");
    }
    {
        let wishes = Wishes { folder: Some("D:\\x".into()), at_once: true, ..Default::default() };
        let s = start("quick.furl.exe", wishes);
        s.advance(0.1);
        r.check(s.app.working() && s.app.last_work.borrow().destination == Path::new("D:\\x"), "-y begins at once");
        s.wait_for(|| job_view(&s).is_some_and(|v| v.finished()) || s.app.ui.modal());
        r.check(!s.app.ui.modal(), "asks nothing");
        // three files are said to be left out
        r.check(!s.app.went_well() && !s.host.closed.get(), "but does not hide what was left out");
        let wishes = Wishes { at_once: true, ..Default::default() };
        let s = start("quick clean.furl.exe", wishes);
        finished(&s);
        s.advance(0.5);
        r.check(s.host.closed.get() && s.app.went_well(), "and goes when all is done");
    }
    {
        let s = start("locked.furl.exe", Wishes::default());
        r.check(s.app.ui.modal() && page(&s).is_none(), "a password comes first");
        let field = |s: &Stage| s.app.ui.focused().unwrap();
        field(&s).as_a::<TextField>().unwrap().set_text("furl");
        s.click("ok");
        s.wait_for(|| page(&s).is_some());
        r.check(page(&s).is_some(), "then it goes on");
        let s = start("locked.furl.exe", Wishes { password: "furl".into(), ..Default::default() });
        r.check(page(&s).is_some() && !s.app.ui.modal(), "unless it stands on the command line");
        let s = start("locked.furl.exe", Wishes::default());
        s.key(key::ESCAPE);
        r.check(s.host.closed.get(), "without one there is nothing to do");
    }
    {
        // what is opened afterwards
        let to = folder.join("to");
        let file = to.join("bin/harbour.exe");
        let run = |tick: bool, prepare: &dyn Fn(u64, u64)| {
            let s = start("quick clean opens.furl.exe", Wishes { folder: Some(to.clone()), ..Default::default() });
            let shown = shows(&s, "open-after") && is_on(&s, "open-after");
            let label = s.find("open-after").unwrap().label();
            let model = s.app.model().unwrap();
            let entry = model.archive().unwrap().entries().iter().find(|e| e.path == "bin/harbour.exe").unwrap();
            prepare(entry.size, entry.modified);
            if !tick {
                s.click("open-after");
            }
            s.click("unfurl");
            finished(&s);
            s.advance(0.1);
            (shown && label == "Open harbour.exe afterwards", s.host.opened.borrow().clone(), s.host.closed.get())
        };
        let unpacked = |size: u64, modified: u64| {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let f = std::fs::File::create(&file).unwrap();
            f.set_len(size).unwrap();
            f.set_modified(std::time::UNIX_EPOCH + filetime(modified)).unwrap();
        };
        r.check(run(true, &unpacked) == (true, file.clone(), true), "it is shown, opened, and the window goes");
        r.check(run(false, &unpacked) == (true, PathBuf::new(), false), "but not if somebody does not want that");
        let another = |size: u64, modified: u64| unpacked(size, modified - 20_000_000);
        r.check(run(true, &another) == (true, PathBuf::new(), false), "nor something else that was there before");
        run(false, &unpacked);
        let wishes = Wishes { folder: Some(to.clone()), at_once: true, ..Default::default() };
        let s = start("quick clean opens.furl.exe", wishes);
        finished(&s);
        s.advance(0.5);
        let opened = s.host.opened.borrow().clone();
        r.check(opened == PathBuf::new() && s.host.closed.get(), "-y opens nothing, as nobody has been asked");
    }
    {
        // making them
        let project = folder.join("Project");
        std::fs::create_dir_all(project.join("bin")).unwrap();
        std::fs::write(project.join("bin/setup.exe"), "x").unwrap();
        let s = stage();
        s.app.show_create(vec![project.clone()]);
        s.app.draft_or_new().borrow_mut().folder = folder.clone();
        s.advance(0.2);
        r.check(!shows(&s, "open-after") && !shows(&s, "find"), "other kinds have nothing to open");
        s.focus("format");
        s.key(key::ENTER);
        s.advance(0.2);
        r.check(menu_items(&s).iter().any(|i| i.name.starts_with("Self-extracting")), "the menu has the kind");
        create_view(&s).form().choose(Format::SelfExtracting);
        s.app.ui.close_menus();
        s.advance(0.3);
        let draft = s.app.draft_or_new();
        r.check(
            text_of(&s, "format") == ".furl.exe" && draft.borrow().target() == folder.join("Project.furl.exe"),
            "its name ends in .furl.exe",
        );
        r.check(shows(&s, "open-after") && shows(&s, "find") && enabled(&s, "protect"), "and there is more to choose");
        s.host.picks.set(true);
        *s.host.pick.borrow_mut() = "..\\other.exe".into();
        s.click("find");
        r.check(text_of(&s, "open-after").is_empty(), "nothing that is not in there");
        *s.host.pick.borrow_mut() = "bin\\setup.exe".into();
        s.click("find");
        r.check(text_of(&s, "open-after") == "Project/bin/setup.exe", "a file of it is found");
        s.find("open-after").unwrap().as_a::<TextField>().unwrap().set_text("nothing.exe");
        draft.borrow_mut().open_after = "nothing.exe".into();
        create_view(&s).create();
        r.check(!s.app.working() && has_focus(&s, "open-after"), "a typed one has to be there");
        s.find("name").unwrap().as_a::<TextField>().unwrap().set_text("Setup 2.exe");
        draft.borrow_mut().name = "Setup 2.exe".into();
        r.check(
            draft.borrow().target() == folder.join("Setup 2.exe") && draft.borrow().unpacks_itself(),
            "a whole name that somebody types stays as it is",
        );
        draft.borrow_mut().open_after = "project\\BIN\\setup.exe".into();
        create_view(&s).create();
        s.advance(0.1);
        let work = s.app.last_work.borrow().clone();
        r.check(
            s.app.working()
                && work.options.format == Some(Format::SelfExtracting)
                && work.options.open_after == "project\\BIN\\setup.exe",
            "and it goes to the engine",
        );
        r.check(s.app.settings.borrow().format == Format::Furl, "but the next archive is an ordinary one again");
        s.app.cancel_job();
        s.wait_for(|| !s.app.working());
    }
    {
        // and what the app does with them
        let s = stage();
        s.app.show_home();
        for name in ["Harbour.furl.exe", "Harbour.exe"] {
            s.app.show_home();
            s.app.drop_files(vec![Path::new("D:\\Backups").join(name)]);
            s.wait_for(|| s.app.model().is_some());
            let format = s.app.model().map(|m| m.info().format);
            r.check(
                format == Some(Format::SelfExtracting),
                format!("{name} opens like any archive when it is dropped"),
            );
        }
        s.app.show_home();
        s.app.drop_files(vec!["D:\\Backups\\program.exe".into()]);
        s.advance(0.3);
        r.check(s.app.view_as::<CreateView>().is_some(), "any other program goes into a new one");
    }
    _ = std::fs::remove_dir_all(&folder);
}
/// Since 1970.
fn filetime(t: u64) -> std::time::Duration {
    const BETWEEN: u64 = 116_444_736_000_000_000;
    std::time::Duration::from_nanos((t - BETWEEN) * 100)
}

fn formats(r: &Report) {
    r.section("Kinds of new archives");
    let temp = std::env::temp_dir();
    let s = stage();
    let begin = || {
        s.app.show_create(Vec::new());
        create_view(&s).add_ready("D:\\x\\Harbour", true, Default::default());
        s.app.draft_or_new().borrow_mut().folder = temp.clone();
        s.advance(0.3);
    };
    let draft = || s.app.draft_or_new().borrow().clone();
    let kind = || draft().kind().format;
    let target = || create_view(&s).form().target().file_name().unwrap().to_string_lossy().into_owned();
    let pick = |letter: &str| {
        s.focus("format");
        s.key(key::SPACE);
        s.type_in(letter);
        s.key(key::ENTER);
        s.advance(0.3);
    };
    let retype = |name: &str| {
        s.focus("name");
        s.key_with(key::of('A'), Mods::CTRL);
        s.type_in(name);
        s.advance(0.1);
    };
    let remembered = || s.app.settings.borrow().format;

    begin();
    r.check(
        text_of(&s, "format") == ".furl" && text_of(&s, "name") == "Harbour" && target() == "Harbour.furl",
        "a new archive is one of Furl's own until told otherwise",
    );
    s.focus("name");
    s.key(key::TAB);
    let label = || s.find("format").unwrap().label();
    r.check(
        has_focus(&s, "format") && label() == "Format: Furl",
        "Tab goes from the name to the kind, which has a name for screen readers",
    );
    s.key(key::DOWN);
    r.check(
        menu_items(&s).len() == CREATABLE_FORMATS.len()
            && top(&s).unwrap().focused_item() == Some(0)
            && named(&s, "ZIP, Opens everywhere without any program").is_some(),
        "the arrow key opens a menu that starts on the current one and explains each",
    );
    s.key(key::ESCAPE);
    r.check(!s.app.ui.modal() && kind() == Format::Furl && has_focus(&s, "format"), "Escape changes nothing");
    s.key(key::DOWN);
    s.key(key::DOWN);
    s.key(key::DOWN);
    s.key(key::ENTER);
    r.check(
        kind() == Format::Zip
            && text_of(&s, "format") == ".zip"
            && target() == "Harbour.zip"
            && label() == "Format: ZIP"
            && has_focus(&s, "format"),
        "choosing one changes the extension",
    );
    r.check(remembered() == Format::Zip, "and is remembered");
    s.click("format");
    s.advance(0.3);
    let seven = named(&s, "7z, For people who use 7-Zip");
    if r.check(seven.is_some(), "a click opens the menu as well") {
        s.click_at(seven.unwrap().rect.centre());
    }
    r.check(kind() == Format::SevenZip && !s.app.ui.modal(), "and another one chooses");

    // Passwords
    pick("t");
    r.check(
        !enabled(&s, "protect")
            && s.find("protect").unwrap().label()
                == "Protect with a password. Not with TAR.GZ, only with Furl, ZIP and 7z",
        "a kind without passwords says so",
    );
    s.click("protect");
    s.advance(0.2);
    r.check(!is_on(&s, "protect") && !draft().protect, "and cannot be protected");
    pick("z");
    s.click("protect");
    s.advance(0.3);
    let secret = || {
        s.type_in("Slack water");
        s.key(key::TAB);
        s.type_in("Slack water");
    };
    secret();
    r.check(
        shows(&s, "strength") && text_of(&s, "strength") == "Strong. File names stay readable.",
        "a ZIP archive can be, but shows its names",
    );
    pick("f");
    r.check(text_of(&s, "strength") == "Strong. File names are encrypted too.", "unlike Furl's own");
    pick("t");
    r.check(
        !shows(&s, "password") && !is_on(&s, "protect") && draft().password == "Slack water",
        "going on to one without passwords puts the password away",
    );
    pick("7");
    r.check(enabled(&s, "protect"), "7z archives can be protected, too");
    if is_on(&s, "protect") {
        s.click("protect");
        s.advance(0.3);
    }
    s.app.draft_or_new().borrow_mut().folder = temp.clone();
    retype("quick clean");
    create_view(&s).create();
    let work = s.app.last_work.borrow().clone();
    r.check(
        s.app.working()
            && work.options.format == Some(Format::SevenZip)
            && work.options.password.is_empty()
            && work.archive.ends_with("quick clean.7z"),
        "the archive is created as what was chosen, and without it",
    );
    r.check(finished(&s).starts_with("Furled in"), "which works");
    s.click("open");
    s.wait_for(|| s.app.model().is_some());
    s.advance(0.3);
    r.check(s.app.model().unwrap().info().format == Format::SevenZip, "and opens as that");

    s.app.show_home();
    begin();
    r.check(kind() == Format::SevenZip && target() == "Harbour.7z", "the next one starts with the same kind");
    pick("z");
    s.click("protect");
    s.advance(0.3);
    secret();
    retype("quick clean secret");
    create_view(&s).create();
    let protected = s.app.working() && s.app.last_work.borrow().options.password == "Slack water";
    r.check(protected && finished(&s).starts_with("Furled in"), "a ZIP archive gets its password");
    s.click("open");
    s.wait_for(|| s.app.ui.modal());
    r.check(s.find("password").is_some(), "and asks for it");
    s.key(key::ESCAPE);

    // Without compression
    s.app.show_home();
    begin();
    s.focus("format");
    s.key(key::SPACE);
    s.key(key::END);
    s.key(key::ENTER);
    s.advance(0.2);
    let level = draft().level;
    let cards = s.rect_of("level");
    let first = point(cards.x + 60.0, cards.y + 20.0);
    s.click_at(first);
    s.find("level").unwrap().invoke_item(2);
    r.check(
        kind() == Format::Tar
            && !enabled(&s, "level")
            && draft().level == level
            && s.find("level").unwrap().tooltip() == "TAR does not compress",
        "TAR has no levels to choose from",
    );
    pick("f");
    s.click_at(first);
    r.check(enabled(&s, "level") && draft().level == Level::Fast, "the others do");

    // Extensions that are typed
    retype("Harbour 2.tar.gz");
    r.check(
        kind() == Format::TarGz
            && target() == "Harbour 2.tar.gz"
            && text_of(&s, "format") == "TAR.GZ"
            && remembered() == Format::Furl,
        "a typed extension chooses the kind and is not put there twice",
    );
    (0..3).for_each(|_| _ = s.key(key::BACK));
    r.check(kind() == Format::Tar && target() == "Harbour 2.tar", "for as long as it is there");
    (0..4).for_each(|_| _ = s.key(key::BACK));
    r.check(
        kind() == Format::Furl && target() == "Harbour 2.furl" && text_of(&s, "format") == ".furl",
        "then the choice from the menu counts again",
    );
    retype("Tools.jar");
    r.check(kind() == Format::Zip && target() == "Tools.jar", "other extensions of a kind are left as they are");
    pick("7");
    r.check(
        kind() == Format::SevenZip && text_of(&s, "name") == "Tools" && target() == "Tools.7z",
        "the menu takes a typed extension away again",
    );
    retype("old.rar");
    r.check(kind() == Format::SevenZip && target() == "old.rar.7z", "what cannot be created is part of the name");

    // Suggestions
    let suggested = |path: &str, folder: bool| {
        s.app.show_home();
        s.app.show_create(Vec::new());
        create_view(&s).add_ready(path, folder, Default::default());
        target()
    };
    r.check(
        suggested("D:\\x\\photos.tar.gz", false) == "photos.7z"
            && suggested("D:\\x\\Site.zip", true) == "Site.7z"
            && suggested("D:\\x\\Letter.txt", false) == "Letter.7z"
            && suggested("D:\\x\\v1.2", true) == "v1.2.7z",
        "a suggested name never chooses the kind",
    );

    // A file with that name is there already.
    let folder = temp.join(format!("furl-selftest-{}", std::process::id()));
    _ = std::fs::create_dir(&folder);
    let there = ["quick clean.tar.gz", "quick clean (2).tar.gz", "quick clean.jar"];
    there.iter().for_each(|name| std::fs::write(folder.join(name), "x").unwrap());
    let keep_both = |name: &str| {
        s.app.show_home();
        begin();
        retype(name);
        s.app.draft_or_new().borrow_mut().folder = folder.clone();
        create_view(&s).create();
        s.advance(0.3);
        s.key(key::ENTER);
        let file = s.app.last_work.borrow().archive.file_name().unwrap().to_string_lossy().into_owned();
        finished(&s);
        file
    };
    r.check(
        keep_both("quick clean.tar.gz") == "quick clean (3).tar.gz"
            && keep_both("quick clean.jar") == "quick clean (2).jar",
        "keeping both puts the number before all of the extension",
    );
    there.iter().for_each(|name| _ = std::fs::remove_file(folder.join(name)));
    _ = std::fs::remove_dir(&folder);
    s.app.show_home();
}

/// Archives that keep what was in them before.
fn versions(r: &Report) {
    r.section("Versions");
    let s = stage();
    let said = listen(&s);
    let facts = || s.app.view().unwrap().value();
    let info = || s.app.model().map_or_else(Default::default, |m| m.info().clone());
    let list = || s.find("version-list").expect("the list of versions");
    let row = |i: usize| list().as_a::<VersionList>().unwrap().row_label(i);
    let count = || list().as_a::<VersionList>().unwrap().count();
    let selected = || (0..count()).filter(|&i| list().as_a::<VersionList>().unwrap().selected(i)).count();
    let sheet = || {
        s.click("versions");
        s.advance(0.3);
    };
    // until this one is on screen, and nothing goes on any more
    let settle = |version: u32| {
        let attached = || s.app.model().is_some_and(|m| m.archive().is_some());
        s.wait_for(|| !s.app.working() && attached() && info().version == version);
        s.advance(0.4);
    };

    open(&s, "D:\\Backups\\Harbour.zip");
    r.check(!shows(&s, "versions"), "archives of other kinds have none");
    open(&s, "D:\\Backups\\Harbour.furl");
    sheet();
    r.check(
        shows(&s, "versions-sheet") && s.app.ui.find("version-list").is_none() && enabled(&s, "new-version"),
        "an archive without versions offers to begin with them",
    );
    escape(&s);
    let path = "D:\\Backups\\quick clean versions.furl";
    open(&s, path);
    r.check(facts().contains(", 14 versions packed to "), "one that keeps them says how many");
    s.focus("versions");
    s.key(key::SPACE);
    s.advance(0.3);
    r.check(
        count() == 14 && has_focus(&s, "version-list") && row(0).starts_with("Version 14, on screen, "),
        "the list starts with the latest one, which is on screen",
    );
    r.check(
        row(5).contains(", 2 could not be read") && row(10).contains("Before the move") && row(2).contains("nothing"),
        "and says what is special about a version",
    );
    r.check(enabled(&s, "open-version") && enabled(&s, "delete-versions"), "one of them can be opened and deleted");

    // Looking into one
    (0..4).for_each(|_| _ = s.key(key::DOWN));
    s.key(key::ENTER);
    settle(10);
    r.check(
        !s.app.ui.modal() && facts().starts_with("Version 10 from ") && info().files < 2615,
        "Enter opens it, and the page says which one it is",
    );
    let why = "Only the latest version can be changed";
    let notes = || vec![PathBuf::from("D:\\x\\a.txt")];
    said.borrow_mut().clear();
    r.check(
        !enabled(&s, "add")
            && s.find("add").unwrap().tooltip() == why
            && !s.app.drag_over(notes())
            && *said.borrow() == why,
        "nothing can be added to it",
    );
    s.app.add_to_archive(notes(), None);
    s.app.delete_from_archive(vec!["docs".into()]);
    r.check(!s.app.working(), "nor deleted in there, also not in another way");
    s.app.extract_into(Vec::new(), String::new(), "D:\\x".into(), "it".into());
    r.check(finished(&s).starts_with("Unfurled in"), "but it can be extracted");
    s.click("done");
    s.advance(0.4);
    r.check(facts().starts_with("Version 10 from "), "and is still there afterwards");
    sheet();
    r.check(row(4).starts_with("Version 10, on screen, ") && list().item(4).selected, "the list starts there now");
    escape(&s);
    escape(&s);
    settle(14);
    r.check(info().version == 14 && facts().contains("14 versions"), "Escape goes back to the latest one");
    escape(&s);
    r.check(s.app.view_as::<HomeView>().is_some(), "and then to the start page");

    // Extracting without looking
    open(&s, path);
    sheet();
    s.key(key::DOWN);
    s.click("extract-version");
    settle(13);
    let asked = s.host.asked_for_folder.get() == 1;
    r.check(asked && finished(&s).starts_with("Unfurled in"), "a version can be extracted from the list");
    s.click("done");
    s.app.show_version(Some(77));
    s.wait_for(|| s.app.ui.modal());
    r.check(info().version == 13, "one that is not there leaves the page as it is");
    escape(&s);
    s.app.show_version(None);
    settle(14);

    // Deleting
    sheet();
    s.key_with(key::of('A'), Mods::CTRL);
    r.check(
        selected() == 14
            && !enabled(&s, "delete-versions")
            && !enabled(&s, "open-version")
            && s.find("delete-versions").unwrap().tooltip() == ONE_STAYS,
        "not all of them can go",
    );
    s.key(key::DELETE);
    r.check(s.app.ui.find("yes").is_none(), "also not with the keyboard");
    s.key(key::HOME);
    s.key(key::DOWN);
    s.key_with(key::DOWN, Mods::SHIFT);
    r.check(selected() == 2 && !enabled(&s, "extract-version"), "several can be selected");
    s.key(key::DELETE);
    s.advance(0.3);
    let asked = top(&s).unwrap().label();
    s.click("cancel");
    s.advance(0.3);
    r.check(asked == "Delete 2 versions?" && info().versions.len() == 14, "the question can be answered with no");
    sheet();
    s.key(key::DOWN);
    s.key_with(key::DOWN, Mods::SHIFT);
    s.key(key::DELETE);
    s.click("yes");
    let work = s.app.last_work.borrow().clone();
    let numbers: BTreeSet<u32> = work.versions.iter().copied().collect();
    r.check(
        s.app.working()
            && work.kind == JobKind::Forget
            && numbers == BTreeSet::from([12, 13])
            && !enabled(&s, "versions"),
        "or with yes",
    );
    settle(14);
    r.check(
        info().versions.len() == 12 && info().version == 14 && *said.borrow() == "Deleted 2 versions",
        "then these two are gone, and the others are still there",
    );
    s.app.show_version(Some(11));
    settle(11);
    s.app.forget_versions(vec![10]);
    settle(11);
    r.check(info().version == 11 && info().versions.len() == 11, "deleting another one leaves the page where it is");
    s.app.forget_versions(vec![11]);
    settle(14);
    r.check(
        info().version == 14 && *said.borrow() == "Deleted version 11",
        "when the one on screen goes, the latest takes its place",
    );

    // Another one
    s.app.settings.borrow_mut().remember_sources(Path::new(path), vec!["S:\\x\\Harbour".into()]);
    sheet();
    s.click("new-version");
    s.advance(0.4);
    let form = || create_view(&s);
    r.check(
        form().label() == "New version" && !enabled(&s, "name") && !enabled(&s, "folder") && !shows(&s, "protect"),
        "a new version has the name and the place of its archive",
    );
    let items = s.app.draft_or_new().borrow().items.iter().map(|i| i.path.clone()).collect::<Vec<_>>();
    r.check(items == [PathBuf::from("S:\\x\\Harbour")], "what goes in is what went in the last time");
    escape(&s);
    settle(14);
    r.check(s.app.view_as::<ArchiveView>().is_some() && s.app.draft.borrow().is_none(), "Escape leaves it at that");
    s.app.new_version();
    s.advance(0.3);
    form().create();
    let kind = s.app.last_work.borrow().kind;
    s.app.cancel_job();
    s.wait_for(|| !s.app.working());
    s.advance(0.3);
    r.check(
        kind == JobKind::Snapshot
            && *said.borrow() == "Cancelled. The archive is as it was."
            && form().label() == "New version",
        "cancelling brings the form back",
    );
    form().create();
    let summary = {
        let headline = finished(&s);
        r.check(headline.starts_with("Furled in"), "it is added");
        job_view(&s).unwrap().summary()
    };
    r.check(
        summary == "Version 15. 882 KB were new or had changed and take up 3.1 KB",
        "and the result says what it took",
    );
    s.click("done");
    settle(15);
    r.check(info().version == 15 && facts().contains("11 versions"), "the archive is back on screen with it");
    s.app.add_to_archive(notes(), None);
    settle(16);
    r.check(info().version == 16, "adding a file makes a version as well");
    s.focus("files");
    s.key(key::DOWN);
    s.key(key::DELETE);
    let note = top(&s).unwrap().value();
    r.check(note.contains("Earlier versions keep"), "nobody has to be afraid of deleting one");
    escape(&s);

    // From the start
    let temp = std::env::temp_dir().join(format!("furl-selftest-versions-{}", std::process::id()));
    std::fs::create_dir_all(&temp).unwrap();
    let begin = |name: &str| {
        s.app.show_home();
        s.app.show_create(Vec::new());
        create_view(&s).add_ready("D:\\x\\Harbour", true, Default::default());
        let draft = s.app.draft_or_new();
        {
            let mut d = draft.borrow_mut();
            (d.folder, d.folder_typed, d.name, d.name_typed) = (temp.clone(), true, name.into(), true);
        }
        s.advance(0.3);
    };
    let pick = |letter: &str| {
        s.focus("format");
        s.key(key::SPACE);
        s.type_in(letter);
        s.key(key::ENTER);
        s.advance(0.3);
    };
    begin("quick clean new");
    r.check(
        enabled(&s, "keep-versions") && !is_on(&s, "keep-versions"),
        "a new archive keeps none unless it is told to",
    );
    s.click("keep-versions");
    s.advance(0.3);
    pick("z");
    r.check(
        !enabled(&s, "keep-versions")
            && !is_on(&s, "keep-versions")
            && s.find("keep-versions").unwrap().label() == "Keep versions. Not with ZIP, only with Furl",
        "other kinds say that they cannot",
    );
    pick("f");
    r.check(is_on(&s, "keep-versions"), "and going back to Furl brings the choice back");
    s.click("protect");
    s.advance(0.3);
    s.type_in("Slack water");
    s.key(key::TAB);
    s.type_in("Slack water");
    create_view(&s).create();
    let kind = s.app.last_work.borrow().kind;
    r.check(kind == JobKind::Snapshot && finished(&s).starts_with("Furled in"), "the first version is made");
    r.check(job_view(&s).unwrap().summary().contains(" became "), "and told like any new archive");
    let new = temp.join("quick clean new.furl");
    let sources = s.app.settings.borrow().sources_of(&new).map(<[_]>::to_vec);
    r.check(sources == Some(vec!["D:\\x\\Harbour".into()]), "what went in is remembered for the next one");
    s.click("open");
    s.wait_for(|| s.app.ui.modal());
    s.type_in("Slack water");
    s.click("ok");
    settle(1);
    r.check(info().versions.len() == 1 && facts().contains(", 1 version packed to "), "it opens with its password");
    s.app.new_version();
    s.advance(0.3);
    create_view(&s).create();
    let secret = s.app.last_work.borrow().options.password.clone();
    r.check(secret == "Slack water" && finished(&s).starts_with("Furled in"), "which the next version gets by itself");
    s.click("open");
    settle(2);
    r.check(info().version == 2 && !s.app.ui.modal(), "and nobody is asked for it again");

    // There is an archive with that name.
    let there = |name: &str| std::fs::write(temp.join(name), "x").unwrap();
    let question = |name: &str, wanted: bool| {
        there(&format!("{name}.furl"));
        begin(name);
        if wanted {
            s.click("keep-versions");
        }
        create_view(&s).create();
        s.advance(0.3);
        top(&s).unwrap()
    };
    let buttons = |w: &Rc<dyn Widget>| -> Vec<String> {
        let of = |w: &Rc<dyn Widget>| w.as_a::<Button>().filter(|b| b.visible()).map(|b| b.text());
        w.children().iter().filter_map(of).collect()
    };
    let all = buttons(&question("quick clean old versions", false));
    r.check(all == ["Add version", "Keep both", "Replace", "Cancel"], "one with versions can get another one");
    s.click("add-version");
    let work = s.app.last_work.borrow().clone();
    r.check(
        work.kind == JobKind::Snapshot && work.archive == temp.join("quick clean old versions.furl"),
        "which is the first choice",
    );
    r.check(finished(&s).starts_with("Furled in"), "and works");
    let all = buttons(&question("quick clean old versions", true));
    r.check(all == ["Add version", "Keep both", "Cancel"], "whoever wants versions is not offered to replace them");
    escape(&s);
    let all = buttons(&question("quick clean plain", true));
    r.check(all[0] == "Add version", "an archive without versions can begin with them");
    escape(&s);
    let all = buttons(&question("broken", true));
    r.check(all == ["Keep both", "Cancel"], "what is no archive cannot");
    escape(&s);
    s.app.show_home();
    _ = std::fs::remove_dir_all(&temp);
}

/// Archives that others have made.
fn other_archives(r: &Report) {
    r.section("Archives of other kinds");
    let s = stage();
    let said = listen(&s);
    let facts = || s.app.view().unwrap().value();
    let tooltip = |tag: &str| s.find(tag).unwrap().tooltip();
    let selected = || archive(&s).list().selected_count();
    let notes = || vec![PathBuf::from("D:\\x\\a.txt")];

    open(&s, "D:\\Backups\\Harbour.furl");
    r.check(facts().starts_with("2,615 files, "), "the header does not mention what is normal");
    open(&s, "D:\\Backups\\Harbour.zip");
    r.check(
        facts().starts_with("ZIP: 2,615 files, ") && enabled(&s, "add") && tooltip("add").is_empty(),
        "but says what kind another one is, which can be changed all the same",
    );
    open(&s, "D:\\Backups\\Harbour.tar.gz");
    unfurl_menu(&s);
    r.check(
        item_enabled(&s, "Unfurl to...")
            && item_enabled(&s, "Unfurl here")
            && item_enabled(&s, "Unfurl to \"Harbour\\\""),
        "it can be unfurled, and the folder for that loses both extensions",
    );
    escape(&s);
    s.focus("files");
    s.key(key::DOWN);
    unfurl_menu(&s);
    let one = item_enabled(&s, "Unfurl selected here");
    escape(&s);
    s.focus("files");
    s.key_with(key::DOWN, Mods::SHIFT);
    s.key_with(key::DOWN, Mods::SHIFT);
    unfurl_menu(&s);
    r.check(one && item_enabled(&s, "Unfurl 3 selected to..."), "or what is selected in it");
    s.key(key::ESCAPE);

    // Only to be read
    open(&s, "D:\\Backups\\Harbour.rar");
    let why = "RAR 5 archives can only be read";
    r.check(
        facts().starts_with("RAR 5: 2,615 files, ")
            && !enabled(&s, "add")
            && !enabled(&s, "delete")
            && tooltip("add") == why
            && tooltip("delete") == why,
        "nothing can be added to a RAR archive or deleted, and the buttons say why",
    );
    s.focus("files");
    s.key(key::DOWN);
    s.key(key::DOWN);
    r.check(selected() == 1 && !enabled(&s, "delete"), "also when something is selected");
    s.key(key::DELETE);
    r.check(!s.app.ui.modal() && !s.app.working() && *said.borrow() == why, "the Delete key says so too");
    s.app.ui.layout_now();
    let row = archive(&s).list().row_rect(1);
    s.right_click_at(point(row.x + 60.0, row.centre().y));
    r.check(
        item_enabled(&s, "Open") && item_enabled(&s, "Copy name") && !item_enabled(&s, "Delete"),
        "and so does the menu of a file",
    );
    s.key(key::END);
    let menu = top(&s).unwrap();
    r.check(menu.focused_item().is_some_and(|i| menu.item(i).name == "Copy name"), "which the keyboard skips");
    s.key(key::ESCAPE);
    archive(&s).browse("docs", true);
    s.advance(0.3);
    s.right_click_at(point(400.0, 600.0));
    r.check(
        !item_enabled(&s, "Add files...") && !item_enabled(&s, "Add folder...") && item_enabled(&s, "Select all"),
        "and the one of the list",
    );
    s.key(key::ESCAPE);
    said.borrow_mut().clear();
    r.check(
        !s.app.accepts_drop() && !s.app.drag_over(notes()) && *said.borrow() == why,
        "files are refused while they are still held over it",
    );
    s.app.drop_files(notes());
    s.app.add_to_archive(notes(), None);
    s.app.delete_from_archive(vec!["docs".into()]);
    let attached = || s.app.model().is_some_and(|m| m.archive().is_some());
    r.check(!s.app.working() && attached(), "and nothing gets in or out by another way");
    // After a change, until the file has been read again
    open(&s, "D:\\Backups\\Harbour.tar.gz");
    let old = s.app.model().unwrap().detached();
    *s.app.session.borrow().as_ref().unwrap().model.borrow_mut() = Some(old);
    s.app.show_archive();
    s.advance(0.4);
    said.borrow_mut().clear();
    s.focus("files");
    s.key(key::DOWN);
    s.key(key::DELETE);
    r.check(
        !enabled(&s, "extract")
            && !enabled(&s, "add")
            && !enabled(&s, "delete")
            && !s.app.drag_over(notes())
            && said.borrow().is_empty()
            && !s.app.ui.modal(),
        "while only the old contents are there, nothing can be done with them",
    );
    s.app.reload_archive("Added a.txt");
    s.wait_for(attached);
    s.advance(0.3);
    r.check(
        enabled(&s, "extract") && enabled(&s, "add") && *said.borrow() == "Added a.txt",
        "and everything once the new ones are",
    );
    open(&s, "D:\\Backups\\links.tar.gz");
    r.check(
        tooltip("add") == "This TAR.GZ archive can only be read" && !enabled(&s, "add"),
        "a single archive that cannot be changed does not speak for its kind",
    );
    open(&s, "D:\\Backups\\empty.rar");
    r.check(facts() == "RAR 5: no files", "an empty one does not ask for files");

    // Testing: only checksums can tell that the contents are right.
    let verdict = |path: &str| {
        open(&s, path);
        s.click("test");
        finished(&s);
        let label = job_view(&s).map_or(String::new(), |v| v.label());
        s.advance(0.3);
        s.click("done");
        s.advance(0.3);
        label
    };
    r.check(
        verdict("D:\\Backups\\quick.rar").starts_with("No problems found. 2,615 files checked in "),
        "an archive with checksums is checked",
    );
    let warning = "This archive has no checksums, so damage inside a file would not show.";
    r.check(
        verdict("D:\\Backups\\quick.tar").starts_with("Everything could be read. 2,615 files read in ")
            && verdict("D:\\Backups\\quick.iso").ends_with(warning),
        "one without is read, and that is what it says",
    );
    r.check(
        verdict("D:\\Backups\\quick damaged.zip").starts_with("This archive is damaged. "),
        "a damaged one is called that",
    );

    // Extracting from a damaged one: there is something, but it may not be everything.
    let unfurl = |path: &str| {
        open(&s, path);
        s.app.extract_into(Vec::new(), String::new(), "D:\\Nowhere\\Harbour".into(), name_of(path));
        let view = job_view(&s).unwrap();
        let plain = view.label() == format!("Extracting {}", name_of(path));
        r.check(plain, "a screen reader hears plain words while it runs");
        finished(&s);
        s.advance(0.3);
        view
    };
    let torn = unfurl("D:\\Backups\\quick clean torn.zip");
    r.check(
        torn.headline() == "Not everything was extracted"
            && torn.label().ends_with("What could be read is in Harbour, but something may be missing.")
            && s.find("show").is_some()
            && s.find("done").is_some(),
        "what came out of a damaged archive can be looked at, with a warning",
    );
    s.click("done");
    s.advance(0.3);
    r.check(s.app.view_as::<ArchiveView>().is_some() && !enabled(&s, "add"), "and leads back to it");
    let sound = unfurl("D:\\Backups\\quick clean.zip");
    r.check(
        sound.headline().starts_with("Unfurled in ")
            && sound.label().starts_with("Done in ")
            && sound.label().ends_with(", extracted to Harbour"),
        "a sound one is unfurled, and the line under it explains that",
    );
    s.click("done");
    s.advance(0.3);
    open(&s, "D:\\Backups\\damaged.zip");
    archive(&s).browse("assets/audio/music", true);
    let model = s.app.model().unwrap();
    let bad = archive(&s).list().rows().into_iter().find(|&id| model.name(id) == "04 Fog signal.flac");
    s.app.open_entry(bad.unwrap());
    s.wait_for(|| s.app.ui.modal() && !s.app.working());
    let message = top(&s).unwrap();
    r.check(
        message.label() == "The file could not be opened" && message.value().contains("04 Fog signal.flac"),
        "a damaged file is not opened, and the message says which",
    );
    s.key(key::ESCAPE);

    // Info
    let info_has = |path: &str, yes: &[&str], no: &[&str]| {
        open(&s, path);
        s.click("info");
        s.advance(0.3);
        let text = s.find("facts").unwrap().label();
        escape(&s);
        let good = yes.iter().all(|part| text.contains(part)) && !no.iter().any(|part| text.contains(part));
        if !good {
            r.note(&text);
        }
        good
    };
    let of_furl = ["Format: Furl, version 1, ", "Level: Balanced", "Created: ", "Duplicates: ", "How it was packed"];
    r.check(
        info_has("D:\\Backups\\Harbour.furl", &of_furl, &[])
            && info_has(
                "D:\\Backups\\Harbour.rar",
                &["Format: RAR 5, can only be read"],
                &["Level: ", "Created: ", "Duplicates: ", "version", "How it was packed"],
            )
            && info_has(
                "D:\\Backups\\Harbour.zip",
                &["Format: ZIP", "Comment: ", "How it was packed"],
                &["can only be read", "Level: "],
            ),
        "the info dialog leaves out what an archive does not have",
    );

    // Errors and passwords
    open(&s, "D:\\Backups\\strange.rar");
    let dialog = top(&s).unwrap();
    r.check(
        dialog.label() == "strange.rar could not be opened"
            && dialog.value() == "This archive uses a method that Furl does not support.",
        "something that nobody can read is explained",
    );
    s.key(key::ESCAPE);
    s.app.open_archive(Path::new("D:\\Backups\\locked.zip"));
    s.wait_for(|| s.app.ui.modal());
    s.type_in("furl");
    s.key(key::ENTER);
    s.wait_for(|| session_path(&s).ends_with("locked.zip") && s.app.model().is_some());
    s.advance(0.3);
    r.check(facts().ends_with(", protected"), "a ZIP archive with a password opens with it");

    for path in ["D:\\x\\a.txt", "D:\\x\\b.zip"] {
        s.app.show_home();
        s.app.drop_files(vec![path.into(), "D:\\x\\c.zip".into()]);
        let both = s.app.view_as::<CreateView>().is_some() && s.app.draft_or_new().borrow().items.len() == 2;
        r.check(both, format!("{} and an archive go into a new one", name_of(path)));
    }
    s.app.show_home();
    s.app.drop_files(vec!["D:\\x\\Harbour.tar.xz".into()]);
    s.wait_for(|| s.app.model().is_some());
    r.check(
        s.app.model().is_some_and(|m| m.info().format == Format::TarXz),
        "a single one is opened, whatever its kind",
    );
}

/// Buttons and menus have room for their words, in the narrowest window and at every scale.
fn labels(r: &Report) {
    r.section("Labels");
    for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
        let window = size(760.0, 520.0);
        let s = Stage::new(Setup { scale, size: window, ..Default::default() }).unwrap();
        let (seen, cut) = (RefCell::new(BTreeSet::new()), RefCell::new(BTreeSet::new()));
        let fits = |text: String, r: Rect, wanted: f32| {
            if wanted > r.w + 0.5 || r.x < 0.0 || r.right() > window.w {
                cut.borrow_mut().insert(text.clone());
            }
            seen.borrow_mut().insert(text);
        };
        fn walk(w: &Rc<dyn Widget>, fits: &dyn Fn(String, Rect, f32)) {
            if !w.visible() {
                return;
            }
            if let Some(button) = w.as_a::<Button>().filter(|b| !b.text().is_empty()) {
                fits(button.text(), button.rect(), button.measure(0.0).w);
            }
            if w.as_a::<Menu>().is_some() {
                w.items().map(|i| w.item(i)).for_each(|item| fits(item.name, item.rect, 0.0));
            }
            w.children().iter().for_each(|child| walk(child, fits));
        }
        let look = || {
            s.app.ui.layout_now();
            let frame = s.app.ui.frame().map(|f| f as Rc<dyn Widget>);
            [s.app.ui.view(), frame, top(&s)].iter().flatten().for_each(|w| walk(w, &fits));
        };
        let job = |start: &dyn Fn()| {
            start();
            look();
            finished(&s);
            look();
        };
        s.app.show_home();
        look();
        s.app.show_create(Vec::new());
        create_view(&s).add_ready("D:\\x\\Harbour", true, Default::default());
        {
            let draft = s.app.draft_or_new();
            draft.borrow_mut().folder = "C:\\".into();
            draft.borrow_mut().name_typed = true;
        }
        for name in ["quick clean", "quick clean.tar.bz2"] {
            s.focus("name");
            s.key_with(key::of('A'), Mods::CTRL);
            s.type_in(name);
            look();
        }
        s.click("format");
        look();
        s.key(key::ESCAPE);
        job(&|| create_view(&s).create());
        for path in ["D:\\Backups\\quick clean.zip", "D:\\Backups\\quick clean torn.zip"] {
            open(&s, path);
            look();
            s.focus("files");
            s.key_with(key::of('A'), Mods::CTRL);
            unfurl_menu(&s);
            look();
            s.key(key::ESCAPE);
            job(&|| s.app.extract_into(Vec::new(), String::new(), "D:\\Nowhere".into(), "x".into()));
        }
        s.app.show_home();
        s.app.show_settings();
        look();
        let wait_and_look = || {
            s.advance(0.3);
            look();
        };
        s.updates.tell(PretendUpdates::news());
        wait_and_look();
        // By keyboard, which scrolls to it first.
        s.focus("get-update");
        s.key(key::ENTER);
        wait_and_look();
        s.click("update-now");
        wait_and_look();
        s.updates.stage(Step::Failed, 0.0, "");
        wait_and_look();
        s.key(key::ESCAPE);
        s.advance(0.3);
        s.updates.from_installer.set(false);
        s.focus("get-update");
        s.key(key::ENTER);
        wait_and_look();
        let (seen, cut) = (seen.borrow(), cut.borrow());
        if !cut.is_empty() {
            r.note(format!("cut off: {cut:?}"));
        }
        let expected = [
            "Furl files",
            "Furl",
            "Unfurl",
            "Unfurl 16 selected to \"quick clean\\\"",
            "Show in folder",
            "TAR.BZ2",
            "Check for updates",
            "Update",
            "Update now",
            "Later",
            "Cancel",
            "Try again",
            "Open download page",
        ];
        let missing: Vec<&str> = expected.into_iter().filter(|&text| !seen.contains(text)).collect();
        if !missing.is_empty() {
            r.note(format!("never seen: {missing:?}"));
        }
        let what = format!("{} labels fit at {} %", seen.len(), scale * 100.0);
        r.check(cut.is_empty() && missing.is_empty(), what);
    }
}

/// A registry that the switches and the test look at.
#[derive(Clone, Default)]
struct Shared(Rc<RefCell<Pretend>>);
impl RegistryStore for Shared {
    fn exists(&self, key: &str) -> bool {
        self.0.borrow().exists(key)
    }
    fn read(&self, key: &str, name: &str) -> Option<String> {
        self.0.borrow().read(key, name)
    }
    fn write(&mut self, value: &RegistryValue) -> bool {
        self.0.borrow_mut().write(value)
    }
    fn erase(&mut self, key: &str, name: &str) {
        self.0.borrow_mut().erase(key, name);
    }
    fn prune(&mut self, key: &str) {
        self.0.borrow_mut().prune(key);
    }
}
/// The three Explorer switches in the settings.
fn explorer_switches(r: &Report) {
    r.section("Explorer switches");
    let registry = Shared::default();
    {
        // Other programs have been here before us.
        let mut all = registry.0.borrow_mut();
        all.set("Classes\\.furl", "Content Type", "application/x-furl");
        all.set("Classes\\.zip", "", "CompressedFolder");
        all.set("Classes\\.zip\\OpenWithProgids", "Other.zip", "");
        all.set("Classes\\SystemFileAssociations\\.zip\\shell\\Other", "MUIVerb", "Unzip");
    }
    let before = registry.0.borrow().clone();
    let unchanged = || registry.0.borrow().keys == before.keys;
    let zip_offered = || registry.exists("Classes\\Furl.OtherArchive");
    let zip_extracts = || registry.exists("Classes\\SystemFileAssociations\\.zip\\shell\\Furl");
    let on_registry = |s: &Stage| {
        *s.host.registry.borrow_mut() = Some(Box::new(registry.clone()));
        s.app.show_settings();
        s.advance(0.4);
    };
    {
        let s = stage();
        on_registry(&s);
        let others = s.find("explorer-others").unwrap();
        r.check(
            !others.enabled()
                && !is_on(&s, "explorer-others")
                && !is_on(&s, "explorer-menu")
                && !is_on(&s, "explorer-open")
                && others.tooltip() == "Turn on one of the two above first",
            "all are off, and the third one waits for one of the first two",
        );
        s.click("explorer-menu");
        r.check(
            is_on(&s, "explorer-menu") && others.enabled() && !zip_extracts(),
            "which it does not follow by itself",
        );
        s.focus("explorer-others");
        s.key(key::SPACE);
        r.check(
            is_on(&s, "explorer-others") && zip_extracts() && !zip_offered(),
            "it adds to the one that is on, by keyboard too",
        );
        s.click("explorer-open");
        let zip = registry.read("Classes\\.zip", "").unwrap();
        r.check(zip_offered() && zip_extracts() && zip == "CompressedFolder", "and to the other one once that is on");
        s.click("explorer-menu");
        r.check(zip_offered() && !zip_extracts() && others.enabled(), "and goes with it again");
        s.click("explorer-open");
        r.check(
            unchanged() && !others.enabled() && is_on(&s, "explorer-others"),
            "with both off nothing is left, but it remembers its position",
        );
        s.click("explorer-open");
    }
    {
        let s = stage();
        on_registry(&s);
        r.check(
            is_on(&s, "explorer-open") && is_on(&s, "explorer-others") && !is_on(&s, "explorer-menu"),
            "the next start shows them as they were left",
        );
        registry.0.borrow_mut().erase("Classes\\.7z\\OpenWithProgids", "Furl.OtherArchive");
        escape(&s);
        s.app.show_settings();
        s.advance(0.4);
        r.check(
            is_on(&s, "explorer-open") && !is_on(&s, "explorer-others"),
            "what somebody else took out shows as off",
        );
        s.click("explorer-others");
        r.check(registry.read("Classes\\.7z\\OpenWithProgids", "Furl.OtherArchive").is_some(), "and can be repaired");
        s.click("explorer-open");
        r.check(unchanged(), "without leaving anything behind in the end");
        let said = listen(&s);
        registry.0.borrow_mut().refuse_after = Some(3);
        s.click("explorer-menu");
        r.check(
            !is_on(&s, "explorer-menu") && unchanged() && *said.borrow() == "Windows did not allow that change.",
            "a refusal is reported and turns the switch back",
        );
        registry.0.borrow_mut().refuse_after = None;
    }
    {
        let s = stage();
        s.host.shared_registry.set(true);
        on_registry(&s);
        let tip = "For everybody who uses this PC. Windows asks for permission.";
        r.check(s.find("explorer-open").unwrap().tooltip() == tip, "an installed copy says for whom that is");
        s.focus("default-apps");
        s.key(key::ENTER);
        r.check(
            *s.host.page.borrow() == explorer::default_apps_page(true),
            "and leads to where Windows wants to have it said what opens other archives",
        );
    }
}

/// New versions of Furl, from the first look to the installer. Nothing of it leaves this process.
fn updates(r: &Report) {
    r.section("Updates");
    let line = |s: &Stage| s.find("update-progress").unwrap().label();
    let offer = "Windows asks for permission. Then Furl closes for a moment and opens again.";
    let version = PretendUpdates::news().latest;
    let checks = |s: &Stage| s.updates.checks.get();
    let tell = |s: &Stage, stage: Step, progress: f64, message: &str| {
        s.updates.stage(stage, progress, message);
        s.advance(0.3);
    };
    let click = |s: &Stage, tag: &str| {
        s.click(tag);
        s.advance(0.4);
    };
    {
        let s = stage();
        s.app.show_home();
        s.app.look_for_updates();
        s.advance(2.0);
        let early = checks(&s) > 0;
        s.advance(4.0);
        r.check(
            !early && checks(&s) == 1 && s.app.settings.borrow().updates_checked > 0,
            "Furl looks a few seconds after the start, and remembers when",
        );
        tell(&s, Step::Current, 0.0, "");
        s.app.look_for_updates();
        s.advance(6.0);
        r.check(
            checks(&s) == 1 && !shows(&s, "update") && !s.app.ui.modal(),
            "not again on the same day, and it keeps quiet when there is nothing",
        );
    }
    {
        let all @ [off, task, late] = &[stage(), stage(), stage()];
        off.app.settings.borrow_mut().look_for_updates = false;
        task.app.one_task.set(true);
        for s in all {
            s.app.show_home();
            s.app.look_for_updates();
            s.advance(1.0);
        }
        late.app.settings.borrow_mut().look_for_updates = false;
        all.iter().for_each(|s| s.advance(6.0));
        r.check(
            all.iter().all(|s| checks(s) == 0),
            "never when that is switched off, nor in a window that does a single task",
        );
    }
    {
        let s = stage();
        let downloads = || s.updates.downloads.get();
        let installs = || s.updates.installs.get();
        s.app.show_home();
        s.focus("open");
        s.updates.tell(PretendUpdates::news());
        s.advance(0.3);
        let button = s.find("update").unwrap();
        let reachable = s.app.ui.tab_order().iter().any(|w| w.is(&*button));
        r.check(
            button.visible()
                && button.tooltip() == format!("Furl {version} is available")
                && reachable
                && has_focus(&s, "open")
                && !s.app.ui.modal(),
            "a new version is a button in the title bar, and nothing else happens",
        );
        s.focus("update");
        s.key(key::ENTER);
        s.advance(0.4);
        r.check(
            text_of(&s, "update-now") == "Update now"
                && text_of(&s, "update-later") == "Later"
                && has_focus(&s, "update-now")
                && line(&s) == offer,
            "it opens the sheet, which says beforehand what will happen",
        );
        s.key(key::ENTER);
        s.advance(0.2);
        r.check(
            downloads() == 1
                && !shows(&s, "update-now")
                && text_of(&s, "update-later") == "Cancel"
                && has_focus(&s, "update-later"),
            "Enter starts the download, which can be cancelled",
        );
        tell(&s, Step::Downloading, 0.42, "");
        r.check(s.find("update-progress").unwrap().value() == "42%", "the sheet shows how far it is");
        escape(&s);
        r.check(
            s.updates.cancels.get() == 1
                && s.app.ui.modal()
                && text_of(&s, "update-now") == "Update now"
                && enabled(&s, "update-now"),
            "Escape cancels it and leaves the sheet open",
        );

        click(&s, "update-now");
        s.updates.deaf.set(true);
        click(&s, "update-later");
        let waits = !enabled(&s, "update-now") && line(&s) == "Stopping the download...";
        tell(&s, Step::Available, 0.0, "");
        r.check(
            waits && enabled(&s, "update-now") && installs() == 0,
            "until the download has really stopped there is no new one",
        );
        let asked = downloads();
        click(&s, "update-now");
        r.check(
            downloads() == asked + 1 && text_of(&s, "update-now") == "Update now" && !s.app.updating(),
            "a download that does not begin is not waited for",
        );
        s.updates.deaf.set(false);

        click(&s, "update-now");
        tell(&s, Step::Failed, 0.0, "The connection was interrupted.");
        r.check(
            text_of(&s, "update-now") == "Try again"
                && line(&s) == "The connection was interrupted."
                && has_focus(&s, "update-now"),
            "a failure is told in the sheet, together with a way to try again",
        );
        click(&s, "update-later");
        r.check(!s.app.ui.modal() && shows(&s, "update"), "after which the button is still there");
        s.app.show_settings();
        s.advance(0.4);
        r.check(
            shows(&s, "get-update")
                && !shows(&s, "check-updates")
                && s.find("update-state").unwrap().label() == format!("Furl {version} is available"),
            "and the settings offer the version as well",
        );
        s.focus("get-update");
        s.key(key::ENTER);
        s.advance(0.4);
        s.updates.starts.set(false);
        click(&s, "update-now");
        tell(&s, Step::Ready, 1.0, "");
        r.check(
            installs() == 1
                && text_of(&s, "update-now") == "Try again"
                && line(&s) == "Windows did not start the installer. Try again.",
            "an installer that does not start is told in the same way, and Furl stays open",
        );

        s.updates.starts.set(true);
        s.host.others.set(true);
        click(&s, "update-now");
        tell(&s, Step::Ready, 1.0, "");
        let loaded = downloads();
        r.check(
            installs() == 1 && line(&s).starts_with("Another Furl window"),
            "nothing is installed while another window is in the middle of a job",
        );
        click(&s, "update-later");
        s.focus("get-update");
        s.key(key::ENTER);
        s.advance(0.4);
        r.check(text_of(&s, "update-now") == "Update now", "which is forgotten when the sheet is opened again");
        s.host.others.set(false);
        click(&s, "update-now");
        r.check(
            installs() == 2 && downloads() == loaded && line(&s) == "Installing..." && !shows(&s, "update-now"),
            "afterwards it needs no second download",
        );
        tell(&s, Step::Ready, 1.0, "The update was not installed.");
        r.check(
            text_of(&s, "update-now") == "Try again" && line(&s) == "The update was not installed.",
            "somebody who does not let Windows install it still has the old one",
        );
        click(&s, "update-now");
        r.check(installs() == 3 && downloads() == loaded && line(&s) == "Installing...", "and can change their mind");
    }
    {
        // More to read than fits: the keys that move through text move it, whichever button has the focus.
        let s = Stage::new(Setup { size: size(760.0, 520.0), ..Default::default() }).unwrap();
        let mut news = PretendUpdates::news();
        for i in 1..9 {
            let version = Version::parse(&format!("9.0.{}", 9 - i)).unwrap();
            news.notes.push(VersionNotes { version, items: vec!["One thing.".into(), "Another thing.".into()] });
        }
        s.app.show_home();
        s.updates.tell(news);
        s.advance(0.2);
        click(&s, "update");
        fn list(w: &Rc<dyn Widget>) -> Option<Rc<dyn Widget>> {
            if w.role() == Role::List { Some(w.clone()) } else { w.children().iter().find_map(list) }
        }
        let at = || {
            s.app.ui.layout_now();
            list(&top(&s).unwrap()).unwrap().rect().y
        };
        let press = |vk: u16| {
            s.key(vk);
            s.advance(0.5);
            at()
        };
        let start = at();
        let (down, page) = (press(key::DOWN), press(key::PAGE_DOWN));
        press(key::PAGE_UP);
        r.check(
            down < start
                && page < down - 100.0
                && (press(key::UP) - start).abs() < 1.0
                && s.updates.downloads.get() == 0,
            "long notes can be read with the arrow and page keys",
        );
    }
    {
        // There is a newer number, but it is not what it should be. The sentence is all there is to see.
        let s = stage();
        let state = || s.find("update-state").unwrap().label();
        let mut doubtful = PretendUpdates::news();
        doubtful.stage = Step::Failed;
        doubtful.message = format!("Furl {version} is there, but its signature is not right. Do not install it.");
        s.app.show_home();
        s.app.show_settings();
        s.advance(0.4);
        s.focus("check-updates");
        s.key(key::ENTER);
        s.advance(0.1);
        r.check(
            checks(&s) == 1 && state() == "Checking..." && has_focus(&s, "check-updates"),
            "the button in the settings looks at once and keeps the focus",
        );
        s.key(key::ENTER);
        s.advance(0.1);
        r.check(checks(&s) == 1, "one look at a time");
        s.updates.tell(doubtful.clone());
        s.advance(0.2);
        r.check(
            !shows(&s, "update")
                && !shows(&s, "get-update")
                && shows(&s, "check-updates")
                && state() == doubtful.message,
            "a version that is not signed is never offered",
        );
        tell(&s, Step::Current, 0.0, "");
        r.check(state() == "Furl is up to date" && shows(&s, "check-updates"), "Furl is up to date");
        s.updates.tell(PretendUpdates::news());
        s.advance(0.2);
        r.check(
            shows(&s, "get-update") && !shows(&s, "check-updates") && has_focus(&s, "get-update"),
            "with a new version the button becomes Update, and still has the focus",
        );
        s.focus("look-for-updates");
        s.key(key::SPACE);
        r.check(!s.app.settings.borrow().look_for_updates, "looking at every start can be switched off");
        s.focus("close-after");
        s.key(key::RIGHT);
        let after = s.app.settings.borrow().close_after;
        let kept = Settings::from_json(&s.app.settings.borrow().to_json()).close_after;
        r.check(after == Some(3) && kept == after, "so can the time that a small window stays be chosen");
    }
    {
        let s = stage();
        s.updates.from_installer.set(false);
        s.app.show_home();
        s.updates.tell(PretendUpdates::news());
        s.advance(0.2);
        click(&s, "update");
        let told = line(&s).starts_with("This copy was not put here by the installer");
        let offered = text_of(&s, "update-now") == "Open download page";
        click(&s, "update-now");
        r.check(
            told && offered
                && *s.host.page.borrow() == s.updates.page()
                && !s.app.ui.modal()
                && s.updates.downloads.get() == 0,
            "a copy that cannot replace itself opens the download page instead",
        );
    }
    {
        let s = stage();
        s.updates.tell(PretendUpdates::news());
        s.app.show_create(Vec::new());
        create_view(&s).add_ready("D:\\x\\Harbour", true, Default::default());
        {
            let draft = s.app.draft_or_new();
            let mut d = draft.borrow_mut();
            d.folder = "C:\\".into();
            d.name = "Harbour clean".into();
            d.name_typed = true;
        }
        create_view(&s).create();
        s.advance(0.3);
        let busy = s.host.busy.get();
        click(&s, "update");
        let button = s.find("update-now").unwrap();
        let wait = "Wait until Furl has finished what it is doing.";
        let off = !button.enabled() && button.tooltip() == wait && line(&s) == wait;
        click(&s, "update-now");
        r.check(
            s.app.working() && busy && off && s.updates.downloads.get() == 0 && s.app.ui.modal(),
            "during a job the sheet says why it has to wait",
        );
        s.app.cancel_job();
        s.wait_for(|| !s.app.working());
        s.advance(0.1);
        r.check(
            button.enabled() && line(&s) == offer && !s.host.busy.get(),
            "and goes on by itself when the job is over",
        );
    }
    {
        let s = stage();
        let said = listen(&s);
        s.app.run_command_line(&["--updated".into()]);
        s.advance(0.3);
        r.check(
            s.app.view_as::<HomeView>().is_some()
                && *said.borrow() == format!("Furl has been updated to {}.", Version::current()),
            "after an update Furl says so",
        );
    }
}
