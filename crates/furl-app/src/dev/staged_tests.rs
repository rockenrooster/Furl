//! The parts of the self-test that need no window: the app on its stage, with the fake engine.
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use furl_engine::{
    CREATABLE_FORMATS, DISK_FAILS, END_IS_MISSING, Errc, Error, Format, Level, MEMORY_FAILS, MORE_BEHIND,
    NOTHING_RECOVERED, OFFERS_ULTRA, OLDER_ONES_STAY, PART_RECOVERED, Phase,
};

use super::mock_engine;
use super::pretend_updates::PretendUpdates;
use super::selftest::Report;
use super::stage::{Setup, Stage};
use crate::base::geom::*;
use crate::base::words::{self, Language};
use crate::core::app::Wishes;
use crate::core::job::JobKind;
use crate::core::names::folder_name;
use crate::core::settings::{Recent, Settings};
use crate::gfx::density;
use crate::gfx::icons::Icon;
use crate::shell::explorer::pretend::Pretend;
use crate::shell::explorer::{self, RegistryStore, RegistryValue};
use crate::shell::selection::Selection;
use crate::ui::controls::Button;
use crate::ui::host::TaskbarState;
use crate::ui::list::List;
use crate::ui::menu::Menu;
use crate::ui::text_field::TextField;
use crate::ui::widget::*;
use crate::update::{Stage as Step, Updates, Version, VersionNotes};
use crate::views::archive_list::ArchiveList;
use crate::views::archive_view::ArchiveView;
use crate::views::changes_sheet::ChangeList;
use crate::views::create_view::CreateView;
use crate::views::dialogs::password_dialog;
use crate::views::home_view::{HomeView, RecentList};
use crate::views::job_view::JobView;
use crate::views::opening_view::OpeningView;
use crate::views::unfurl_view::UnfurlView;
use crate::views::versions_sheet::{ONE_STAYS, VersionList};

pub const ALL: [(&str, fn(&Report)); 21] = [
    ("command-line", command_line),
    ("small-window", small_window),
    ("pausing", pausing),
    ("processors", processors),
    ("background", background),
    ("mistakes", mistakes),
    ("self-extracting", self_extracting),
    ("formats", formats),
    ("other-archives", other_archives),
    ("images", images),
    ("alike", alike),
    ("late-rows", late_rows),
    ("links", links),
    ("versions", versions),
    ("explorer", explorer_switches),
    ("updates", updates),
    ("update-banner", update_banner),
    ("furl-backup", furl_backup),
    ("compact", compact),
    ("languages", languages),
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
/// Does what the entry of the open menu does.
fn choose(s: &Stage, name: &str) {
    if let Some(menu) = top(s) {
        let found = menu.items().find(|&i| menu.item(i).name == name);
        found.into_iter().for_each(|i| menu.invoke_item(i));
    }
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
        r.check(least(&s) == size, "it keeps its size for the result");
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
        for (name, advice) in [("failing", DISK_FAILS), ("forgetful", MEMORY_FAILS)] {
            let s = with(Some(1), &format!("D:\\Backups\\quick clean {name}.furl"));
            s.advance(5.0);
            r.check(
                !s.host.closed.get() && job_view(&s).unwrap().label().contains(advice),
                format!("and so does what there is to know about this PC, even if nothing is lost so far: {name}"),
            );
        }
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
        let long = "The name of this one goes on and on, ".repeat(5);
        let s = with(Some(1), &format!("D:\\{long}and on\\quick clean.furl"));
        r.check(least(&s).h > before.h + JobView::SMALL_METERS + 44.0, "it grows for a very long name, too");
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
        // whoever is in a very large folder when its archive changes, or has one at the top of an archive
        let s = command(&["D:\\Backups\\huge.furl"]);
        s.wait_for(|| s.app.model().is_some());
        let view = s.app.view_as::<ArchiveView>().unwrap();
        view.browse("frames", true);
        s.wait_for(|| !view.working());
        let old = s.app.model();
        s.app.reload_archive("");
        s.wait_for(|| {
            s.app.model().is_some_and(|new| old.as_ref().is_none_or(|old| !std::sync::Arc::ptr_eq(old, &new)))
        });
        let view = s.app.view_as::<ArchiveView>().unwrap();
        r.check(
            view.list().count() == 500_000 && !view.working(),
            "a large folder has its rows as soon as the archive is open",
        );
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
        r.check(summary.ends_with("saved the archive as quick clean taken (2).furl"), "another file keeps its name");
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
    {
        // If Explorer says what is selected nobody has to guess whether more of it comes.
        let path = |name: &str| PathBuf::from(format!("D:\\x\\quick clean {name}.txt"));
        let begin = |selected: &[&str]| {
            let s = stage();
            *s.host.selected.borrow_mut() = Some(Selection(selected.iter().map(|name| path(name)).collect()));
            s.app.run_command_line(&["--create-here".into(), path("a").into()]);
            // the answer comes from another thread
            let end = Instant::now() + Duration::from_secs(10);
            while !s.host.run_posted() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(1));
            }
            s
        };
        let packed = |s: &Stage| s.app.last_work.borrow().inputs.len();
        let s = begin(&["a"]);
        s.advance(0.05);
        r.check(s.app.working() && packed(&s) == 1, "a file that is selected alone is packed at once");
        let s = begin(&["c", "a", "b"]);
        s.app.add_paths_late(vec![path("b")]);
        s.advance(3.0);
        r.check(!s.app.working(), "if others are selected as well it waits for them, also on a slow PC");
        s.app.add_paths_late(vec![path("c")]);
        s.advance(0.05);
        r.check(s.app.working() && packed(&s) == 3, "and begins as soon as the last one is there");
        let s = begin(&["a", "b"]);
        s.advance(6.0);
        r.check(s.app.working() && packed(&s) == 1, "but not for ever");
        let s = begin(&["d"]);
        s.advance(0.2);
        let waited = !s.app.working();
        s.advance(0.4);
        r.check(waited && s.app.working(), "what is selected elsewhere tells nothing");
    }
}

/// For long enough that something would have happened.
fn wait(s: &Stage) {
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(10));
        s.host.run_posted();
        s.advance(0.01);
    }
}
fn stands(s: &Stage) -> bool {
    wait(s); // what was on its way
    let before = (s.host.title.borrow().clone(), job_view(s).map(|v| v.value()));
    wait(s);
    s.app.working() && before == (s.host.title.borrow().clone(), job_view(s).map(|v| v.value()))
}
/// How many processors Furl may use is a setting, and it goes for every job.
fn processors(r: &Report) {
    r.section("Processors");
    for threads in [1, 3] {
        for test in [true, false] {
            let s = stage();
            s.app.settings.borrow_mut().threads = threads;
            let path = "D:\\Backups\\quick clean.furl";
            if test {
                open(&s, path);
                s.app.test_archive();
            } else {
                s.app.run_command_line(&["--extract-here".into(), path.into()]);
            }
            let headline = finished(&s);
            let what = if test { "testing" } else { "extracting" };
            let used = mock_engine::THREADS.swap(0, Relaxed);
            r.check(used == threads, format!("{what} takes {used} of {threads} threads: {headline}"));
        }
    }
}
/// A job can stand still, for as long as somebody wants.
fn pausing(r: &Report) {
    r.section("Pausing");
    for small in [false, true] {
        let place = if small { "in the small window" } else { "in the large one" };
        let s = if small {
            command(&["--extract-here", "D:\\Backups\\Harbour clean.furl"])
        } else {
            let s = stage();
            open(&s, "D:\\Backups\\Harbour clean.furl");
            s.app.test_archive();
            s
        };
        let said = listen(&s);
        s.wait_for(|| job_view(&s).is_some_and(|v| v.headline() > "2".into()));
        s.advance(0.1);
        let (pause, cancel) = (s.find("pause").unwrap().rect(), s.find("cancel").unwrap().rect());
        r.check(
            pause.right() < cancel.x && pause.y == cancel.y && pause.w > 90.0,
            format!("the button stands beside Cancel {place}"),
        );
        let meters = || ["cpu", "ram"].map(|tag| s.find(tag).map_or_else(String::new, |w| w.value()));
        wait(&s);
        let [processors, memory] = meters();
        r.check(processors == "87%" && memory.ends_with(" MB"), format!("the meters tell {processors} and {memory}"));
        s.host.busy_share.set(0.0);
        s.click("pause");
        r.check(
            text_of(&s, "pause") == "Resume" && *said.borrow() == "Paused" && s.find("pause").unwrap().rect() == pause,
            "it says what it will do next, and stays where it is",
        );
        r.check(stands(&s), "nothing goes on during a pause");
        // the first number still has some of the time before
        (0..5).filter(|_| meters()[0] != "0%").for_each(|_| wait(&s));
        r.check(meters()[0] == "0%", "and the processors are free");
        let value = job_view(&s).unwrap().value();
        r.check(
            s.host.title.borrow().starts_with("Paused, ")
                && s.host.taskbar.get() == TaskbarState::Paused
                && value.ends_with("%, paused"),
            "the title, the taskbar and screen readers tell",
        );
        r.check(!s.app.may_close(), "closing asks first");
        escape(&s);
        r.check(s.app.working() && text_of(&s, "pause") == "Resume", "and does not end the pause");
        s.click("pause");
        r.check(text_of(&s, "pause") == "Pause" && *said.borrow() == "Resumed", "the same button lets it go on");
        s.wait_for(|| job_view(&s).is_none_or(|v| v.value() != value.trim_end_matches(", paused")));
        r.check(
            s.host.taskbar.get() == TaskbarState::Normal && !s.host.title.borrow().starts_with("Paused"),
            "which everything shows",
        );
        let good = if small { "Unfurled in" } else { "No problems found" };
        r.check(finished(&s).starts_with(good) && !shows(&s, "pause"), "it ends as always");
        r.check(!shows(&s, "cpu") && !shows(&s, "ram"), "without the meters");
        let told = job_view(&s).unwrap().label();
        r.check(
            [" archive, ", "/s\nAverage CPU usage ", ", peak 87%. Peak RAM: "].iter().all(|part| told.contains(part)),
            format!("but with all the numbers: {}", told.replace('\n', " / ")),
        );
        r.check(!said.borrow().contains("CPU"), "of which screen readers only read out what matters");
    }
    {
        let s = command(&["--extract-here", "D:\\Backups\\Harbour clean.furl"]);
        s.wait_for(|| job_view(&s).is_some_and(|v| v.headline() > "2".into()));
        s.click("pause");
        s.click("cancel");
        r.check(!s.host.title.borrow().starts_with("Paused") && !enabled(&s, "pause"), "Cancel ends the pause");
        s.wait_for(|| s.host.closed.get());
        r.check(s.host.closed.get(), "a paused job can be cancelled");
    }
    {
        // the job has just asked something when somebody pauses it
        let s = stage();
        open(&s, "D:\\Backups\\Harbour.furl");
        s.app.extract_into(Vec::new(), String::new(), "D:\\Nowhere".into(), "Harbour.furl".into());
        s.wait_for(|| s.app.ui.modal());
        s.advance(0.3);
        s.app.pause_job(true, 0.5);
        s.click("rest");
        s.click("both");
        r.check(stands(&s) && !s.app.ui.modal(), "a question can be answered during a pause");
        r.check(s.app.job_is_free(), "and the window never waits for a job that stands still");
        s.app.pause_job(false, 0.5);
        r.check(finished(&s).starts_with("Unfurled in"), "the answer counts afterwards");
    }
}

/// A job can let everything else on the PC go first.
fn background(r: &Report) {
    r.section("In the background");
    let done = |s: &Stage| job_view(s).map_or(0, |v| v.headline().trim_end_matches('%').parse().unwrap_or(100));
    for small in [false, true] {
        let place = if small { "in the small window" } else { "in the large one" };
        let begin = || {
            let s = if small {
                command(&["--extract-here", "D:\\Backups\\Harbour clean.furl"])
            } else {
                let s = stage();
                open(&s, "D:\\Backups\\Harbour clean.furl");
                s.app.test_archive();
                s
            };
            if small {
                s.resize(s.app.small_size());
            }
            s.wait_for(|| done(&s) > 2);
            s.advance(0.1);
            s
        };
        let s = begin();
        let said = listen(&s);
        let rects = || ["background", "pause", "cancel"].map(|tag| s.find(tag).unwrap().rect());
        let before = rects();
        r.check(
            before.windows(2).all(|x| x[0].right() + 8.0 <= x[1].x && x[0].y == x[1].y) && before[0].w > 90.0,
            format!("the button stands beside Pause and Cancel {place}"),
        );
        r.check(!s.host.in_background.get(), "a job begins at full speed");
        s.click("background");
        r.check(s.host.in_background.get() && *said.borrow() == "In the background", "one click, and others go first");
        r.check(
            text_of(&s, "background") == "Full speed" && rects() == before,
            "the button says what it will do next, and nothing moves",
        );
        let so_far = done(&s);
        s.wait_for(|| done(&s) > so_far);
        r.check(
            done(&s) > so_far && job_view(&s).unwrap().value().ends_with("%, in the background"),
            "the job goes on",
        );
        s.click("pause");
        r.check(s.host.in_background.get() && stands(&s), "it can be paused as well");
        s.click("pause");
        s.click("background");
        r.check(
            !s.host.in_background.get()
                && text_of(&s, "background") == "Background"
                && *said.borrow() == "At full speed",
            "another click takes it back",
        );
        s.click("background");
        r.check(finished(&s).contains(if small { "Unfurled in" } else { "No problems" }), "it comes to its end");
        r.check(!s.host.in_background.get() && !shows(&s, "background"), "and what comes then is as quick as always");
        if !small {
            s.click("done");
            s.app.test_archive();
            s.wait_for(|| done(&s) > 2);
            r.check(!s.host.in_background.get() && text_of(&s, "background") == "Background", "also the next job");
        }
        let s = begin();
        s.click("background");
        s.click("cancel");
        r.check(!s.host.in_background.get() && !enabled(&s, "background"), "nobody has to wait long after Cancel");
        s.wait_for(|| !s.app.working());
    }
}

/// What Windows does not take has another name on the disk than in the archive.
fn odd_names(r: &Report) {
    r.section("Odd names");
    let s = stage();
    open(&s, "D:\\Backups\\odd.tar");
    let model = s.app.model().unwrap();
    for (name, there) in [("aux", "aux_"), ("the end.", "the end_")] {
        let id = (1..model.len() as u32).find(|&id| model.name(id) == name).unwrap();
        s.app.open_entry(id);
        s.wait_for(|| !s.app.working());
        let opened = s.host.opened.borrow().file_name().unwrap_or_default().to_string_lossy().into_owned();
        r.check(opened == there, format!("\"{name}\" is opened as {opened}"));
    }
}

/// The newest state of an archive cannot be read. Wherever somebody looks, it says so.
fn lost_state(r: &Report) {
    r.section("A newest state that cannot be read");
    let s = stage();
    open(&s, "D:\\Backups\\quick clean lost versions.furl");
    let facts = s.app.view().unwrap().value();
    r.check(facts.ends_with(". Furl couldn't read the latest changes"), format!("the page of the archive: {facts}"));
    const WHY: &str = "Furl couldn't read the latest changes. The last save may have been interrupted";
    s.click("versions");
    s.advance(0.3);
    r.check(top(&s).is_some_and(|w| w.value().contains(WHY)), "the list of versions says why");
    escape(&s);
    s.app.test_archive();
    let headline = finished(&s);
    let summary = job_view(&s).unwrap().summary();
    r.check(headline == "Couldn't read the latest changes" && summary.starts_with(WHY), format!("a test: {summary}"));
    s.app.view().unwrap().back();
    s.app.extract_into(Vec::new(), String::new(), "D:\\Nowhere".into(), "all".into());
    let headline = finished(&s);
    let view = job_view(&s).unwrap();
    r.check(
        headline == "Unfurled an earlier version" && view.summary().contains(WHY) && view.skipped().is_empty(),
        "and so does the result when everything is extracted",
    );
    // dragged out: a folder comes as it was, and nobody is told that a file is missing
    let s = stage();
    s.host.picks.set(true);
    open(&s, "D:\\Backups\\quick clean lost versions.furl");
    let said = listen(&s);
    let model = s.app.model().unwrap();
    s.app.drag_out(vec![model.find_folder("docs")]);
    r.check(said.borrow().starts_with(WHY), format!("a folder that is dragged out: {}", said.borrow()));
    let s = command(&["--extract-here", "D:\\Backups\\quick clean lost versions.furl"]);
    finished(&s);
    s.advance(5.0);
    r.check(
        job_view(&s).is_some() && !s.host.closed.get(),
        "also in the small window, which stays until somebody has read it",
    );
}

/// The disk is full in the middle of a job. What has been extracted by then stays, and somebody has to know that this is not all.
fn full_disk(r: &Report) {
    r.section("A full disk");
    for small in [false, true] {
        let path = "D:\\Backups\\quick clean full.furl";
        let s = if small {
            command(&["--extract-here", path])
        } else {
            let s = stage();
            open(&s, path);
            s.app.extract_into(Vec::new(), String::new(), "D:\\Nowhere".into(), "all".into());
            s
        };
        let (headline, summary) = (finished(&s), job_view(&s).unwrap().summary());
        r.check(
            headline == "Not everything was extracted"
                && summary.starts_with("There is not enough space on the disk.")
                && summary.contains("Files already extracted are in ")
                && shows(&s, "show"),
            format!("extracting says where the rest is: {}", summary.replace('\n', " / ")),
        );
        s.advance(5.0);
        r.check(!s.host.closed.get() && !s.app.working(), "and the window stays");
    }
}

/// Whatever goes wrong inside of Furl, nobody waits for ever.
fn mistakes(r: &Report) {
    full_disk(r);
    r.section("Mistakes in Furl itself");
    let s = stage();
    let failed = |s: &Stage| {
        s.wait_for(|| job_view(s).is_some_and(|v| v.finished()));
        job_view(s).is_some_and(|v| v.finished()) && !s.app.working() && !s.host.busy.get()
    };
    open(&s, "D:\\Backups\\mistake.furl");
    s.app.test_archive();
    r.check(failed(&s), format!("a job ends: {}", job_view(&s).map_or(String::new(), |v| v.summary())));
    r.check(s.host.taskbar.get() == TaskbarState::Error, "and the taskbar shows it");
    let s = command(&["--extract-here", "D:\\Backups\\mistake.furl"]);
    r.check(failed(&s), "also in the small window");
    let s = command(&["--test", "D:\\Backups\\mistaken.furl"]);
    s.wait_for(|| s.app.ui.modal());
    r.check(s.app.ui.modal(), "an archive that cannot be opened for that is reported");
    let s = stage();
    open(&s, "D:\\Backups\\mistaken.furl");
    r.check(s.app.ui.modal() && s.app.view_as::<HomeView>().is_some(), "and the large window is where it was");
}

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
        field(&s).as_a::<TextField>().unwrap().set_text("a\u{1f512}b\u{1f512}");
        s.key(key::BACK);
        s.key(key::LEFT);
        s.key(key::BACK);
        r.check(field(&s).as_a::<TextField>().unwrap().text() == "ab", "a symbol goes as a whole, also behind dots");
        let click = field(&s).rect();
        s.click_at(Point { x: click.x + 20.0, y: click.y + click.h / 2.0 });
        field(&s).as_a::<TextField>().unwrap().set_text("");
        s.type_in("abc");
        s.key(key::LEFT);
        s.type_in("x");
        r.check(
            field(&s).as_a::<TextField>().unwrap().text() == "abxc",
            "the first arrow key goes one letter, not to the beginning",
        );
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
            (shown && label == "Open harbour.exe after extraction", s.host.opened.borrow().clone(), s.host.closed.get())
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
        // One that was there can look the same from outside. It is only opened if it had to go for the new one.
        for (choice, opens) in [("skip", false), ("both", false), ("replace", true)] {
            for all in [false, true] {
                let wishes = Wishes { folder: Some(to.clone()), ..Default::default() };
                let s = start("quick clean opens taken.furl.exe", wishes);
                let model = s.app.model().unwrap();
                let entry = model.archive().unwrap().entries().iter().find(|e| e.path == "bin/harbour.exe").unwrap();
                unpacked(entry.size, entry.modified);
                s.click("unfurl");
                s.wait_for(|| s.app.ui.modal());
                if all {
                    s.click("rest");
                }
                s.click(choice);
                finished(&s);
                s.advance(0.1);
                let opened = s.host.opened.borrow().clone();
                let is_new = std::fs::read(&file).unwrap().starts_with(b"new");
                r.check(
                    is_new == opens
                        && s.host.closed.get() == opens
                        && opened == if opens { &*file } else { Path::new("") },
                    format!("after {choice:?}, for all: {all}, what was there before is not opened"),
                );
            }
        }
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

/// Choosing what kind of archive to create.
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
            && named(&s, "ZIP, Works with most operating systems").is_some(),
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
                == "Protect with a password. TAR.GZ doesn't support passwords. Supported formats include Furl, ZIP and 7z.",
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

    // tested before it counts, if somebody wants that
    let prove = || {
        s.app.show_settings();
        s.advance(0.3);
        s.click("prove");
        s.click("ok");
        s.advance(0.3);
    };
    prove();
    for (name, sound) in [("quick clean proven", true), ("quick clean unsound", false)] {
        s.app.show_home();
        begin();
        retype(name);
        create_view(&s).create();
        let view = job_view(&s).unwrap();
        let shown = RefCell::new(Vec::new());
        s.wait_for(|| {
            let percent = view.headline().strip_suffix('%').and_then(|n| n.parse::<u32>().ok());
            shown.borrow_mut().extend(percent.map(|n| (n, view.phase())));
            view.finished()
        });
        let shown = shown.into_inner();
        // packing and testing both have an end of their own
        let fits = |&(n, phase): &(u32, Phase)| match phase {
            Phase::Testing | Phase::Finishing => n >= 75,
            _ => n <= 75,
        };
        let goes_on = shown.is_sorted_by_key(|x| x.0) && shown.iter().all(fits);
        r.check(
            goes_on && shown.iter().any(|x| x.1 == Phase::Testing),
            format!("{name}: from packing to testing without a way back: {shown:?}"),
        );
        let (headline, said) = (view.headline(), view.label());
        let good = match sound {
            true => headline.starts_with("Furled in") && said.contains("Tested, no problems found"),
            false => {
                !headline.starts_with("Furled in") && said.contains("The memory or a disk of this PC may be faulty")
            }
        };
        r.check(good, format!("{name}: {headline}, {said}"));
        s.click("done");
        s.advance(0.3);
    }
    prove();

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
    s.wait_for(|| s.app.model().is_some());
    let locked = s.app.model().is_some_and(|m| m.info().locked);
    r.check(locked && !s.app.ui.modal(), "and shows what is in it without asking");
    s.app.test_archive();
    s.wait_for(|| s.app.ui.modal());
    r.check(s.find("password").is_some(), "but not what is in the files");
    s.key(key::ESCAPE);

    // What Windows 10 cannot make
    #[cfg(feature = "mock")]
    {
        use std::sync::atomic::Ordering::Relaxed;
        s.app.show_home();
        begin();
        crate::dev::mock_engine::OLD_WINDOWS.store(true, Relaxed);
        s.focus("format");
        s.key(key::SPACE);
        let zstd = named(&s, "TAR.ZST, Only on Windows 11");
        r.check(
            zstd.is_some_and(|i| !i.enabled) && item_enabled(&s, "TAR.XZ, For Linux, smaller but slower"),
            "a kind that cannot be made here is switched off and says why",
        );
        escape(&s);
        retype("quick clean.tar.zst");
        let before = s.app.last_work.borrow().archive.clone();
        create_view(&s).create();
        r.check(
            !s.app.working() && s.app.last_work.borrow().archive == before && has_focus(&s, "name"),
            "and whoever types its extension hears it before anything begins",
        );
        crate::dev::mock_engine::OLD_WINDOWS.store(false, Relaxed);
    }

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
            && s.find("level").unwrap().tooltip() == "TAR stores files without compression",
        "TAR has no levels to choose from",
    );
    pick("f");
    s.click_at(first);
    r.check(enabled(&s, "level") && draft().level == Level::Fast, "the others do");
    let cards = || s.find("level").unwrap().items().len();
    let chosen = || s.find("level").unwrap().value();
    r.check(cards() == 3, "nobody meets Ultra without having asked for it");
    if OFFERS_ULTRA {
        let offer = || {
            s.app.show_settings();
            s.advance(0.3);
            s.click("offer-ultra");
            s.click("ok");
            s.advance(0.3);
        };
        offer();
        r.check(
            cards() == 4 && draft().level == Level::Fast,
            "a switch in the settings brings it, and chooses nothing",
        );
        s.find("level").unwrap().invoke_item(3);
        s.advance(0.2);
        r.check(cards() == 4 && chosen() == "Ultra" && draft().level == Level::Ultra, "Furl's own archives have Ultra");
        pick("z");
        r.check(cards() == 3 && chosen() == "Maximum", "ZIP has nothing beyond Maximum");
        pick("f");
        r.check(
            cards() == 4 && chosen() == "Ultra" && draft().level == Level::Ultra,
            "and Ultra comes back with .furl",
        );
        offer();
        r.check(cards() == 3 && draft().level == Level::Maximum, "without the switch it is Maximum again");
        offer();
        r.check(
            cards() == 4 && chosen() == "Maximum" && draft().level == Level::Maximum,
            "and what stands there is what is going to be done when it is back",
        );
        offer();
    }
    s.click_at(first);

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

/// Links in folders that lead to something that nobody has chosen.
fn links(r: &Report) {
    r.section("Links that lead outside");
    let title = |s: &Stage| s.app.ui.top().map_or_else(String::new, |o| o.label());
    let asks = |s: &Stage| title(s) == "3 links point outside your selection";
    let small = |answer: &str| {
        let s = command(&["--create-here", "D:\\Projects\\quick clean outside"]);
        s.resize(s.app.small_size());
        s.advance(0.6); // until nothing more can come
        s.wait_for(|| s.app.ui.modal());
        let wants = s.app.small_size();
        s.resize(wants);
        s.advance(0.3);
        r.check(asks(&s) && wants.h > JobView::SMALL.h + 100.0, "the job asks once, and the window grows for that");
        let list = s.find("links").unwrap();
        r.check(
            list.items().len() == 3
                && list.item(0).name == "Fonts. points to C:\\Windows\\Fonts"
                && list.rect().h >= 96.0
                && list.rect().bottom() < s.find("include").unwrap().rect().y,
            format!("all of them can be seen, and where they lead to: {}", list.item(0).name),
        );
        s.advance(5.0);
        r.check(asks(&s) && !job_view(&s).unwrap().finished(), "it waits for the answer");
        match answer {
            "" => escape(&s),
            tag => s.click(tag),
        }
        r.check(!s.app.ui.modal(), "one answer is enough");
        s
    };
    for (answer, files, says) in
        [("include", "1,604 files", "what is there goes in"), ("leave-out", "1,284 files", "or stays out")]
    {
        let s = small(answer);
        r.check(finished(&s).starts_with("Furled in") && job_view(&s).unwrap().label().contains(files), says);
        s.advance(1.3);
        r.check(s.host.closed.get(), "and then the window goes, for that was what somebody wanted");
    }
    for answer in ["cancel", ""] {
        let s = small(answer);
        s.wait_for(|| s.host.closed.get());
        r.check(s.host.closed.get(), "without an answer there is no archive");
    }

    // Behind them there are more, which nobody has heard of so far.
    let twice = |answer: &str| {
        let s = command(&["--create-here", "D:\\Projects\\quick clean outside twice"]);
        s.resize(s.app.small_size());
        s.advance(0.6);
        s.wait_for(|| s.app.ui.modal());
        r.check(asks(&s), "first it is about those in what somebody has chosen");
        s.click("include");
        s.wait_for(|| s.app.ui.modal());
        let wants = s.app.small_size();
        s.resize(wants);
        s.advance(0.3);
        r.check(
            title(&s) == "1 more link points outside your selection"
                && s.find("links").unwrap().item(0).name == "Costs. points to E:\\Costs",
            format!("then about the others: {}", title(&s)),
        );
        match answer {
            "" => escape(&s),
            tag => s.click(tag),
        }
        s
    };
    for (answer, files, says) in [
        ("include", "1,704 files", "everything goes in"),
        ("leave-out", "1,604 files", "or only what somebody has agreed to before"),
    ] {
        let s = twice(answer);
        r.check(finished(&s).starts_with("Furled in") && job_view(&s).unwrap().label().contains(files), says);
    }
    let s = twice("");
    s.wait_for(|| s.host.closed.get());
    r.check(s.host.closed.get(), "and without an answer there is no archive here either");

    // in the large window, for a new archive, another version, and what is added
    let s = stage();
    let said = listen(&s);
    s.app.show_create(Vec::new());
    create_view(&s).add_ready("D:\\Projects\\quick clean outside", true, Default::default());
    {
        let draft = s.app.draft_or_new();
        let mut d = draft.borrow_mut();
        (d.folder, d.folder_typed) = (std::env::temp_dir(), true);
    }
    create_view(&s).create();
    s.wait_for(|| s.app.ui.modal());
    r.check(asks(&s) && s.host.taskbar.get() == TaskbarState::Paused, "the taskbar says that somebody is needed");
    r.check(has_focus(&s, "include"), "Enter includes them, as it was before anybody was asked");
    escape(&s);
    s.wait_for(|| !s.app.working());
    r.check(
        s.app.view_as::<CreateView>().is_some() && *said.borrow() == "Cancelled. No archive was created.",
        format!("without an answer the form is back: {}", said.borrow()),
    );
    create_view(&s).create();
    s.wait_for(|| asks(&s));
    s.app.cancel_job();
    s.wait_for(|| !s.app.working());
    r.check(
        !s.app.ui.modal() && s.app.view_as::<CreateView>().is_some(),
        "whoever cancels the job in another way gets rid of the question as well",
    );
    open(&s, "D:\\Backups\\quick clean outside versions.furl");
    s.app.new_version();
    create_view(&s).add_ready("D:\\Projects\\Harbour", true, Default::default());
    create_view(&s).create();
    s.wait_for(|| s.app.ui.modal());
    r.check(asks(&s), "another version asks as well");
    s.click("leave-out");
    r.check(finished(&s).starts_with("Furled in"), "and goes on");
    open(&s, "D:\\Backups\\quick clean outside.zip");
    s.app.add_to_archive(vec!["D:\\Projects\\Brand new".into()], None);
    s.wait_for(|| asks(&s));
    r.check(asks(&s) && job_view(&s).is_some(), "so does what is added to an archive");
    s.click("include");
    s.wait_for(|| !s.app.working());
    r.check(!s.app.ui.modal() && s.app.view_as::<ArchiveView>().is_some(), "after which the archive is shown again");
    let none = command(&["--create-here", "D:\\Projects\\quick clean"]);
    none.advance(0.6);
    r.check(
        finished(&none).starts_with("Furled in") && !none.app.ui.modal(),
        "nobody is asked if there are no such links",
    );
}

/// Archives that keep what was in them before.
/// The image of a disk in an archive opens where it lies.
fn images(r: &Report) {
    r.section("Images of disks in archives");
    let s = stage();
    let facts = || s.app.view().unwrap().value();
    let title = || s.app.view().unwrap().title();
    let listed = || {
        let (model, view) = (s.app.model().unwrap(), archive(&s));
        view.list().rows().iter().map(|&id| model.name(id).to_string()).collect::<Vec<_>>()
    };
    let activate = |name: &str| {
        let i = listed().iter().position(|x| x == name).unwrap_or_else(|| panic!("{name} isn't in the list"));
        s.app.ui.layout_now();
        let r = archive(&s).list().row_rect(i);
        s.click_with(point(r.x + 60.0, r.centre().y), 2, Mods::default());
    };
    let settle = |name: &str| {
        s.wait_for(|| title() == name && s.app.model().is_some() && !s.app.is_opening());
        s.advance(0.4);
    };
    let path = "D:\\Backups\\quick clean whole pc, versions.furl";
    let around = "quick clean whole pc, versions.furl";

    open(&s, path);
    r.check(
        listed() == ["Disk with C.vhdx"] && facts().contains("Your files are in this disk image. Double-click it"),
        format!("whoever sees nothing but an image reads what to do: {}", facts()),
    );
    r.check(shows(&s, "look-inside"), "and there is a button for it");
    let recent = || s.app.settings.borrow().recent.iter().map(|x| x.path.clone()).collect::<Vec<_>>();
    let before = recent();
    s.click("look-inside");
    settle("Disk with C.vhdx");
    r.check(facts() == "VHDX: 2,615 files, 227.2 MB", format!("the image opens in the same window: {}", facts()));
    r.check(s.app.last_work.borrow().destination == PathBuf::new(), "and nothing is extracted for that");
    r.check(!shows(&s, "look-inside") && !facts().contains("Your files"), "what was said before is gone");
    r.check(recent() == before, "it is no archive of its own in the list of the start page");
    r.check(
        !enabled(&s, "add") && !shows(&s, "versions") && enabled(&s, "up"),
        "it can't be changed, and there is a way up",
    );
    unfurl_menu(&s);
    r.check(item_enabled(&s, "Unfurl to \"Disk with C\\\""), "the folder for what is in it is called like the image");
    escape(&s);

    // everything goes as in any archive
    archive(&s).browse("docs/guides", true);
    s.advance(0.3);
    r.check(listed().contains(&"Lighting.md".to_string()), "people can look around");
    archive(&s).search("lighting");
    s.advance(0.3);
    r.check(listed() == ["Lighting.md"], "and search");
    activate("Lighting.md");
    s.wait_for(|| !s.app.working());
    let inner = Path::new(path).join("Disk with C.vhdx");
    let work = || s.app.last_work.borrow().clone();
    r.check(
        work().archive == inner && work().kind == JobKind::Extract && work().which.len() == 1,
        "a file in it opens",
    );
    s.advance(0.3);
    archive(&s).search("");
    s.app.extract_into(Vec::new(), String::new(), "D:\\x".into(), "all".into());
    r.check(finished(&s).starts_with("Unfurled in") && work().archive == inner, "all of it can be unfurled");
    s.click("done");
    s.advance(0.3);
    r.check(title() == "Disk with C.vhdx", "and then the image is there again");

    // the way back
    archive(&s).browse("", true);
    s.advance(0.3);
    s.key(key::BACK);
    settle(around);
    let row = || archive(&s).list().selection().len();
    r.check(
        listed() == ["Disk with C.vhdx"] && row() == 1,
        "the way up leads back to the archive, and to the image in it",
    );
    s.key(key::ENTER);
    settle("Disk with C.vhdx");
    r.check(true, "Enter opens it again");
    escape(&s);
    settle(around);
    escape(&s); // what is selected
    escape(&s);
    r.check(s.app.view_as::<HomeView>().is_some(), "Escape leads back as well, and then to the start page");

    // an older version
    open(&s, path);
    s.app.show_version(Some(3));
    s.wait_for(|| s.app.model().is_some_and(|m| m.info().version == 3));
    s.advance(0.4);
    activate("Disk with C.vhdx");
    settle("Disk with C.vhdx");
    let files = s.app.model().unwrap().info().files;
    r.check(
        facts().starts_with("Version 3 from ") && files < 2615,
        format!("the image is that of the version on the screen: {}", facts()),
    );
    escape(&s);
    settle(around);
    r.check(facts().starts_with("Version 3 from "), "which is still there afterwards");

    // what takes long, and what doesn't work
    open(&s, "D:\\Backups\\whole pc, odd disks.furl");
    r.check(
        !shows(&s, "look-inside") && facts().contains("Your files are in these disk images"),
        "with several, nobody knows which one",
    );
    let before = listed();
    activate("Slow disk.vhdx");
    s.advance(0.3);
    r.check(
        title() == "Slow disk.vhdx" && s.app.is_opening() && !enabled(&s, "extract") && enabled(&s, "up"),
        "a large one shows that it is being opened, and the way back is there",
    );
    escape(&s);
    s.advance(0.3);
    r.check(!s.app.is_opening() && listed() == before && enabled(&s, "extract"), "nobody has to wait for it");
    s.advance(2.5);
    r.check(title() == "whole pc, odd disks.furl", "and it doesn't come up later");
    activate("Strange.vhdx");
    s.wait_for(|| s.app.ui.modal());
    let said = top(&s).map_or(String::new(), |w| format!("{} {}", w.label(), w.value()));
    r.check(
        said.starts_with("Furl can't look into Strange.vhdx") && said.contains("You can still unfurl the whole image."),
        format!("an image that Furl can't read says so: {said}"),
    );
    r.check(title() == "whole pc, odd disks.furl" && listed() == before, "the archive is still there");
    s.click("unfurl-image");
    s.advance(0.1);
    let (model, work) = (s.app.model().unwrap(), s.app.last_work.borrow().clone());
    let which = work.which.iter().map(|&i| model.archive().unwrap().entries()[i as usize].path.clone());
    r.check(which.collect::<Vec<_>>() == ["Strange.vhdx"] && s.app.working(), "and can be unfurled from there");
    s.app.cancel_job();
    s.wait_for(|| !s.app.working());
    s.advance(0.3);
    activate("Closed disk.vhdx");
    settle("Closed disk.vhdx");
    r.check(
        facts().contains("Furl can't read files on ReFS drives."),
        format!("a drive of another kind says so: {}", facts()),
    );
    activate("1 Data (ReFS).img");
    s.advance(0.3);
    let said = top(&s).map_or(String::new(), |w| format!("{} {}", w.label(), w.value()));
    r.check(
        said.starts_with("Furl can't look into this drive") && !s.app.working(),
        format!("nobody gets all of it in a temporary folder by a double-click: {said}"),
    );
    escape(&s);

    // Only in Furl's own archives.
    open(&s, "D:\\Backups\\whole pc.zip");
    r.check(!shows(&s, "look-inside") && !facts().contains("Your files"), "in others it is a file like any other");
}

fn versions(r: &Report) {
    lost_state(r);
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
    r.check(!shows(&s, "versions"), "archives of most other kinds have none");
    open(&s, "D:\\Backups\\quick clean versions.zpaq");
    r.check(
        facts().starts_with("ZPAQ: ") && facts().contains(", 14 versions packed to "),
        "those of ZPAQ do, and say how many",
    );
    sheet();
    r.check(
        count() == 14 && enabled(&s, "open-version") && enabled(&s, "compare-versions"),
        "they can be opened and compared",
    );
    r.check(!shows(&s, "new-version") && !shows(&s, "delete-versions"), "but none can be added or deleted");
    s.key(key::DELETE);
    r.check(!s.app.working() && shows(&s, "versions-sheet"), "also not with a key");
    s.key(key::DOWN);
    s.key(key::ENTER);
    settle(13);
    r.check(facts().starts_with("Version 13 from ") && !enabled(&s, "add"), "an older one opens");
    r.check(s.find("add").unwrap().tooltip() == "ZPAQ archives are read-only", "and says that nothing can be added");
    escape(&s);
    settle(14);
    let doubt = "The password is not correct, or \"a_1.zpaq\" is missing.";
    let why = Error::new(Errc::WrongPassword, doubt, "a_2.zpaq");
    s.app.ui.open(password_dialog("a_2.zpaq", &why, |_| {}, || {}));
    r.check(
        top(&s).is_some_and(|w| w.value().contains(doubt)),
        "a question for the password says what else can be wrong",
    );
    escape(&s);
    open(&s, "D:\\Backups\\Harbour.furl");
    sheet();
    r.check(
        shows(&s, "versions-sheet") && s.app.ui.find("version-list").is_none() && enabled(&s, "new-version"),
        "an archive without versions offers to begin with them",
    );
    escape(&s);
    // Comparing two versions of a large archive takes a while.
    open(&s, "D:\\Backups\\slow versions.furl");
    sheet();
    let button = || s.find("compare-versions").unwrap().as_a::<Button>().unwrap().text();
    let line = || s.find("versions-sheet").unwrap().value();
    let before = (button(), line());
    s.click("compare-versions");
    s.click("compare-versions");
    s.advance(0.4);
    r.check(
        s.app.comparing() && button() == "Cancel" && line() == "Comparing these versions...",
        "a comparison that takes long says so, and a double click does not stop it",
    );
    s.click("compare-versions");
    s.advance(0.1);
    r.check(!s.app.comparing() && (button(), line()) == before && enabled(&s, "compare-versions"), "it can be stopped");
    s.click("compare-versions");
    escape(&s);
    r.check(!s.app.ui.modal() && !s.app.comparing(), "and nobody goes on with it when the list is closed");
    let path = "D:\\Backups\\quick clean versions.furl";
    open(&s, path);
    r.check(facts().contains(", 14 versions packed to "), "one that keeps them says how many");
    s.focus("versions");
    s.key(key::SPACE);
    s.advance(0.3);
    r.check(
        count() == 14 && has_focus(&s, "version-list") && row(0).starts_with("Version 14, currently open, "),
        "the list starts with the latest one, which is on screen",
    );
    r.check(
        row(5).contains(", 2 could not be read")
            && row(10).contains("Before the move")
            && row(2).contains("no new data"),
        "and says what is special about a version",
    );
    r.check(enabled(&s, "open-version") && enabled(&s, "delete-versions"), "one of them can be opened and deleted");

    // What has changed
    let compare = || {
        s.click("compare-versions");
        s.wait_for(|| s.app.ui.find("versions-sheet").is_none());
        s.advance(0.3);
    };
    let changes = || {
        s.find("change-list").map(|list| {
            let list = list.as_a::<ChangeList>().unwrap();
            (0..list.count()).map(|i| list.row_label(i)).collect::<Vec<_>>()
        })
    };
    compare();
    let since_last = changes().unwrap_or_default();
    let has = |all: &[String], what: &str| all.iter().any(|x| x.starts_with(what));
    r.check(
        has(&since_last, "New, ") && has(&since_last, "Changed, ") && since_last.iter().any(|x| x.contains(" before")),
        "Changes says which files are different from the version before",
    );
    let choice = s.find("show-changes").unwrap();
    let choices: Vec<String> = choice.items().map(|i| choice.item(i).name).collect();
    choice.select_item(1);
    s.advance(0.3);
    let new = changes().unwrap_or_default();
    r.check(
        choices[..2] == [format!("All {}", since_last.len()), format!("{} new", new.len())]
            && new.len() < since_last.len()
            && new.iter().all(|x| x.starts_with("New, ")),
        format!("or only some of them: {choices:?}"),
    );
    choice.select_item(0);
    s.advance(0.3);
    r.check(changes().unwrap_or_default() == since_last, "and then all of them again");
    // on a drive, what somebody has made himself comes first, and what nobody can look into is no file that has changed
    {
        let s = stage();
        open(&s, "D:\\Backups\\quick clean whole pc, drives, versions.furl");
        s.click("versions");
        s.advance(0.3);
        s.click("compare-versions");
        s.wait_for(|| s.app.ui.find("changes-sheet").is_some());
        s.advance(0.3);
        let rows = || {
            let list = s.find("change-list").unwrap();
            let list = list.as_a::<ChangeList>().unwrap();
            (0..list.count()).map(|i| list.row_label(i)).collect::<Vec<_>>()
        };
        let choice = s.find("show-changes").unwrap();
        let (own, name) = (rows(), choice.item(0).name);
        let is_own = |x: &String| x.contains(", Users/Anna/Documents/");
        r.check(
            name == format!("Your files: {}", own.len()) && !own.is_empty() && own.iter().all(is_own),
            format!("the changes on a drive begin with a person's own files: {name}"),
        );
        choice.select_item(1);
        s.advance(0.3);
        let all = rows();
        r.check(
            all.len() > 2 * own.len() && all.starts_with(&own) && !all[own.len()..].iter().any(is_own),
            format!("and all others are one click away, behind them: {}", all.len()),
        );
        let says = s.find("changes-sheet").unwrap().value();
        r.check(
            says.contains("Furl can't look into 4 Archive (BitLocker)") && !all.iter().any(|x| x.contains("BitLocker")),
            "a locked drive is named, and nothing is claimed about it",
        );
    }
    // names that are too long for the list
    let wide = s.size();
    s.resize(size(420.0, 640.0));
    s.advance(0.3);
    {
        let list = s.find("change-list").unwrap();
        let list = list.as_a::<ChangeList>().unwrap();
        let cut = (0..list.count()).find(|&row| !list.row_tooltip(row).is_empty()).unwrap();
        list.reveal_row(cut, true);
        s.hover_at(list.row_rect(cut).centre());
        s.advance(1.0);
        let path = list.tooltip().lines().next().unwrap_or_default().to_string();
        r.check(!path.is_empty() && list.row_label(cut).contains(&path), format!("a long path shows in full: {path}"));
    }
    s.resize(wide);
    s.advance(0.3);
    s.click("back-to-versions");
    s.advance(0.3);
    r.check(
        shows(&s, "versions-sheet") && s.app.model().is_some_and(|m| m.archive().is_some()) && selected() == 1,
        "and leads back to the versions",
    );
    s.focus("version-list");
    let one_more = || _ = s.key_with(key::DOWN, Mods { shift: true, ..Default::default() });
    one_more();
    one_more();
    s.key(key::DOWN);
    one_more();
    r.check(selected() == 2 && enabled(&s, "compare-versions"), "two of them can be compared");
    let these = || {
        let list = list();
        let list = list.as_a::<VersionList>().unwrap();
        (0..list.count()).filter(|&i| list.selected(i)).collect::<Vec<_>>()
    };
    let before = these();
    compare();
    s.click("back-to-versions");
    s.advance(0.3);
    r.check(before.len() == 2 && before[0] > 1 && these() == before, "and they are still selected afterwards");
    s.focus("version-list");
    one_more();
    r.check(selected() == 3 && !enabled(&s, "compare-versions"), "but not three");
    escape(&s);
    sheet();
    (0..13).for_each(|_| _ = s.key(key::DOWN));
    r.check(!enabled(&s, "compare-versions"), "and the first one has none before it");
    escape(&s);
    sheet();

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
    r.check(row(4).starts_with("Version 10, currently open, ") && list().item(4).selected, "the list starts there now");
    escape(&s);
    escape(&s);
    settle(14);
    r.check(info().version == 14 && facts().contains("14 versions"), "Escape goes back to the latest one");
    escape(&s);
    r.check(s.app.view_as::<HomeView>().is_some(), "and then to the start page");
    // two backups whose names only differ at the end
    let long =
        |day: u32| format!("D:\\Backups\\{}\\Backup of {} 2026-12-{day}.furl", "year/".repeat(9), "work ".repeat(20));
    for path in [long(29), long(30), "D:\\short.furl".into()] {
        let recent = s.app.settings.borrow().recent[0].clone();
        s.app.settings.borrow_mut().recent.insert(0, Recent { path: path.into(), ..recent });
    }
    s.app.show_home();
    s.advance(0.6);
    let list = s.find("recent").unwrap();
    let list = list.as_a::<RecentList>().unwrap();
    s.hover_at(list.row_rect(1).centre());
    s.advance(1.0);
    r.check(list.tooltip() == long(30), "whoever points at a long name sees all of it, and where it is");
    s.hover_at(list.row_rect(0).centre());
    s.advance(1.0);
    r.check(list.tooltip().is_empty(), "but nothing covers the list if there is room for the name");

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
            && *said.borrow() == "Cancelled. The archive is unchanged."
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
        summary == "Version 15. New or changed files total 882 KB. The archive grew by 3.1 KB",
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
    r.check(note.contains("Earlier versions won't change"), "nobody has to be afraid of deleting one");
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
            && s.find("keep-versions").unwrap().label()
                == "Keep versions. ZIP doesn't support versions. Use .furl instead.",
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
    r.check(job_view(&s).unwrap().summary().contains(" before compression, "), "and told like any new archive");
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
    odd_names(r);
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
    let says = || (s.find("extract").unwrap().as_a::<Button>().unwrap().text(), s.rect_of("add").x);
    let for_one = says();
    s.focus("files");
    s.key_with(key::DOWN, Mods::SHIFT);
    s.key_with(key::DOWN, Mods::SHIFT);
    unfurl_menu(&s);
    r.check(one && item_enabled(&s, "Unfurl 3 selected to..."), "or what is selected in it");
    s.key(key::ESCAPE);
    let for_three = says();
    s.key(key::ESCAPE);
    s.advance(0.3);
    let for_all = says();
    r.check(
        [&for_one.0[..], &for_three.0, &for_all.0] == ["Unfurl 1", "Unfurl 3", "Unfurl all"],
        format!("the button says how much that is: {}, {}, {}", for_one.0, for_three.0, for_all.0),
    );
    r.check(for_one.1 == for_all.1 && for_three.1 == for_all.1, "and the others stay where they are");

    // Only to be read
    open(&s, "D:\\Backups\\Harbour.vhdx");
    r.check(
        facts() == "VHDX: 2,615 files, 227.2 MB"
            && !enabled(&s, "add")
            && tooltip("add") == "Disk images are read-only",
        format!("a disk image can't be changed either, and nothing in it is packed: {}", facts()),
    );
    open(&s, "D:\\Backups\\Harbour.rar");
    let why = "RAR 5 archives are read-only";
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
    // What is there already is only replaced by something of the same sort, and only then somebody has to say so.
    let real = std::env::temp_dir().join(format!("furl-replaces-{}", std::process::id()));
    std::fs::create_dir_all(real.join("docs")).unwrap();
    for (path, sort, asks) in
        [(real.join("docs"), "folder", true), (real.join("no folder").join("docs"), "file", false)]
    {
        let s = stage();
        open(&s, "D:\\Backups\\Harbour.furl");
        s.app.add_to_archive(vec![path], None);
        let question = top(&s).map_or(String::new(), |w| w.label());
        r.check(
            question.starts_with("Replace \"docs\"") == asks,
            format!("a {sort} called like a folder in there: \"{question}\""),
        );
        s.app.cancel_job();
        s.wait_for(|| !s.app.working());
    }
    std::fs::remove_dir_all(&real).unwrap();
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
        tooltip("add") == "This TAR.GZ archive is read-only" && !enabled(&s, "add"),
        "a single archive that cannot be changed does not speak for its kind",
    );
    open(&s, "D:\\Backups\\empty.rar");
    r.check(facts() == "RAR 5: no files", "an empty one does not ask for files");

    // Testing: only checksums can tell that the contents are right.
    let verdict = |path: &str| {
        open(&s, path);
        s.click("test");
        finished(&s);
        let outcome = job_view(&s).map_or(String::new(), |v| v.outcome());
        s.advance(0.3);
        s.click("done");
        s.advance(0.3);
        outcome
    };
    r.check(
        verdict("D:\\Backups\\quick.rar").starts_with("No problems found. 2,615 files checked in "),
        "an archive with checksums is checked",
    );
    let warning = "This archive has no checksums. Furl can't verify file contents.";
    r.check(
        verdict("D:\\Backups\\quick.tar").starts_with("Furl could read all the files. 2,615 files read in ")
            && verdict("D:\\Backups\\quick.iso").ends_with(warning),
        "one without is read, and that is what it says",
    );
    r.check(
        verdict("D:\\Backups\\quick damaged.zip")
            == "This archive is damaged. Successfully checked: 2,614 files. 1 file is damaged.",
        "a damaged one is called that, with what is left and what is not",
    );
    let foreign = verdict("D:\\Backups\\quick foreign.7z");
    r.check(
        foreign.starts_with("This archive could not be tested. ") && foreign.ends_with(" files could not be tested."),
        "one that is packed in a way that Furl does not know is neither damaged nor in order",
    );
    r.check(
        verdict("D:\\Backups\\quick mixed.zip")
            == "Some files could not be tested. Successfully checked: 2,614 files. 1 file could not be tested."
            && verdict("D:\\Backups\\quick damaged mixed.zip")
                == "This archive is damaged. Successfully checked: 2,613 files. 1 file is damaged.",
        "a file with another password is not called damaged, and does not count as such",
    );
    let one = verdict("D:\\Backups\\quick foreign mixed.zip");
    r.check(
        one.starts_with("Some files could not be tested. Successfully checked: 1 file. 2,614 files "),
        format!("if a single file could be tested, that is some of them: {one}"),
    );
    let failing = verdict("D:\\Backups\\quick damaged failing.zip");
    r.check(failing.contains(DISK_FAILS), "and that the disk is to blame");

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
            && torn.label().ends_with("in Harbour. Some files may be missing or damaged.")
            && s.find("show").is_some()
            && s.find("done").is_some(),
        "what came out of a damaged archive can be looked at, with a warning",
    );
    s.click("done");
    s.advance(0.3);
    let kept = unfurl("D:\\Backups\\quick clean torn kept.zip");
    r.check(
        kept.headline() == "Not everything was extracted" && kept.label().ends_with(OLDER_ONES_STAY),
        "nobody takes older files for what has come out of it",
    );
    s.click("done");
    s.advance(0.3);
    let joined = unfurl("D:\\Backups\\quick clean joined.tar");
    r.check(
        joined.headline().starts_with("Unfurled in ") && joined.label().contains(MORE_BEHIND),
        "people hear that there are more files behind the end of a TAR archive",
    );
    s.click("done");
    s.advance(0.3);
    let half = unfurl("D:\\Backups\\quick clean torn half.zip");
    r.check(
        half.label().ends_with(PART_RECOVERED) && s.find("show").is_some(),
        "the part of a file whose end is missing can be looked at",
    );
    s.click("done");
    s.advance(0.3);
    let hopeless = unfurl("D:\\Backups\\quick clean torn hopeless.zip");
    r.check(
        hopeless.headline() == "Not everything was extracted"
            && hopeless.label().ends_with(NOTHING_RECOVERED)
            && s.find("show").is_none(),
        "if nothing has come out of it, nobody is sent to look for that",
    );
    s.click("done");
    s.advance(0.3);
    let cut = unfurl("D:\\Backups\\quick clean torn hopeless cut.zip");
    r.check(
        cut.label().contains(END_IS_MISSING) && cut.label().ends_with(NOTHING_RECOVERED),
        "if the end is missing, people hear that they have to fetch it again",
    );
    s.click("done");
    s.advance(0.3);
    r.check(s.app.view_as::<ArchiveView>().is_some() && !enabled(&s, "add"), "and leads back to it");
    let damaged = unfurl("D:\\Backups\\quick clean damaged.furl");
    r.check(
        damaged.headline() == "Not everything was extracted"
            && damaged.outcome().ends_with(", extracted to Harbour. 1 file was skipped.")
            && damaged.skipped().starts_with("04 Fog signal.flac")
            && s.find("show").is_some(),
        "and if it is known which files are lost, they are named",
    );
    s.click("done");
    s.advance(0.3);
    let failing = unfurl("D:\\Backups\\quick clean damaged failing.furl");
    r.check(
        failing.headline() == "Not everything was extracted" && failing.label().contains(DISK_FAILS),
        "if the disk is to blame, people hear what to do now",
    );
    s.click("done");
    s.advance(0.3);
    let forgetful = unfurl("D:\\Backups\\quick clean forgetful.furl");
    r.check(
        forgetful.headline().starts_with("Unfurled in ") && forgetful.label().contains(MEMORY_FAILS),
        "if the memory seems to be faulty, all files are there, and people hear how to test it",
    );
    s.click("done");
    s.advance(0.3);
    let sound = unfurl("D:\\Backups\\quick clean.zip");
    r.check(
        sound.headline().starts_with("Unfurled in ")
            && sound.label().starts_with("Done in ")
            && sound.outcome().ends_with(", extracted to Harbour"),
        "a sound one is unfurled, and the line under it explains that",
    );
    s.click("done");
    s.advance(0.3);
    let again = unfurl("D:\\Backups\\quick clean again.furl");
    r.check(
        again.headline().starts_with("Unfurled in ")
            && again.outcome().contains(", extracted to Harbour.\n")
            && again.outcome().ends_with(" of them were there already"),
        format!("and how many of its files were there already: {}", again.outcome()),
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
    let of_furl = ["Format: Furl, version 1, ", "Level: Balanced", "Created: ", "Duplicates: ", "Compression methods"];
    r.check(
        info_has("D:\\Backups\\Harbour.furl", &of_furl, &[])
            && info_has(
                "D:\\Backups\\Harbour.rar",
                &["Format: RAR 5 (read-only)"],
                &["Level: ", "Created: ", "Duplicates: ", "version", "Compression methods"],
            )
            && info_has(
                "D:\\Backups\\Harbour.zip",
                &["Format: ZIP", "Comment: ", "Compression methods"],
                &["read-only", "Level: "],
            ),
        "the info dialog leaves out what an archive does not have",
    );

    // Errors and passwords
    open(&s, "D:\\Backups\\strange.rar");
    let dialog = top(&s).unwrap();
    r.check(
        dialog.label() == "strange.rar could not be opened"
            && dialog.value() == "Furl doesn't support this archive's compression method.",
        "something that nobody can read is explained",
    );
    s.key(key::ESCAPE);
    open(&s, "D:\\Backups\\broken cut.furl");
    let said = top(&s).unwrap().value();
    r.check(said.ends_with(&format!("is damaged. {END_IS_MISSING}")), format!("and what can be done about it: {said}"));
    s.key(key::ESCAPE);
    s.app.open_archive(Path::new("D:\\Backups\\locked.zip"));
    s.wait_for(|| session_path(&s).ends_with("locked.zip") && s.app.model().is_some());
    s.advance(0.3);
    let is_locked = || s.app.model().is_some_and(|m| m.info().locked);
    r.check(
        !s.app.ui.modal() && is_locked() && facts().ends_with(", protected"),
        "a ZIP archive with a password shows what is in it without asking",
    );
    s.app.test_archive();
    s.wait_for(|| s.app.ui.modal());
    s.key(key::ESCAPE);
    s.advance(0.3);
    r.check(!s.app.working() && is_locked(), "whoever does not know the password can still look around");
    s.app.test_archive();
    s.wait_for(|| s.app.ui.modal());
    s.type_in("wrong");
    s.key(key::ENTER);
    s.advance(0.3);
    s.wait_for(|| s.app.ui.modal());
    r.check(!s.app.working() && is_locked(), "a wrong password is asked for again");
    s.type_in("furl");
    s.key(key::ENTER);
    s.wait_for(|| s.app.working());
    r.check(!is_locked(), "and after the right one, the test goes on by itself");
    s.wait_for(|| !s.app.working());
    s.app.open_archive(Path::new("D:\\Backups\\locked.zip"));
    s.wait_for(|| s.app.model().is_some());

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

/// The switch in the settings, and what it does to a window that is open.
/// Names that Windows takes for the same, and a file with the name of a folder.
fn alike(r: &Report) {
    r.section("Names that are nearly the same");
    let s = stage();
    let list = || archive(&s);
    let there = || {
        let model = s.app.model().unwrap();
        let row = |id| (model.name(id).to_string(), model.node(id).folder, model.node(id).files);
        list().list().rows().into_iter().map(row).collect::<Vec<_>>()
    };
    let is = |rows: &[(&str, bool, u32)]| {
        let there = there();
        let same = there.iter().map(|(name, folder, files)| (&name[..], *folder, *files)).eq(rows.iter().copied());
        if !same {
            r.note(format!("{there:?}"));
        }
        same
    };
    open(&s, "D:\\Backups\\alike.zip");
    r.check(
        is(&[("Docs", true, 2), ("notes", true, 1), ("notes", false, 0), ("Report.txt", false, 0)]),
        "\"Docs\" and \"docs\" are one folder, as they will be on the disk",
    );
    list().browse("docs", true);
    r.check(is(&[("a.txt", false, 0), ("b.txt", false, 0)]), "both spellings lead into it");
    list().browse("", true);

    // what is asked, and what the engine is told
    let delete = |row: usize| {
        s.focus("files");
        list().list().select_only(row);
        s.key(key::DELETE);
        let text = top(&s).map_or(String::new(), |w| w.value());
        *s.app.last_work.borrow_mut() = Default::default();
        s.click("yes");
        let asked = s.app.last_work.borrow().remove.clone();
        s.wait_for(|| !s.app.working() && s.app.model().is_some_and(|m| m.archive().is_some()));
        s.advance(0.3);
        (text, asked)
    };
    let (text, asked) = delete(0);
    r.check(
        text.contains("2 files (") && asked == ["Docs/"],
        format!("who deletes that folder is told about all of its files: \"{text}\", {asked:?}"),
    );
    let (text, asked) = delete(0);
    r.check(
        asked == ["notes/"] && is(&[("notes", false, 0), ("Report.txt", false, 0)]),
        format!("of a folder and a file with the same name the folder goes and the file stays: \"{text}\", {asked:?}"),
    );
    open(&s, "D:\\Other\\alike.zip");
    let (text, asked) = delete(2);
    r.check(
        asked == ["notes"] && is(&[("Docs", true, 2), ("notes", true, 1), ("Report.txt", false, 0)]),
        format!("or the other way round: \"{text}\", {asked:?}"),
    );

    // "REPORT.TXT" takes the place of "Report.txt"
    for (name, asks) in [("Report.txt", true), ("REPORT.TXT", true), ("Reports.txt", false)] {
        let s = stage();
        open(&s, "D:\\Backups\\alike quick.zip");
        open(&s, "D:\\Third\\alike.zip");
        s.app.add_to_archive(vec![PathBuf::from("D:\\x").join(name)], None);
        let question = top(&s).map_or(String::new(), |w| w.label());
        r.check(
            question.starts_with(&format!("Replace \"{name}\"")) == asks && s.app.working() != asks,
            format!("adding {name}: \"{question}\""),
        );
        s.app.cancel_job();
        s.wait_for(|| !s.app.working());
    }
}

/// Lists that take longer than a frame: whatever is done before they are there belongs to them, or to nothing.
fn late_rows(r: &Report) {
    r.section("Rows that come late");
    let s = stage();
    let view = || archive(&s);
    let ready = || s.wait_for(|| !view().working());
    let names = || {
        let (view, model) = (view(), s.app.model().unwrap());
        view.list().selection().into_iter().map(|id| model.name(id).to_string()).collect::<Vec<_>>()
    };
    let all = 40_000;
    let look_for = |text: &str| {
        s.focus("search");
        s.key_with(key::of('A'), Mods::CTRL);
        s.type_in(text);
    };
    let begin = || {
        s.app.show_home();
        open(&s, "D:\\Backups\\many.zip");
        ready();
        s.app.ui.layout_now();
    };
    begin();
    r.check(view().list().count() == all, "all of them are listed");

    look_for("item 3999");
    let old = view().list().count() == all && view().working();
    s.key(key::DOWN);
    r.check(old && names().is_empty() && has_focus(&s, "search"), "the arrow key chooses nothing of the old rows");
    ready();
    r.check(
        names() == ["item 03999.txt"] && has_focus(&s, "files"),
        format!("but the first result, once it is there: {:?}", names()),
    );
    look_for("item 0000");
    s.key(key::DOWN);
    s.type_in("1");
    ready();
    r.check(names().is_empty() && has_focus(&s, "search"), "unless somebody has gone on typing");

    // a click on a row that is about to go
    let row = |n: usize| {
        s.app.ui.layout_now();
        let r = view().list().row_rect(n);
        point(r.x + 60.0, r.centre().y)
    };
    begin();
    look_for("item 3999");
    s.click_at(row(2));
    let clicked = names();
    ready();
    r.check(
        clicked == ["item 00002.txt"] && names().is_empty() && view().list().selected_count() == 0,
        "what cannot be seen any more is not selected any more",
    );
    unfurl_menu(&s);
    r.check(named(&s, "Unfurl here").is_some(), "so the menu speaks of everything");
    escape(&s);
    begin();
    look_for("item 3999");
    s.right_click_at(row(2));
    let offered = named(&s, "Unfurl selected here").is_some();
    ready();
    let before = s.app.last_work.borrow().which.len();
    choose(&s, "Unfurl selected here");
    s.advance(0.3);
    r.check(
        offered && !s.app.working() && job_view(&s).is_none() && s.app.last_work.borrow().which.len() == before,
        "\"selected\" in a menu never becomes everything",
    );

    // the same place after the file has been read again
    begin();
    view().list().scroll_to(1200.0, true);
    s.app.let_go(Path::new("D:\\Backups\\many.zip"));
    s.app.reload_archive("");
    s.wait_for(|| s.app.model().is_some_and(|m| m.archive().is_some()) && !view().working());
    let now = view().list().scroll_offset();
    r.check(now == 1200.0, format!("a list that is read again stays where it was: {now}"));
}
fn compact(r: &Report) {
    r.section("Compact UI");
    let s = stage();
    open(&s, "D:\\Backups\\quick clean.furl");
    s.advance(0.5);
    let list = || s.find("files").unwrap();
    let look = || {
        let (size, list) = (s.size(), list());
        let widths = list.as_a::<ArchiveList>().unwrap().widths();
        [vec![size.w * s.scale(), size.h * s.scale()], widths, vec![s.scale(), list.rect().w, list.rect().h]]
    };
    let same = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.01);
    let high = |r: Rect| r.h * s.scale();
    let before = look();
    s.app.show_settings();
    s.advance(0.3);
    r.check(!is_on(&s, "compact") && high(s.find("ok").unwrap().rect()) == 32.0, "it is off until somebody wants it");
    s.click("compact");
    s.advance(0.3);
    let after = look();
    r.check(is_on(&s, "compact") && s.app.settings.borrow().compact, "the switch is in the settings");
    r.check(same(&after[0], &before[0]), "the window stays as large as it is");
    r.check(
        high(s.find("ok").unwrap().rect()) == 25.0 && high(list().item(0).rect) == 25.0,
        "what is open changes at once: buttons and rows are lower",
    );
    r.check(after[2][2] > 1.2 * before[2][2], "and more of them fit");
    r.check(same(&after[1], &before[1]), "columns are remembered as they would be otherwise");
    s.click("compact");
    s.advance(0.3);
    let back = look();
    r.check((0..3).all(|i| same(&back[i], &before[i])), "without it everything is where it was");

    let small = |compact: bool| {
        let s = Stage::new(Setup { compact, ..Default::default() }).unwrap();
        s.app.run_command_line(&["--extract-here".into(), "D:\\Backups\\quick clean.furl".into()]);
        let size = s.app.small_size();
        s.resize(size);
        finished(&s);
        (size.w * s.scale(), size.h * s.scale(), s.app.small_size() == size)
    };
    let (normal, compact) = (small(false), small(true));
    r.check(compact.0 < 0.8 * normal.0 && compact.1 < 0.8 * normal.1, "the small window is smaller as well");
    r.check(compact.2, "and has room for the result");
}

/// The language can be changed at any time, and all that is on the screen changes with it.
fn languages(r: &Report) {
    r.section("Languages");
    let s = stage();
    open(&s, "D:\\Backups\\quick clean.furl");
    let choose = |i: usize| {
        s.app.show_settings();
        s.advance(0.3);
        s.click("language");
        s.advance(0.2);
        let menu = top(&s).unwrap();
        let names: Vec<String> = menu.items().map(|i| menu.item(i).name).collect();
        menu.invoke_item(i);
        s.advance(0.5);
        names
    };
    let button = |tag: &str| s.find(tag).unwrap().as_a::<Button>().unwrap().text();
    let (english, chinese) = (button("extract"), Language::Chinese.name());
    let names = choose(2);
    r.check(names[1..] == ["English", chinese], "each has its own name in the list, whatever is spoken now");
    r.check(s.app.settings.borrow().language == Some(Language::Chinese), "the choice is in the settings");
    r.check(
        button("extract") == "\u{89e3}\u{538b}\u{5168}\u{90e8}" && english == "Unfurl all",
        "the archive that is open speaks it at once",
    );
    r.check(button("ok") == "\u{5b8c}\u{6210}", "and so do the settings, which stay open");
    s.key(key::ESCAPE);
    s.advance(0.3);
    s.app.show_home();
    s.advance(0.3);
    r.check(button("open").contains('\u{6253}'), "as well as all that comes later");
    // what goes to the disk is the same for everybody, and is no number of files
    let names = ["photos", "... .zip"].map(folder_name);
    r.check(names == ["photos files", "Archive"], format!("folders are called as in English: {names:?}"));
    let question = |start: &dyn Fn()| {
        start();
        s.advance(0.1);
        s.app.ask_to_stop();
        s.advance(0.3);
        let title = top(&s).map_or(String::new(), |w| w.label());
        escape(&s);
        s.app.cancel_job();
        s.wait_for(|| !s.app.working());
        title
    };
    open(&s, "D:\\Backups\\Harbour clean.furl");
    let title = question(&|| s.app.test_archive());
    let rest = title.replace("Harbour clean.furl", "");
    r.check(
        rest.len() > 3 && !rest.contains(|c: char| c.is_ascii_alphabetic()),
        format!("a question is one sentence: {title}"),
    );
    // the page for a new archive changes as well, and keeps what has been typed
    s.app.show_create(Vec::new());
    s.advance(0.3);
    s.click("name");
    s.key_with(key::of('A'), Mods::CTRL);
    s.type_in("Typed");
    choose(1);
    s.key(key::ESCAPE);
    s.advance(0.3);
    r.check(
        text_of(&s, "add-files") == "Add files" && text_of(&s, "name") == "Typed",
        format!("the page for a new archive: {}, {}", text_of(&s, "add-files"), text_of(&s, "name")),
    );
    s.app.show_home();
    s.advance(0.3);
    s.key(key::ESCAPE);
    s.advance(0.3);
    r.check(button("open") == "Open archive", "and back again");
}

/// Buttons and menus have room for their words, in the narrowest window, at every scale and in both looks.
fn labels(r: &Report) {
    r.section("Labels");
    let s = Stage::new(Setup::default()).unwrap();
    let signs =
        include_str!("../gfx/icons.rs").split("Icon(0x").skip(1).map(|rest| u16::from_str_radix(&rest[..4], 16));
    let boxes =
        signs.map(|code| Icon(code.unwrap())).filter(|&icon| s.text.icon(icon).is_some_and(|sign| sign.index == 0));
    let boxes: Vec<String> = boxes.map(|icon| format!("{:X}", icon.0)).collect();
    if !boxes.is_empty() {
        r.note(format!("empty boxes: {boxes:?}"));
    }
    r.check(boxes.is_empty(), "the icon font of this Windows has all signs");
    // What has to end in an ellipsis in the normal look: long names.
    let long = RefCell::new(BTreeSet::new());
    let looks = [1.0, 1.25, 1.5, 1.75, 2.0].map(|scale| (scale, false)).into_iter().chain([(1.0, true), (1.5, true)]);
    let looks = looks.map(|(scale, compact)| (scale, compact, Language::English));
    let looks = looks.chain([(1.0, false, Language::Chinese), (1.5, true, Language::Chinese)]);
    for (scale, compact, language) in looks {
        let window = size(760.0 * if compact { density::NARROWEST } else { 1.0 }, 520.0);
        let s = Stage::new(Setup { scale, compact, language, size: window, ..Default::default() }).unwrap();
        let (seen, cut) = (RefCell::new(BTreeSet::new()), RefCell::new(BTreeSet::new()));
        let look = || {
            for (text, fits) in s.labels() {
                if !fits {
                    cut.borrow_mut().insert(text.clone());
                }
                seen.borrow_mut().insert(text);
            }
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
        s.more.updates.tell(PretendUpdates::news());
        wait_and_look();
        // By keyboard, which scrolls to it first.
        s.focus("get-update");
        s.key(key::ENTER);
        wait_and_look();
        s.click("update-now");
        wait_and_look();
        s.more.updates.stage(Step::Failed, 0.0, "");
        wait_and_look();
        s.key(key::ESCAPE);
        s.advance(0.3);
        s.more.updates.from_installer.set(false);
        s.focus("get-update");
        s.key(key::ENTER);
        wait_and_look();
        // The banner comes with a new view at once. It was made for a copy of the installer, or is made for one that has none.
        for installed in [false, true] {
            s.key(key::ESCAPE);
            s.key(key::ESCAPE);
            s.app.put_update_off();
            s.more.updates.from_installer.set(installed);
            s.app.forget_later();
            s.app.show_home();
            wait_and_look();
        }
        s.click("banner-update");
        wait_and_look();
        s.more.updates.stage(Step::Failed, 0.0, "");
        wait_and_look();
        let (seen, cut) = (seen.borrow(), cut.borrow());
        if !cut.is_empty() {
            r.note(format!("cut off: {cut:?}"));
        }
        let expected = [
            "Furl files",
            "Furl",
            "Unfurl all",
            "Unfurl 16 selected to \"quick clean\\\"",
            "Show in folder",
            "TAR.BZ2",
            "Check for updates",
            "Update",
            "Update now",
            "Later",
            "What's new",
            "Cancel",
            "Try again",
            "Open download page",
        ];
        // with a number in it, a text is another one
        let known = expected.into_iter().filter(|text| language == Language::English || !text.contains('"'));
        let missing: Vec<&str> = known.map(words::of).filter(|&text| !seen.contains(text)).collect();
        if !missing.is_empty() {
            r.note(format!("never seen: {missing:?}"));
        }
        let look = if compact { " in the compact look" } else { "" };
        let what = format!("{} labels fit at {} %{look}", seen.len(), scale * 100.0);
        r.check(cut.is_empty() && missing.is_empty(), format!("{what}, in {}", language.code()));
        if language != Language::English {
            continue; // other words are long there
        }
        let mut long = long.borrow_mut();
        let now = s.text.cut_off.borrow();
        if compact {
            let more: Vec<&String> = now.difference(&long).collect();
            if !more.is_empty() {
                r.note(format!("cut off: {more:?}"));
            }
            r.check(more.is_empty(), "and no words end earlier than otherwise");
        } else {
            long.extend(now.iter().cloned());
        }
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
                && others.tooltip()
                    == "Turn on “Open .furl files with Furl” or “Show Furl in the right-click menu” first",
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
        let tip = "This affects everyone who uses this PC. Windows will ask for permission.";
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
    let offer = "Windows will ask for permission. Furl will restart after the update.";
    let version = PretendUpdates::news().latest;
    let checks = |s: &Stage| s.more.updates.checks.get();
    let tell = |s: &Stage, stage: Step, progress: f64, message: &str| {
        s.more.updates.stage(stage, progress, message);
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
        r.check(!early && checks(&s) == 1, "Furl looks a few seconds after the start");
        tell(&s, Step::Current, 0.0, "");
        r.check(
            !shows(&s, "update") && s.app.ui.strip().is_none() && !s.app.ui.modal(),
            "and keeps quiet when there is nothing",
        );
        // the next one, right after that
        let next = stage();
        *next.app.settings.borrow_mut() = Settings::from_json(&s.app.settings.borrow().to_json());
        next.app.show_home();
        next.app.look_for_updates();
        next.advance(6.0);
        r.check(checks(&next) == 1, "it does so at every start");
        // by hand, before it has come to that
        let s = stage();
        s.app.show_home();
        s.app.look_for_updates();
        s.app.check_for_updates();
        tell(&s, Step::Current, 0.0, "");
        s.advance(6.0);
        r.check(checks(&s) == 1, "but not when somebody has just done so by hand");
        // at work: first with the mouse, then with a job
        let s = stage();
        s.app.show_create(Vec::new());
        s.app.look_for_updates();
        for i in 0..80 {
            s.advance(0.1);
            s.hover_at(point(300.0 + (i % 2) as f32 * 3.0, 300.0));
        }
        let moving = checks(&s);
        create_view(&s).add_ready("D:\\x\\Harbour", true, Default::default());
        s.app.draft_or_new().borrow_mut().folder = "C:\\".into();
        create_view(&s).create();
        s.advance(5.0);
        let working = (s.app.working(), checks(&s));
        finished(&s);
        s.advance(2.5);
        r.check(
            (moving, working, checks(&s)) == (0, (true, 0), 1),
            "it waits until nobody is at work and no job is running",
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
        let downloads = || s.more.updates.downloads.get();
        let installs = || s.more.updates.installs.get();
        s.app.show_home();
        s.app.put_update_off();
        s.focus("open");
        s.more.updates.tell(PretendUpdates::news());
        s.advance(0.3);
        let button = s.find("update").unwrap();
        let reachable = s.app.ui.tab_order().iter().any(|w| w.is(&*button));
        r.check(
            button.visible()
                && button.tooltip() == format!("Furl {version} is available")
                && reachable
                && has_focus(&s, "open")
                && !s.app.ui.modal(),
            "after \"Later\" a new version is a button in the title bar, and nothing else happens",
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
            s.more.updates.cancels.get() == 1
                && s.app.ui.modal()
                && text_of(&s, "update-now") == "Update now"
                && enabled(&s, "update-now"),
            "Escape cancels it and leaves the sheet open",
        );

        click(&s, "update-now");
        s.more.updates.deaf.set(true);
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
        s.more.updates.deaf.set(false);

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
        s.more.updates.starts.set(false);
        click(&s, "update-now");
        tell(&s, Step::Ready, 1.0, "");
        r.check(
            installs() == 1
                && text_of(&s, "update-now") == "Try again"
                && line(&s) == "Windows did not start the installer. Try again.",
            "an installer that does not start is told in the same way, and Furl stays open",
        );

        s.more.updates.starts.set(true);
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
        s.more.updates.tell(news);
        s.advance(0.5);
        click(&s, "banner-news");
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
                && s.more.updates.downloads.get() == 0,
            "long notes can be read with the arrow and page keys",
        );
    }
    {
        // There is a newer number, but it is not what it should be. The sentence is all there is to see.
        let s = stage();
        let state = || s.find("update-state").unwrap().label();
        let mut doubtful = PretendUpdates::news();
        doubtful.stage = Step::Failed;
        doubtful.message =
            format!("Furl couldn't verify the signature for version {version}. Do not install this update.");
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
        s.more.updates.tell(doubtful.clone());
        s.advance(0.2);
        r.check(
            !shows(&s, "update")
                && s.app.ui.strip().is_none()
                && !shows(&s, "get-update")
                && shows(&s, "check-updates")
                && state() == doubtful.message,
            "a version that is not signed is never offered",
        );
        tell(&s, Step::Current, 0.0, "");
        r.check(state() == "Furl is up to date" && shows(&s, "check-updates"), "Furl is up to date");
        s.more.updates.tell(PretendUpdates::news());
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
        s.more.updates.from_installer.set(false);
        s.app.show_home();
        s.more.updates.tell(PretendUpdates::news());
        s.advance(0.5);
        click(&s, "banner-news");
        let told = line(&s).starts_with("This copy of Furl can't update automatically");
        let offered = text_of(&s, "update-now") == "Open download page";
        click(&s, "update-now");
        r.check(
            told && offered
                && *s.host.page.borrow() == s.more.updates.page()
                && !s.app.ui.modal()
                && s.more.updates.downloads.get() == 0,
            "a copy that cannot replace itself opens the download page instead",
        );
    }
    {
        let s = stage();
        s.more.updates.tell(PretendUpdates::news());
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
        let wait = "Wait for Furl to finish the current task.";
        let off = !button.enabled() && button.tooltip() == wait && line(&s) == wait;
        click(&s, "update-now");
        r.check(
            s.app.working() && busy && off && s.more.updates.downloads.get() == 0 && s.app.ui.modal(),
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

/// The line in the settings with which somebody gets Furl Backup.
fn furl_backup(r: &Report) {
    r.section("Furl Backup");
    let says = |s: &Stage| s.find("backup-state").unwrap().label();
    let open = || {
        let s = stage();
        s.app.show_settings();
        s.advance(0.4);
        s
    };
    let click = |s: &Stage| {
        s.focus("get-backup");
        s.key(key::ENTER);
        s.advance(0.3);
    };
    let its = |s: &Stage| s.more.updates.for_backup.borrow().clone();
    let tell = |s: &Stage, stage: Step, progress: f64, message: &str| {
        its(s).unwrap().stage(stage, progress, message);
        s.advance(0.3);
    };
    {
        let s = open();
        s.advance(5.0);
        r.check(
            text_of(&s, "get-backup") == "Install" && says(&s).is_empty() && its(&s).is_none(),
            "nothing happens by itself",
        );
        click(&s);
        let it = its(&s).unwrap();
        r.check(
            it.checks.get() == 1 && says(&s) == "Looking for the installer...",
            "one click looks for the installer",
        );
        it.tell(PretendUpdates::news());
        s.advance(0.3);
        r.check(it.downloads.get() == 1, "downloads it");
        tell(&s, Step::Downloading, 0.42, "");
        r.check(
            says(&s) == "Downloading Furl 9.1.0 with Furl Backup... 42%" && text_of(&s, "get-backup") == "Cancel",
            "and says which version that is",
        );
        s.app.update_now();
        r.check(s.more.updates.downloads.get() == 0, "no update begins beside it");
        tell(&s, Step::Ready, 1.0, "");
        r.check(it.installs.get() == 1 && says(&s).starts_with("Installing..."), "and starts it");
        // somebody says no
        tell(&s, Step::Ready, 1.0, "Furl Backup wasn't installed.");
        r.check(
            says(&s) == "Furl Backup wasn't installed." && text_of(&s, "get-backup") == "Try again",
            "whoever says no to Windows reads that, and can try again",
        );
        click(&s);
        r.check(it.installs.get() == 2 && it.downloads.get() == 1, "without another download");
    }
    {
        let s = open();
        click(&s);
        tell(&s, Step::Failed, 0.0, "The connection was interrupted.");
        r.check(
            says(&s) == "The connection was interrupted." && text_of(&s, "get-backup") == "Try again",
            "what went wrong",
        );
        click(&s);
        its(&s).unwrap().tell(PretendUpdates::news());
        s.advance(0.3);
        tell(&s, Step::Downloading, 0.1, "");
        click(&s);
        let it = its(&s).unwrap();
        r.check(it.cancels.get() == 1 && text_of(&s, "get-backup") == "Install", "a download can be cancelled");
        tell(&s, Step::Ready, 1.0, "");
        r.check(it.installs.get() == 0, "and nothing is installed after that");
        s.host.others.set(true);
        click(&s);
        r.check(
            it.installs.get() == 0 && says(&s).starts_with("Another Furl window is still working."),
            "nor while another window works",
        );
    }
    {
        let s = open();
        s.more.updates.tell(PretendUpdates::news());
        s.advance(0.3);
        r.check(
            says(&s) == "This also updates Furl to 9.1.0.",
            "if Furl is updated along with it, people read that before",
        );
        // it comes from elsewhere meanwhile
        *s.host.backup.borrow_mut() = Some("C:\\x\\FurlBackup.exe".into());
        s.app.updates_changed();
        s.advance(0.3);
        r.check(text_of(&s, "get-backup") == "Open" && says(&s).is_empty(), "if it's there already, it can be opened");
        click(&s);
        r.check(s.host.opened.borrow().ends_with("FurlBackup.exe") && its(&s).is_none(), "and that's all that happens");
    }
    {
        let s = open();
        s.more.updates.from_installer.set(false);
        s.app.updates_changed();
        s.advance(0.3);
        r.check(says(&s).starts_with("This copy of Furl isn't installed."), "a copy that isn't installed says so");
        click(&s);
        r.check(s.host.page.borrow().contains("example.com") && its(&s).is_none(), "and leads to the download page");
    }
    {
        let s = stage();
        *s.host.backup.borrow_mut() = Some("C:\\x\\FurlBackup.exe".into());
        s.app.run_command_line(&["--updated", "--backup", "0"].map(Into::into));
        s.advance(1.5);
        r.check(
            s.host.opened.borrow().ends_with("FurlBackup.exe") && !s.app.ui.modal(),
            "when it's installed, it opens",
        );
        for (code, says) in
            [("536870913", "correct the permissions"), ("536870914", "Rename this folder"), ("1", "Restart your PC")]
        {
            let s = stage();
            s.app.run_command_line(&["--updated", "--backup", code].map(Into::into));
            s.advance(0.5);
            let text = s.app.ui.top().map_or(String::new(), |d| d.value());
            r.check(
                text.contains(says) && s.host.opened.borrow().as_os_str().is_empty(),
                format!("if it doesn't start: {text}"),
            );
        }
    }
}
/// The banner under the title bar that tells of a new version, and what it must not do to whoever is at work.
fn update_banner(r: &Report) {
    r.section("The banner of an update");
    let news = PretendUpdates::news;
    let name = format!("Furl {} is available", news().latest);
    let there = |s: &Stage| s.app.ui.strip().is_some();
    let view = |s: &Stage| {
        s.app.ui.layout_now();
        s.app.ui.view().unwrap().rect()
    };
    let told = |s: &Stage| {
        s.more.updates.tell(news());
        s.advance(0.5);
    };
    let click = |s: &Stage, tag: &str| {
        s.click(tag);
        s.advance(0.4);
    };
    {
        let s = stage();
        let said = listen(&s);
        s.app.show_home();
        s.focus("open");
        s.advance(8.0); // the ribbon on the start page lies still
        let (before, order) = (view(&s), s.app.ui.tab_order().len());
        s.more.updates.tell(news());
        // It takes its room step by step, and the view gives it exactly that.
        let (mut last, mut steps) = (before.y, 0);
        let mut smooth = true;
        for _ in 0..20 {
            s.advance(1.0 / 60.0);
            let now = view(&s);
            smooth &= now.y >= last && now.bottom() == before.bottom() && now.w == before.w;
            steps += u32::from(now.y > last);
            last = now.y;
        }
        let banner = s.app.ui.strip().unwrap();
        r.check(
            smooth && steps > 5 && banner.rect().bottom() == last && banner.rect().y == before.y,
            format!("the view makes room for it in {steps} small steps, {} in all", last - before.y),
        );
        s.advance(0.5);
        r.check(
            !s.host.dirty.get() && s.host.wake.get() == f64::INFINITY,
            "then nothing moves and nothing is drawn any more",
        );
        r.check(
            banner.label().starts_with(&name) && *said.borrow() == banner.label() && !shows(&s, "update"),
            "it is said once, and the button in the title bar would say the same",
        );
        let buttons = ["banner-news", "banner-update", "banner-later"].map(|tag| (text_of(&s, tag), shows(&s, tag)));
        r.check(
            buttons
                == [("What's new", true), ("Update now", true), ("Later", true)].map(|(text, on)| (text.into(), on))
                && s.app.ui.tab_order().len() == order + 3
                && has_focus(&s, "open")
                && !s.app.ui.modal(),
            "it has three buttons that the keyboard reaches as well, and leaves the focus where it is",
        );
        click(&s, "banner-news");
        r.check(top(&s).is_some_and(|w| w.label() == name), "\"What's new\" opens the sheet");
        escape(&s);
        r.check(!s.app.ui.modal() && there(&s), "Escape closes that, and the banner is still there");
        click(&s, "banner-later");
        let button = shows(&s, "update") && s.app.settings.borrow().update_put_off > 0;
        s.advance(0.5);
        r.check(
            !there(&s) && button && view(&s) == before && s.app.ui.tab_order().len() == order + 1,
            "\"Later\" puts everything back to where it was, and leaves a small button",
        );
        s.app.show_create(Vec::new());
        s.advance(3.0);
        r.check(!there(&s) && shows(&s, "update"), "it does not come back in this window");
        click(&s, "update");
        click(&s, "update-later");
        r.check(!s.app.ui.modal() && !there(&s), "nor after the sheet");
    }
    {
        let s = stage();
        open(&s, "D:\\Backups\\Harbour.furl");
        let list = archive(&s).list().rect();
        s.hover_at(point(300.0, 300.0));
        s.more.updates.tell(news());
        for i in 0..40 {
            s.advance(0.1);
            s.hover_at(point(300.0 + (i % 2) as f32 * 3.0, 300.0));
        }
        let moving = !there(&s) && !shows(&s, "update");
        s.press_at(point(300.0, 300.0));
        s.advance(4.0);
        let held = !there(&s);
        s.app.ui.mouse_up(&MouseEvent { at: point(300.0, 300.0), ..Default::default() });
        s.advance(0.8);
        let soon = !there(&s);
        s.advance(0.8);
        r.check(
            moving && held && soon && there(&s) && archive(&s).list().rect().bottom() == list.bottom(),
            "nothing moves while the mouse is moved or a button held, only a second after that",
        );
        // in the other direction
        let s = stage();
        open(&s, "D:\\Backups\\Harbour.furl");
        s.focus("files");
        s.more.updates.tell(news());
        for _ in 0..12 {
            s.key(key::DOWN);
            s.advance(0.3);
        }
        let typing = !there(&s);
        s.advance(1.3);
        r.check(typing && there(&s) && has_focus(&s, "files"), "nor while somebody uses the keyboard");
        let e = MouseEvent { at: s.app.ui.strip().unwrap().rect().centre(), ..Default::default() };
        s.app.ui.mouse_move(&e);
        let still = s.app.ui.hands_rest(0.5);
        s.advance(1.0);
        s.app.ui.mouse_move(&e); // Windows says this when something has moved under the pointer
        r.check(!still && s.app.ui.hands_rest(0.5), "a pointer that stays where it is does not count");
    }
    {
        let s = stage();
        let said = listen(&s);
        open(&s, "D:\\Backups\\Harbour.furl");
        told(&s);
        let line = || s.app.ui.strip().unwrap().label().replace(&format!("{name}. "), "");
        s.focus("banner-update");
        s.key(key::ENTER);
        s.advance(0.1);
        s.more.updates.stage(Step::Downloading, 0.42, "");
        let high = s.app.ui.strip().unwrap().rect();
        s.advance(0.2);
        r.check(
            s.more.updates.downloads.get() == 1
                && line() == "Downloading... 42%"
                && *said.borrow() == "Downloading"
                && !s.app.ui.modal()
                && text_of(&s, "banner-later") == "Cancel"
                && has_focus(&s, "banner-later")
                && !shows(&s, "banner-update")
                && s.app.ui.strip().unwrap().rect() == high,
            "\"Update now\" downloads at once, and the banner shows how far it is",
        );
        s.key(key::ENTER);
        s.advance(0.2);
        r.check(
            s.more.updates.cancels.get() == 1
                && there(&s)
                && has_focus(&s, "banner-later")
                && line().starts_with("Windows will"),
            "\"Cancel\" stops it and leaves the banner",
        );
        click(&s, "banner-update");
        s.more.updates.stage(Step::Failed, 0.0, "The connection was interrupted.");
        s.advance(0.2);
        r.check(
            text_of(&s, "banner-update") == "Try again"
                && line() == "The connection was interrupted."
                && *said.borrow() == line(),
            "a failure is told there, together with a way to try again",
        );
        click(&s, "banner-update");
        s.host.others.set(true);
        s.more.updates.stage(Step::Ready, 1.0, "");
        s.advance(0.2);
        let waits = line().starts_with("Another Furl window") && s.more.updates.installs.get() == 0;
        s.host.others.set(false);
        click(&s, "banner-update");
        let reopen = s.app.settings.borrow().reopen.clone();
        r.check(
            waits
                && s.more.updates.installs.get() == 1
                && s.more.updates.downloads.get() == 3
                && line() == "Installing...",
            "it waits for other windows, and then installs without a second download",
        );
        r.check(reopen == Some(session_path(&s)), "the archive that is open is remembered for afterwards");
        s.more.updates.stage(Step::Ready, 1.0, "The update was not installed.");
        s.advance(0.2);
        r.check(
            line() == "The update was not installed." && text_of(&s, "banner-update") == "Try again",
            "whoever does not let Windows install it can change their mind",
        );
        // as the installer does it
        let after = stage();
        let said = listen(&after);
        after.app.settings.borrow_mut().reopen = reopen;
        after.app.run_command_line(&["--updated".into()]);
        after.wait_for(|| after.app.model().is_some());
        after.advance(0.3);
        r.check(
            session_path(&after) == session_path(&s)
                && *said.borrow() == format!("Furl has been updated to {}.", Version::current())
                && after.app.settings.borrow().reopen.is_none(),
            "after the update the same archive is open again, and only this once",
        );
        s.app.show_home();
        s.advance(0.2);
        click(&s, "banner-update");
        r.check(s.app.settings.borrow().reopen.is_none(), "from the start page Furl comes back to the start page");
    }
    {
        let s = stage();
        told(&s);
        r.check(!there(&s), "without a view there is no place for it yet");
        s.app.show_create(Vec::new());
        s.hover_at(point(200.0, 200.0));
        let at_once = there(&s);
        create_view(&s).add_ready("D:\\x\\Harbour", true, Default::default());
        s.app.draft_or_new().borrow_mut().folder = "C:\\".into();
        create_view(&s).create();
        s.advance(0.4);
        let during = job_view(&s).is_some() && !there(&s) && shows(&s, "update");
        finished(&s);
        s.advance(0.4);
        let after = !there(&s) && shows(&s, "update");
        s.app.show_home();
        s.advance(0.4);
        r.check(
            at_once && during && after && there(&s) && !shows(&s, "update"),
            "it comes with a new view at once, leaves a job the whole window, and is back afterwards",
        );
    }
    {
        // Files are taken out of an archive, which takes a moment and has no page of its own.
        let s = stage();
        let said = Rc::new(RefCell::new(Vec::new()));
        let to = said.clone();
        s.app.ui.on_message.set_with(move |text: &str| to.borrow_mut().push(text.to_string()));
        open(&s, "D:\\Backups\\quick clean.zip");
        told(&s);
        let label = s.app.ui.strip().unwrap().label();
        s.app.delete_from_archive(vec!["src".into()]);
        let working = s.app.working();
        s.advance(0.05);
        let same = s.app.ui.strip().unwrap().label() == label && enabled(&s, "banner-update");
        s.wait_for(|| !s.app.working());
        s.advance(0.5);
        let heard = said.borrow().iter().filter(|x| x.contains("Windows will ask") || x.contains("Wait for")).count();
        r.check(
            working && same && there(&s) && heard == 1,
            "a job that only takes a moment changes nothing about it, and nobody hears of it again",
        );
    }
    {
        // Each archive that somebody opens is a start of its own.
        let start = |put_off: u64, path: Option<&str>| {
            let s = stage();
            s.app.settings.borrow_mut().update_put_off = put_off;
            let arguments: Vec<_> = path.iter().map(Into::into).collect();
            s.app.run_command_line(&arguments);
            s.app.look_for_updates();
            s.wait_for(|| path.is_none() || s.app.model().is_some());
            s.advance(5.0);
            told(&s);
            (checks_of(&s), there(&s), shows(&s, "update"))
        };
        let (now, day, path) = (crate::base::format::now(), 864_000_000_000, Some("D:\\Backups\\Harbour.furl"));
        r.check(
            start(now, path) == (1, false, true) && start(now, None) == (1, true, false),
            "who has said \"Later\" is left alone with archives, and is asked again when Furl itself is opened",
        );
        r.check(start(now - day, path) == (1, true, false) && start(0, path) == (1, true, false), "for one day");
        let s = command(&["--extract-here", "D:\\Backups\\Harbour.furl"]);
        s.app.look_for_updates();
        finished(&s);
        s.advance(6.0);
        told(&s);
        r.check(checks_of(&s) == 0 && !there(&s) && !shows(&s, "update"), "a window for one task never tells of it");
    }
    {
        // the narrowest window, and a copy that cannot replace itself
        let s = Stage::new(Setup { size: size(760.0, 520.0), ..Default::default() }).unwrap();
        s.more.updates.from_installer.set(false);
        s.app.show_home();
        told(&s);
        let page = text_of(&s, "banner-update") == "Open download page";
        click(&s, "banner-update");
        r.check(
            page && *s.host.page.borrow() == s.more.updates.page() && !there(&s) && s.more.updates.downloads.get() == 0,
            "a copy that cannot replace itself opens the download page",
        );
    }
}
fn checks_of(s: &Stage) -> u32 {
    s.more.updates.checks.get()
}
