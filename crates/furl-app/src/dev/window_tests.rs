//! The parts of the self-test that need a window: input, frame, drag and drop, screen readers, and with the real engine what
//! ends up on the disk.
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use furl_engine::{Format, StopToken, find_format};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
use windows::Win32::System::StationsAndDesktops::*;
use windows::Win32::System::SystemServices::{MK_LBUTTON, MK_RBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetPriorityClass, GetProcessTimes, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
    PROCESS_CREATION_FLAGS, SetPriorityClass,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::WindowsProgramming::QueryThreadCycleTime;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, BSTR, w};

use super::pretend_updates::PretendUpdates;
use super::selftest::{Report, photograph};
use crate::base::format;
use crate::base::geom::*;
use crate::core::app::App;
use crate::core::archive_model::{ArchiveModel, Column, Node, NodeId, ROOT, Sort};
use crate::core::job::wait_for_all;
use crate::core::names::{Query, compare_names};
use crate::core::settings::ThemeChoice;
use crate::shell::drag_drop::{DropCalls, drag_data, drop_target, dropped_files};
use crate::shell::platform;
use crate::shell::window::{Options, Window};
use crate::ui::host::{DragOut, Host};
use crate::ui::list::List;
use crate::ui::text_field::TextField;
use crate::ui::widget::{Mods, Widget, WidgetExt, key};
use crate::update::updates::Changed;
use crate::update::{Stage as Step, Updates};
use crate::views::View;
use crate::views::archive_view::ArchiveView;
use crate::views::create_view::CreateView;
use crate::views::home_view::HomeView;
use crate::views::job_view::JobView;

const FAKE: bool = cfg!(feature = "mock");
/// `wanted`: whether a test is to be run, by its name.
/// These have windows of their own.
const APART: [(&str, fn(&Report, &Options)); 2] = [("two-windows", two_windows), ("desktop", other_desktop)];

/// These share one window, but each can be run without the others.
fn together<'a>() -> Vec<(&'static str, fn(&Test<'a>))> {
    // The long run needs the fake engine: its archives with a million entries, its slow jobs, its failures.
    let fake: &[(&str, fn(&Test<'a>))] = &[
        ("basics", Test::basics),
        ("navigation", Test::navigation),
        ("sorting", Test::sorting),
        ("searching", Test::searching),
        ("selecting", Test::selecting),
        ("creating", Test::creating),
        ("extracting", Test::extracting),
        ("changing", Test::changing_all),
        ("passwords", Test::passwords),
        ("opening", Test::opening_files),
        ("dragging", Test::dragging),
        ("resizing", Test::resizing),
        ("themes", Test::themes),
        ("device", Test::device_loss),
        ("scales", Test::scales),
        ("accessibility", Test::accessibility),
        ("million", Test::million),
        ("pace", Test::pace),
        ("idling", Test::idling),
        ("slips", Test::slips),
        ("closing", Test::closing),
    ];
    let real: &[(&str, fn(&Test<'a>))] = &[
        ("basics", Test::basics),
        ("real-files", Test::real_work),
        ("themes", Test::themes),
        ("device", Test::device_loss),
        ("scales", Test::scales),
    ];
    if FAKE { fake } else { real }.to_vec()
}
/// All but what has to be asked for.
pub fn names() -> Vec<&'static str> {
    let apart = APART.iter().map(|t| t.0).filter(|_| FAKE);
    apart.chain(together().iter().map(|t| t.0)).collect()
}
pub fn run<'a>(r: &'a Report, software: bool, wanted: &dyn Fn(&str) -> bool) {
    let options = Options { software, ..Default::default() };
    for (name, test) in APART {
        if FAKE && wanted(name) {
            test(r, &options);
        }
    }
    if FAKE && wanted("pickers") {
        pickers(r);
    }
    let tests: Vec<_> = together::<'a>().into_iter().filter(|t| wanted(t.0)).collect();
    if tests.is_empty() {
        return;
    }
    let t = Test::new(r, options);
    if r.check(t.window.is_some(), "the window opens") {
        tests.iter().for_each(|test| (test.1)(&t));
    }
}

thread_local!(static MADE: RefCell<Option<Rc<PretendUpdates>>> = const { RefCell::new(None) });
/// The app's updates, for a test to play with.
fn pretended(changed: Changed) -> Rc<dyn Updates> {
    let updates = PretendUpdates::new(changed, false);
    MADE.set(Some(updates.clone()));
    updates
}

fn at_pixel(p: POINT) -> LPARAM {
    LPARAM(((p.y & 0xFFFF) << 16 | (p.x & 0xFFFF)) as isize)
}
fn rect_of_window(window: HWND) -> RECT {
    let mut r = RECT::default();
    _ = unsafe { GetWindowRect(window, &mut r) };
    r
}
fn cpu_seconds() -> f64 {
    let (mut created, mut ended, mut kernel, mut user) = Default::default();
    _ = unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut ended, &mut kernel, &mut user) };
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)) as f64;
    (ticks(kernel) + ticks(user)) / 1e7
}
fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Posted after input, to see when that has been handled.
const MARK: u32 = WM_APP + 77;
struct Test<'a> {
    r: &'a Report,
    window: Option<Rc<Window>>,
    updates: Rc<PretendUpdates>,
    settings: PathBuf,
    /// The longest time that the window was deaf, in seconds, and to which message.
    longest: Cell<(f64, u32)>,
    marks_sent: Cell<usize>,
    marks_seen: Cell<usize>,
    /// Windows was told that the program is over.
    ended: Cell<bool>,
}
impl Drop for Test<'_> {
    fn drop(&mut self) {
        if let Some(window) = self.window.take() {
            window.app().close();
        }
        _ = std::fs::remove_file(&self.settings);
    }
}
impl<'a> Test<'a> {
    fn new(r: &'a Report, options: Options) -> Self {
        let settings = std::env::temp_dir().join(format!("furl-selftest-{}.json", std::process::id()));
        _ = std::fs::remove_file(&settings);
        let (file, updates) = (Some(settings.clone()), Some(pretended as fn(Changed) -> Rc<dyn Updates>));
        let window = Window::create(Options { test: true, settings: file, updates, ..options });
        let updates = MADE.take().unwrap_or_else(|| PretendUpdates::new(Box::new(|| {}), false));
        let (longest, marks_sent, marks_seen, ended) = Default::default();
        let test = Self { r, window, updates, settings, longest, marks_sent, marks_seen, ended };
        if test.window.is_some() {
            test.app().run_command_line(&[]);
            test.window().show(SW_SHOWNOACTIVATE);
            test.pause(0.3);
        }
        test
    }

    // ---- driving

    fn window(&self) -> &Rc<Window> {
        self.window.as_ref().unwrap()
    }
    fn app(&self) -> &Rc<App> {
        self.window().app()
    }
    fn hwnd(&self) -> HWND {
        self.window().handle()
    }
    fn view<V: View>(&self) -> Option<Rc<V>> {
        self.app().view_as()
    }
    fn archive(&self) -> Rc<ArchiveView> {
        self.view().expect("an archive is shown")
    }
    fn model(&self) -> std::sync::Arc<ArchiveModel> {
        self.app().model().expect("an archive is open")
    }
    fn session<T>(&self, f: impl FnOnce(&crate::core::app::Session) -> T) -> Option<T> {
        self.app().session.borrow().as_ref().map(|s| f(s))
    }
    fn folder(&self) -> String {
        self.session(|s| s.folder.borrow().clone()).unwrap_or_default()
    }
    fn modal(&self) -> bool {
        self.app().ui.modal()
    }
    fn working(&self) -> bool {
        self.app().working()
    }
    fn find(&self, tag: &str) -> Rc<dyn Widget> {
        self.app().ui.layout_now();
        self.app().ui.find(tag).unwrap_or_else(|| panic!("no widget is called {tag}"))
    }
    fn has(&self, tag: &str) -> bool {
        self.app().ui.find(tag).is_some()
    }

    fn post(&self, message: u32, w: usize, l: LPARAM) {
        _ = unsafe { PostMessageW(Some(self.hwnd()), message, WPARAM(w), l) };
    }
    fn send(&self, message: u32, w: usize, l: LPARAM) -> isize {
        unsafe { SendMessageW(self.hwnd(), message, Some(WPARAM(w)), Some(l)) }.0
    }
    /// Handles messages for a while, noting the longest time the window was deaf.
    fn pause(&self, seconds: f64) {
        self.until(seconds, || false);
    }
    fn until(&self, at_most: f64, done: impl Fn() -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs_f64(at_most);
        while !done() {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            let wait = (left.as_millis() as u32 + 1).min(50);
            unsafe { MsgWaitForMultipleObjectsEx(None, wait, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
            let mut m = MSG::default();
            while unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() {
                let before = Instant::now();
                unsafe {
                    _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
                let took = before.elapsed().as_secs_f64();
                if took > self.longest.get().0 {
                    self.longest.set((took, m.message));
                }
                match m.message {
                    MARK => self.marks_seen.set(m.wParam.0),
                    WM_QUIT => self.ended.set(true),
                    _ => {}
                }
                if done() {
                    return true;
                }
                if Instant::now() >= end {
                    return false; // an animation keeps the queue from ever being empty
                }
            }
        }
        true
    }
    /// Returns once everything posted so far has been handled, however busy the machine is.
    fn settle(&self) {
        let want = self.marks_sent.get() + 1;
        self.marks_sent.set(want);
        self.post(MARK, want, LPARAM(0));
        self.until(10.0, || self.marks_seen.get() >= want);
    }
    fn to_pixels(&self, p: Point) -> POINT {
        let s = self.app().ui.scale();
        POINT { x: (p.x * s).round() as i32, y: (p.y * s).round() as i32 }
    }
    fn pixels(&self, p: Point) -> LPARAM {
        at_pixel(self.to_pixels(p))
    }
    fn on_screen(&self, p: Point) -> LPARAM {
        let mut at = self.to_pixels(p);
        _ = unsafe { ClientToScreen(self.hwnd(), &mut at) };
        at_pixel(at)
    }
    fn click_times(&self, p: Point, times: u32) {
        let at = self.pixels(p);
        self.post(WM_MOUSEMOVE, 0, at);
        for _ in 0..times {
            self.post(WM_LBUTTONDOWN, MK_LBUTTON.0 as usize, at);
            self.post(WM_LBUTTONUP, 0, at);
        }
        self.settle();
        if times > 1 {
            // or the next click would count on
            std::thread::sleep(Duration::from_millis(unsafe { GetDoubleClickTime() }.into()));
        }
    }
    fn click_at(&self, p: Point) {
        self.click_times(p, 1);
    }
    fn click(&self, tag: &str) -> bool {
        self.app().ui.layout_now();
        match self.app().ui.find(tag).filter(|w| w.visible() && w.enabled()) {
            Some(w) => self.click_at(w.rect().centre()),
            None => return self.r.check(false, format!("there is a {tag} to click")),
        }
        true
    }
    /// Without Ctrl, Shift and Alt, whatever somebody holds at this moment who works on this PC: a new program begins with that.
    fn key(&self, vk: u16) {
        _ = unsafe { SetKeyboardState(&[0; 256]) };
        self.post(WM_KEYDOWN, vk.into(), LPARAM(1));
        self.post(WM_KEYUP, vk.into(), LPARAM(0xC000_0001));
        self.settle();
    }
    /// Posted messages carry no Ctrl or Alt state, so combinations go to the tree directly.
    fn chord(&self, vk: u16, mods: Mods) {
        self.app().ui.key_down(&crate::ui::widget::KeyEvent::with(vk, mods));
        self.settle();
    }
    fn type_in(&self, text: &str) {
        text.encode_utf16().for_each(|c| self.post(WM_CHAR, c.into(), LPARAM(1)));
        self.settle();
    }
    fn open_within(&self, path: impl AsRef<Path>, at_most: f64) -> Option<Rc<ArchiveView>> {
        let path = path.as_ref();
        self.app().open_archive(path);
        self.until(at_most, || {
            self.view::<ArchiveView>().is_some()
                && self.session(|s| s.path == path) == Some(true)
                && self.app().model().is_some()
                && !self.modal()
        });
        self.pause(0.35);
        self.view()
    }
    fn open(&self, path: impl AsRef<Path>) -> Option<Rc<ArchiveView>> {
        self.open_within(path, 60.0)
    }
    fn name_at(&self, row: usize) -> String {
        self.model().name(self.archive().list().node_at(row)).into()
    }
    fn row_at(&self, i: usize, x: f32) -> Point {
        self.app().ui.layout_now();
        let r = self.archive().list().row_rect(i);
        point(r.x + x, r.centre().y)
    }
    fn row(&self, i: usize) -> Point {
        self.row_at(i, 60.0)
    }
    /// Presses a caption button the way the mouse does: down outside the client area, up with the mouse captured.
    fn press_caption(&self, tag: &str, code: u32) {
        let p = self.find(tag).rect().centre();
        self.post(WM_NCMOUSEMOVE, code as usize, self.on_screen(p));
        self.post(WM_NCLBUTTONDOWN, code as usize, self.on_screen(p));
        self.post(WM_LBUTTONUP, 0, self.pixels(p));
        self.settle();
    }
    /// Waits for the result of the job. Returns its headline.
    fn finished(&self, at_most: f64) -> String {
        self.until(at_most, || self.view::<JobView>().is_some_and(|v| v.finished()));
        self.view::<JobView>().map_or("no job".into(), |v| v.headline())
    }
    fn extract(&self, to: impl Into<PathBuf>, what: &str) {
        self.app().extract_into(Vec::new(), String::new(), to.into(), what.into());
    }

    // ---- tests

    fn basics(&self) {
        let (r, app, hwnd) = (self.r, self.app(), self.hwnd());
        r.section("Window");
        let quiet = unsafe { GetForegroundWindow() != hwnd && GetActiveWindow() != hwnd };
        r.check(quiet, "the test window did not take the focus");
        r.check(self.window().frames() > 0, "it draws");
        r.check(self.view::<HomeView>().is_some(), "it starts at home");
        let (mut client, frame, mut origin) = (RECT::default(), rect_of_window(hwnd), POINT::default());
        unsafe {
            _ = GetClientRect(hwnd, &mut client);
            _ = ClientToScreen(hwnd, &mut origin);
        }
        r.check(
            origin.y == frame.top && origin.x > frame.left && client.bottom < frame.bottom - frame.top,
            "our title bar, Windows' own borders",
        );
        let hit = |p: Point| self.send(WM_NCHITTEST, 0, self.on_screen(p)) as u32;
        let centre = |tag: &str| self.find(tag).rect().centre();
        let right = [
            (centre("maximize"), HTMAXBUTTON),
            (centre("minimize"), HTMINBUTTON),
            (centre("close"), HTCLOSE),
            (point(400.0, 20.0), HTCAPTION),
            (point(28.0, 22.0), HTSYSMENU),
            (centre("settings"), HTCLIENT),
            (point(400.0, 2.0), HTTOP),
            (point(3.0, 2.0), HTTOPLEFT),
            (point(500.0, 300.0), HTCLIENT),
        ];
        r.check(
            right.iter().all(|&(p, code)| hit(p) == code),
            "every part of the title bar means the right thing to Windows (snap layouts, system menu, resizing)",
        );
        // Anything Windows takes for the title bar never gets a click.
        app.put_update_off();
        self.updates.tell(PretendUpdates::news());
        self.pause(0.2);
        let there = centre("update");
        let button = self.find("update").visible()
            && hit(there) == HTCLIENT
            && hit(centre("settings")) == HTCLIENT
            && hit(point(400.0, 20.0)) == HTCAPTION;
        self.updates.stage(Step::Current, 0.0, "");
        self.pause(0.2);
        r.check(
            button && !self.find("update").visible() && hit(there) == HTCAPTION,
            "the update button is a button while it is there, and title bar again afterwards",
        );
        let left = at_pixel(POINT { x: frame.left + 2, y: frame.top + 300 });
        r.check(self.send(WM_NCHITTEST, 0, left) as u32 == HTLEFT, "the left border resizes");
        let mut limits = MINMAXINFO::default();
        self.send(WM_GETMINMAXINFO, 0, LPARAM(&raw mut limits as isize));
        let least = limits.ptMinTrackSize;
        r.check(least.x >= 760 && least.y >= 520, "it has a minimum size");
        let minimised = || unsafe { IsIconic(hwnd) }.as_bool();
        self.press_caption("minimize", HTMINBUTTON);
        r.check(self.until(3.0, minimised), "the minimise button minimises");
        _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        self.until(3.0, || !minimised());
        self.pause(0.3);
        r.check(!minimised() && app.ui.size().w > 700.0, "and it comes back as it was");
        // Only within this thread: the window in front of the user stays where it is.
        unsafe {
            let front = GetForegroundWindow();
            self.send(WM_ACTIVATE, WA_ACTIVE as usize, LPARAM(0));
            r.check(GetFocus() == hwnd && GetForegroundWindow() == front, "becoming active brings the keyboard focus");
            _ = SetFocus(None);
        }
        self.send(WM_ACTIVATE, WA_ACTIVE as usize, LPARAM(0));
    }

    fn navigation(&self) {
        let (r, app) = (self.r, self.app());
        r.section("Getting around");
        let at_home = || self.view::<HomeView>().is_some();
        let creating = || self.view::<CreateView>().is_some();
        self.click("create");
        r.check(creating(), "Furl files opens the New archive view");
        self.key(key::ESCAPE);
        r.check(at_home(), "Escape goes back home");
        self.chord(key::of('N'), Mods::CTRL);
        r.check(creating(), "Ctrl+N works too");
        self.click("back");
        r.check(at_home(), "so does the back button");
        self.chord(key::COMMA, Mods::CTRL);
        r.check(self.modal(), "Ctrl+, opens the settings");
        self.pause(0.3);
        let mut reached = std::collections::BTreeSet::new();
        let mut inside = true;
        for _ in 0..40 {
            self.key(key::TAB);
            let focused = app.ui.focused();
            inside &= focused.as_ref().is_some_and(|w| w.within(&*app.ui.top().unwrap()));
            reached.extend(focused.map(|w| w.id()));
        }
        r.check(
            reached.len() >= 7 && inside,
            format!("Tab walks through {} controls and stays in the sheet", reached.len()),
        );
        self.key(key::ESCAPE);
        r.check(!self.modal(), "Escape closes them");

        let archive = self.open("D:\\Backups\\Harbour.furl");
        if !r.check(archive.as_ref().is_some_and(|a| a.list().count() > 10), "an archive opens") {
            return;
        }
        let archive = archive.unwrap();
        let list = archive.list();
        let top_rows = list.count();
        self.click_times(self.row(0), 2);
        r.check(self.folder() == "assets", "a double click enters a folder");
        self.key(key::BACK);
        r.check(self.folder().is_empty() && list.count() == top_rows, "Backspace leaves it");
        r.check(list.selected_count() == 1 && list.selected(0), "and the folder is still selected");
        self.key(key::ENTER);
        r.check(self.folder() == "assets", "Enter opens the selected folder");
        self.chord(key::LEFT, Mods::ALT);
        r.check(self.folder().is_empty(), "Alt+Left goes back");
        self.chord(key::RIGHT, Mods::ALT);
        r.check(self.folder() == "assets", "Alt+Right goes forward");
        let deep =
            "tools/asset-pipeline/plugins/texture-compression/vendor/third-party/bc7enc/test-data/expected-output";
        archive.browse(deep, true);
        r.check(self.folder().ends_with("expected-output") && list.count() == 62, "deep folders open");
        self.chord(key::UP, Mods::ALT);
        r.check(self.folder().ends_with("test-data"), "Alt+Up goes one up");
        self.type_in("exp");
        r.check(list.focus_row().is_some_and(|row| self.name_at(row) == "expected-output"), "typing jumps to a name");
        archive.browse("", true);
        r.check(app.settings.borrow().recent.len() == 1, "the archive is in the recent list");
    }

    fn sorting(&self) {
        let r = self.r;
        r.section("Sorting");
        let Some(archive) = self.open("D:\\Backups\\Harbour.furl") else { return };
        archive.browse("src/core", true);
        let (model, list) = (self.model(), archive.list());
        let ordered = |key: fn(&Node) -> u64, descending: bool| {
            let rows = list.rows();
            let right = |pair: &[u32]| {
                let (a, b) = (model.node(pair[0]), model.node(pair[1]));
                match (a.folder, b.folder) {
                    (true, false) => true,
                    (false, true) => false,
                    _ if descending => key(a) >= key(b),
                    _ => key(a) <= key(b),
                }
            };
            rows.len() > 10 && rows.windows(2).all(right)
        };
        let header = |column: Column| {
            let (r, widths) = (list.rect(), list.widths());
            // Right of the name, which takes what the others leave.
            let i = Column::ALL.iter().position(|&c| c == column).unwrap();
            let x = if i == 0 { r.x + 60.0 } else { r.right() - 16.0 - widths[i - 1..5].iter().sum::<f32>() + 30.0 };
            self.click_at(point(x, r.y + 15.0));
        };
        header(Column::Size);
        r.check(ordered(|n| n.size, true), "a click on Size puts the largest first");
        header(Column::Size);
        r.check(ordered(|n| n.size, false), "another one the smallest");
        header(Column::Modified);
        r.check(ordered(|n| n.modified, true), "Modified puts the newest first");
        header(Column::Packed);
        header(Column::Saved);
        header(Column::Type);
        r.check(list.sort().column == Column::Type && list.count() > 10, "the other columns sort");
        header(Column::Name);
        let rows = list.rows();
        let names = rows.windows(2).all(|pair| {
            let same = model.node(pair[0]).folder == model.node(pair[1]).folder;
            !same || compare_names(model.name(pair[0]), model.name(pair[1])).is_lt()
        });
        r.check(names, "Name sorts by name, folders first");
    }

    fn searching(&self) {
        let (r, app) = (self.r, self.app());
        r.section("Searching");
        let Some(archive) = self.open("D:\\Backups\\Harbour.furl") else { return };
        let (list, field) = (archive.list(), archive.search_field());
        self.chord(key::of('F'), Mods::CTRL);
        r.check(app.ui.has_focus(field.id()), "Ctrl+F goes to the search field");
        self.type_in("light");
        let (model, query) = (self.model(), Query::new("light"));
        let fits = |id: u32| query.matches(model.path(id), model.node(id).name_at as usize);
        let some = list.count();
        r.check(
            some > 10 && list.rows().into_iter().all(fits),
            format!("typing filters the whole archive ({some} found)"),
        );
        self.type_in("h");
        r.check(list.count() <= some && list.count() > 0, "more letters find less");
        self.key(key::DOWN);
        r.check(app.ui.has_focus(list.id()) && list.selected_count() == 1, "the arrow key moves on to the results");
        field.set_text("");
        archive.search("*.wav");
        r.check(list.count() > 50, "patterns work");
        archive.search("no such thing");
        r.check(list.count() == 0, "nothing found is an empty list");
        field.set_text("no such thing");
        self.key(key::ESCAPE);
        let query = self.session(|s| s.query.borrow().clone()).unwrap();
        r.check(
            list.count() > 10 && query.is_empty() && self.view::<ArchiveView>().is_some(),
            "Escape ends the search and stays in the archive",
        );
    }

    fn selecting(&self) {
        let (r, app) = (self.r, self.app());
        r.section("Selecting");
        let Some(archive) = self.open("D:\\Backups\\Harbour.furl") else { return };
        archive.browse("assets/audio/effects", true);
        self.pause(0.1);
        let list = archive.list();
        self.click_at(self.row(1));
        r.check(list.selected_count() == 1 && list.selected(1), "a click selects one");
        self.chord(key::DOWN, Mods::SHIFT);
        self.chord(key::DOWN, Mods::SHIFT);
        r.check(list.selected_count() == 3, "Shift+Down extends");
        self.chord(key::of('A'), Mods::CTRL);
        r.check(list.selected_count() == list.count(), "Ctrl+A selects everything");
        let (from, to) = (self.row_at(2, 700.0), self.row_at(6, 400.0));
        let held = MK_LBUTTON.0 as usize;
        self.post(WM_LBUTTONDOWN, held, self.pixels(from));
        for i in 1..=8 {
            let part = i as f32 / 8.0;
            let p = point(from.x + (to.x - from.x) * part, from.y + (to.y - from.y) * part);
            self.post(WM_MOUSEMOVE, held, self.pixels(p));
        }
        self.post(WM_LBUTTONUP, 0, self.pixels(to));
        self.settle();
        r.check(
            list.selected_count() == 5 && list.selected(2) && list.selected(6),
            "a rubber band selects what it touches",
        );
        self.post(WM_RBUTTONDOWN, MK_RBUTTON.0 as usize, self.pixels(self.row(4)));
        self.post(WM_RBUTTONUP, 0, self.pixels(self.row(4)));
        self.settle();
        r.check(self.modal() && list.selected_count() == 5, "a right click opens the menu and keeps the selection");
        self.key(key::ESCAPE);
        self.settle();
        let down = (-(WHEEL_DELTA as i32) << 16) as u32 as usize;
        (0..3).for_each(|_| self.post(WM_MOUSEWHEEL, down, LPARAM(0)));
        self.settle();
        self.pause(0.6);
        r.check(
            list.scroll_offset() > 200.0,
            "the wheel scrolls what has the focus when the pointer is not over the window",
        );
        list.scroll_to(0.0, true);
        let over = self.on_screen(point(400.0, 400.0));
        (0..10).for_each(|_| self.post(WM_MOUSEWHEEL, down, over));
        self.settle();
        self.pause(0.8);
        r.check(
            list.scroll_offset() > 800.0,
            format!("and scrolls when it is over the list ({:.0})", list.scroll_offset()),
        );
        app.ui.focus(None, false);
    }

    fn creating(&self) {
        let (r, app) = (self.r, self.app());
        r.section("Creating");
        let draft = || app.draft_or_new();
        let set = |name: &str, folder: &Path| {
            let draft = draft();
            let mut d = draft.borrow_mut();
            d.name = name.into();
            d.name_typed = true;
            d.folder = folder.into();
        };
        app.show_home();
        self.pause(0.3);
        app.show_create(Vec::new());
        let Some(create) = self.view::<CreateView>() else {
            r.check(false, "the New archive view opens");
            return;
        };
        r.check(!self.find("create").enabled(), "nothing to pack yet, so the button is off");
        // This program's own folder: real files to look at, none of them touched.
        let program = std::env::current_exe().unwrap();
        let here = program.parent().unwrap().to_path_buf();
        create.add_paths(vec![here.clone(), program.clone()]);
        let items = || draft().borrow().items.clone();
        self.until(30.0, || items().len() == 2 && items().iter().all(|i| i.counted));
        r.check(
            items()[0].folder && items()[0].totals.files > 0 && items()[1].totals.bytes > 100_000,
            "files and folders are counted in the background",
        );
        create.add_paths(vec![here.clone()]);
        r.check(items().len() == 2, "the same folder twice counts once");
        app.ui.focus(Some(&self.find("protect")), true);
        self.key(key::SPACE);
        let secret = self.find("password");
        let empty = secret.as_a::<TextField>().is_some_and(|f| f.is_empty());
        r.check(
            app.ui.has_focus(secret.id()) && empty,
            "Space turns protection on and leaves no space in the password",
        );
        self.type_in("Slack water");
        self.key(key::TAB);
        self.type_in("Slack water");
        let (first, second) = (draft().borrow().password.clone(), draft().borrow().repeated.clone());
        r.check(first == "Slack water" && second == first, "both fields can be typed into");
        set("clean", &here);
        self.click("create");
        if !r.check(self.view::<JobView>().is_some() && self.working(), "Create starts a job") {
            return;
        }
        self.until(1.0, || !self.working());
        self.click("cancel");
        self.until(5.0, || !self.working());
        r.check(
            self.view::<CreateView>().is_some() && items().len() == 2,
            "Cancel stops it and brings everything back",
        );
        set("quick clean", &here);
        self.view::<CreateView>().unwrap().create();
        let start = Instant::now();
        let headline = self.finished(10.0);
        let took = start.elapsed().as_secs_f64();
        r.check(headline.starts_with("Furled in"), format!("a quick one is done, and says so after {took:.2} s"));
        r.check(took < 1.5, "without waiting for the animation");
        self.pause(0.6);
        let newest = app.settings.borrow().recent[0].path.clone();
        r.check(newest.ends_with("quick clean.furl"), "the new archive is remembered");
        self.click("done");
        r.check(self.view::<HomeView>().is_some(), "Done goes home");

        app.show_create(Vec::new());
        self.view::<CreateView>().unwrap().add_paths(vec![program]);
        set("full", &here);
        self.view::<CreateView>().unwrap().create();
        r.check(self.finished(5.0) == "The archive was not created", "a full disk is reported");
        self.click("done");
        r.check(self.view::<CreateView>().is_some() && !items().is_empty(), "and leads back to the form");
    }

    fn extracting(&self) {
        let (r, app) = (self.r, self.app());
        r.section("Extracting and testing");
        if self.open("D:\\Backups\\Harbour.furl").is_none() {
            return;
        }
        self.extract("D:\\Nowhere", "Harbour.furl");
        r.check(self.view::<JobView>().is_some() && self.working(), "the job view shows");
        let (start, cost, counted) = (Instant::now(), Cell::new(0.0), Cell::new(0));
        let asked = self.until(6.0, || {
            if start.elapsed() > Duration::from_millis(300) {
                cost.set(cost.get() + self.window().last_frame());
                counted.set(counted.get() + 1);
            }
            self.modal()
        });
        if counted.get() > 0 {
            let ms = cost.get() / f64::from(counted.get()) * 1000.0;
            r.note(format!("a frame of the job view takes {ms:.2} ms"));
        }
        r.check(asked && self.has("both"), "an existing file brings up the question");
        self.click("rest");
        self.click("both");
        r.check(self.until(10.0, || !self.working()) && !self.modal(), "one answer does for the rest");
        r.check(self.finished(1.0).starts_with("Unfurled in"), "and it finishes");
        self.pause(0.8);
        self.click("done");
        r.check(self.view::<ArchiveView>().is_some(), "Done returns to the archive");
        self.pause(0.3);

        self.extract("D:\\Nowhere", "Harbour.furl");
        self.until(6.0, || self.modal());
        app.cancel_job();
        r.check(self.until(3.0, || !self.working()), "cancelling works while a question is open");
        self.pause(0.3);
        r.check(
            self.view::<ArchiveView>().is_some() && !self.modal(),
            "closes the question, and returns to the archive",
        );

        // It says what was asked for before, and gets that back.
        let awake = || unsafe {
            let before = SetThreadExecutionState(ES_CONTINUOUS);
            SetThreadExecutionState(before);
            before.contains(ES_SYSTEM_REQUIRED)
        };
        let rests = !awake();
        app.test_archive();
        self.until(6.0, awake);
        r.check(rests && awake() && self.working(), "the PC stays awake while a job is at work");
        app.pause_job(true, 0.1);
        self.pause(0.3);
        r.check(!awake() && self.working(), "but not while it is paused");
        app.pause_job(false, 0.1);
        r.check(awake(), "again when it goes on");
        app.cancel_job();
        r.check(self.until(3.0, || !self.working()) && !awake(), "and afterwards it may sleep");
        self.pause(0.3);

        let priority = || unsafe { GetPriorityClass(GetCurrentProcess()) };
        let set = |class: u32| _ = unsafe { SetPriorityClass(GetCurrentProcess(), PROCESS_CREATION_FLAGS(class)) };
        let given = priority(); // whoever has started this may have a low one
        set(NORMAL_PRIORITY_CLASS.0);
        app.test_archive();
        self.until(6.0, || self.view::<JobView>().is_some());
        self.click("background");
        r.check(
            priority() == IDLE_PRIORITY_CLASS.0 && self.working(),
            "in the background, Windows lets others go first",
        );
        r.check(self.finished(10.0) == "No problems found", "a good archive passes its test");
        r.check(priority() == NORMAL_PRIORITY_CLASS.0, "and then everything is as before");
        set(given);
        self.pause(0.3);
        self.click("done");
        self.open("D:\\Backups\\quick damaged.furl");
        app.test_archive();
        r.check(self.finished(10.0) == "This archive is damaged", "a damaged one does not");
        app.show_home();
        self.pause(0.3);
    }

    /// The archive is there, read again, and has that many files.
    fn settled(&self, files: u32) -> bool {
        let there = |m: std::sync::Arc<ArchiveModel>| m.archive().is_some() && m.info().files == files;
        !self.working() && self.app().model().is_some_and(there)
    }
    fn changing_all(&self) {
        // The last one takes long enough for the job view to come up in between.
        for name in ["quick changes.furl", "quick changes.zip", "changes.tar.gz"] {
            self.changing(&format!("D:\\Backups\\{name}"));
        }
    }
    fn changing(&self, path: &str) {
        let (r, app) = (self.r, self.app());
        r.section(&format!("Adding and deleting: {}", name_of(Path::new(path))));
        let Some(archive) = self.open(path) else { return };
        let files = self.model().info().files;
        archive.browse("docs", true);
        self.pause(0.1);
        app.add_to_archive(vec!["D:\\x\\Brand new.txt".into()], None);
        let added = self.until(8.0, || self.settled(files + 1));
        self.pause(0.2);
        r.check(
            added && self.view::<ArchiveView>().is_some() && self.folder() == "docs",
            "a file is added to the folder on screen",
        );
        let (archive, model) = (self.archive(), self.model());
        let rows = archive.list().rows();
        let at = rows.iter().position(|&id| model.name(id) == "Brand new.txt");
        if !r.check(at.is_some_and(|at| archive.list().selected(at)), "and is selected there") {
            return;
        }
        drop(model);
        self.key(key::DELETE);
        r.check(self.modal(), "Delete asks first");
        self.pause(0.3);
        self.key(key::ENTER);
        let deleted = self.until(8.0, || self.settled(files));
        r.check(deleted && self.view::<ArchiveView>().is_some(), "then deletes, and the view stays");
        self.pause(0.2);
        app.add_to_archive(vec!["D:\\x\\Outlook.pst".into()], None);
        self.until(8.0, || self.settled(files) && self.modal());
        let message = app.ui.top().map(|o| (o.label(), o.value())).unwrap_or_default();
        r.check(
            self.settled(files) && message.0 == "1 file was not added" && message.1.contains("Outlook.pst"),
            "a file that cannot be read is not said to be added",
        );
        self.key(key::ESCAPE);
        self.pause(0.2);
    }

    /// A password dialog with an empty field.
    fn asks_for_password(&self) -> bool {
        let field = self.app().ui.find("password");
        self.modal() && field.is_some_and(|w| w.as_a::<TextField>().is_some_and(|f| f.is_empty()))
    }
    fn shows(&self, name: &str) -> bool {
        self.view::<ArchiveView>().is_some()
            && self.session(|s| s.path.ends_with(name)) == Some(true)
            && self.app().model().is_some()
    }
    fn passwords(&self) {
        let (r, app) = (self.r, self.app());
        r.section("Passwords and errors");
        app.show_home();
        self.pause(0.3);
        app.open_archive(Path::new("D:\\Backups\\locked.furl"));
        self.until(5.0, || self.modal());
        r.check(
            self.has("password") && app.ui.has_focus(self.find("password").id()),
            "a protected archive asks for its password",
        );
        self.type_in("wrong");
        self.key(key::ENTER);
        r.check(self.until(5.0, || self.asks_for_password()), "a wrong one asks again");
        self.type_in("furl");
        self.key(key::ENTER);
        self.until(5.0, || self.shows("locked.furl"));
        r.check(self.shows("locked.furl") && !self.modal(), "the right one opens it");
        app.open_archive(Path::new("D:\\Backups\\locked.zip"));
        self.until(5.0, || self.shows("locked.zip"));
        r.check(
            self.shows("locked.zip") && !self.modal() && self.model().info().locked,
            "a ZIP archive shows its names without one",
        );
        app.open_archive(Path::new("D:\\Backups\\broken.furl"));
        self.until(5.0, || self.modal());
        r.check(
            self.modal() && self.view::<ArchiveView>().is_some(),
            "a broken archive gives an error and leaves the open one alone",
        );
        self.key(key::ENTER);
        r.check(!self.modal(), "Enter closes the message");
        app.open_archive(Path::new("D:\\Backups\\empty.furl"));
        self.until(5.0, || self.shows("empty.furl"));
        self.pause(0.3);
        r.check(
            self.archive().list().count() == 0 && !self.find("extract").enabled(),
            "an empty archive opens, with nothing to extract",
        );
    }

    fn opening_files(&self) {
        let (r, app) = (self.r, self.app());
        r.section("Opening a file from an archive");
        let Some(archive) = self.open("D:\\Backups\\Harbour.furl") else { return };
        let model = self.model();
        let file = archive.list().rows().into_iter().find(|&id| !model.node(id).folder).unwrap();
        drop(model);
        app.open_entry(file);
        r.check(self.working() && self.view::<ArchiveView>().is_some(), "it is extracted without leaving the archive");
        r.check(
            self.until(5.0, || !self.working()) && self.view::<ArchiveView>().is_some() && !self.modal(),
            "and the archive is still there afterwards",
        );
        self.pause(0.2);
    }

    fn dragging(&self) {
        let (r, app) = (self.r, self.app());
        r.section("Drag and drop");
        app.show_home();
        self.pause(0.3);
        let (dropped, left): (Rc<RefCell<Vec<PathBuf>>>, Rc<Cell<u32>>) = Default::default();
        let calls = DropCalls {
            enter: {
                let app = app.clone();
                Box::new(move |files| app.drag_over(files))
            },
            over: Box::new(|_| {}),
            leave: {
                let (app, left) = (app.clone(), left.clone());
                Box::new(move || {
                    left.set(left.get() + 1);
                    app.drag_leave();
                })
            },
            drop: {
                let (app, dropped) = (app.clone(), dropped.clone());
                Box::new(move |files: Vec<PathBuf>| {
                    *dropped.borrow_mut() = files.clone();
                    app.drop_files(files);
                })
            },
        };
        let target = drop_target(self.hwnd(), calls);
        // A drag of files as Explorer would offer it: names whose files are there already.
        let from_explorer = |name: &str| {
            let folder = PathBuf::from("C:\\Windows");
            let (data, released) =
                drag_data(DragOut { names: vec![name.into()], extract: Box::new(move || Some(folder)) });
            released.set(true);
            data
        };
        let (none, at) = (MODIFIERKEYS_FLAGS(0), POINTL::default());
        let enter = |data: &IDataObject| {
            let mut effect = DROPEFFECT_COPY;
            _ = unsafe { target.DragEnter(data, none, at, &mut effect) };
            effect
        };
        let drop_it = |data: &IDataObject| {
            let mut effect = DROPEFFECT_COPY;
            _ = unsafe { target.Drop(data, none, at, &mut effect) };
            effect
        };
        // A folder that every PC has goes into a new archive.
        let folder = from_explorer("System32");
        r.check(enter(&folder) == DROPEFFECT_COPY, "files may be dropped on the start page");
        self.pause(0.3);
        _ = unsafe { target.DragLeave() };
        r.check(left.get() == 1, "and taken away again");
        enter(&folder);
        drop_it(&folder);
        r.check(
            dropped.borrow().len() == 1 && self.view::<CreateView>().is_some(),
            "dropping a folder begins a new archive with it",
        );
        app.show_home();
        app.drop_files(vec!["D:\\x\\Harbour.furl".into()]);
        r.check(self.until(5.0, || self.shows("Harbour.furl")), "dropping an archive opens it");

        // Onto an archive that can only be read: the pointer says no, and nothing happens.
        if self.open("D:\\Backups\\Harbour.rar").is_some() {
            dropped.borrow_mut().clear();
            let over = enter(&folder);
            let after = drop_it(&folder);
            self.pause(0.2);
            r.check(
                over == DROPEFFECT_NONE && after == DROPEFFECT_NONE && dropped.borrow().is_empty() && !self.working(),
                "nothing can be dropped on an archive that can only be read",
            );
        }

        // Onto a folder in the list: the files go in there, not into the folder on screen.
        if let Some(archive) = self.open("D:\\Backups\\quick drops.furl") {
            let had = self.model().info().files;
            let paths = || vec![PathBuf::from("D:\\x\\Dropped.txt")];
            app.drag_over(paths());
            let folder = (0..archive.list().count()).find(|&row| self.name_at(row) == "docs").unwrap();
            app.drag_move(self.row(folder));
            app.drop_files(paths());
            self.until(8.0, || self.settled(had + 1));
            let model = self.model();
            let docs = model.children(model.find_folder("docs"));
            r.check(
                docs.iter().any(|&id| model.name(id) == "Dropped.txt"),
                "files dropped on a folder go into that folder",
            );
            self.pause(0.3);
        }

        // Out again: the files must not exist before the button is released, and must be extracted after.
        let out = std::env::temp_dir().join(format!("furl-selftest-{}", std::process::id()));
        let extracted: Rc<Cell<u32>> = Rc::default();
        let extract = {
            let (out, extracted) = (out.clone(), extracted.clone());
            move || {
                std::fs::create_dir_all(out.join("docs")).unwrap();
                std::fs::write(out.join("README.md"), "x").unwrap();
                std::fs::write(out.join("aux_"), "y").unwrap(); // Windows does not take the name that it has in the archive
                extracted.set(extracted.get() + 1);
                Some(out)
            }
        };
        let names = ["docs", "damaged.txt", "README.md", "aux"].map(String::from).into();
        let (data, released) = drag_data(DragOut { names, extract: Box::new(extract) });
        let early = dropped_files(Some(&data));
        r.check(early.len() == 4 && extracted.get() == 0, "dragging out offers names without extracting anything");
        released.set(true);
        let late = dropped_files(Some(&data));
        dropped_files(Some(&data));
        r.check(
            extracted.get() == 1 && late == [out.join("docs"), out.join("README.md"), out.join("aux_")],
            "after the drop the files are extracted, once, and what could not be read is left out",
        );
        drop(data);
        _ = std::fs::remove_file(out.join("README.md"));
        _ = std::fs::remove_file(out.join("aux_"));
        _ = std::fs::remove_dir(out.join("docs"));
        _ = std::fs::remove_dir(&out);

        let last = self.archive().list().rows().pop().unwrap();
        r.check(self.model().entries_of(&[last]).len() == 1, "a file stands for one entry");
    }

    fn set_size(&self, w: i32, h: i32) {
        let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
        _ = unsafe { SetWindowPos(self.hwnd(), None, 0, 0, w, h, flags) };
    }
    fn resizing(&self) {
        let (r, app) = (self.r, self.app());
        r.section("Resizing");
        self.open("D:\\Backups\\Harbour.furl");
        let (before, start) = (self.window().frames(), Instant::now());
        const STEPS: u32 = 200;
        self.send(WM_ENTERSIZEMOVE, 0, LPARAM(0));
        for i in 0..STEPS {
            self.set_size(776 + (i * 7919 % 1600) as i32, 530 + (i * 6007 % 900) as i32);
            self.window().pump();
        }
        self.send(WM_EXITSIZEMOVE, 0, LPARAM(0));
        let each = start.elapsed().as_secs_f64() / f64::from(STEPS);
        r.check(
            self.window().frames() - before >= STEPS.into(),
            format!("{STEPS} sizes in a row all draw, {:.1} ms each", each * 1000.0),
        );
        r.check(each < 0.05, "quickly enough to follow the mouse");
        self.set_size(200, 100);
        self.window().pump();
        let size = app.ui.size();
        r.check(
            size.w >= 759.0 && size.h >= 519.0,
            format!("smaller than the minimum is refused ({:.0} x {:.0})", size.w, size.h),
        );
        // Every view at the smallest and a very large size.
        for (w, h) in [(780, 532), (3000, 1700)] {
            self.set_size(w, h);
            app.show_home();
            self.pause(0.1);
            app.show_create(Vec::new());
            self.pause(0.1);
            app.show_settings();
            self.pause(0.1);
            app.ui.close(&*app.ui.top().unwrap());
        }
        app.show_home();
        self.set_size(1096, 728);
        self.pause(0.3);
        r.check(true, "every view survives the smallest and a very large size");
    }

    fn themes(&self) {
        let (r, app) = (self.r, self.app());
        r.section("Themes");
        app.settings.borrow_mut().theme = ThemeChoice::System;
        app.system_theme(true, false);
        self.pause(0.05);
        let dark = app.theme().dark;
        app.system_theme(false, false);
        self.pause(0.05);
        r.check(dark && !app.theme().dark, "it follows the system");
        app.settings.borrow_mut().theme = ThemeChoice::Dark;
        app.apply_theme();
        r.check(app.theme().dark, "unless told otherwise");
        app.system_theme(false, true);
        self.pause(0.05);
        r.check(app.theme().high_contrast, "high contrast uses the system colours");
        app.settings.borrow_mut().theme = ThemeChoice::System;
        self.send(WM_SETTINGCHANGE, 0, LPARAM(w!("ImmersiveColorSet").0 as isize));
        self.pause(0.05);
        r.check(
            app.theme().high_contrast == crate::shell::platform::uses_high_contrast(),
            "a settings message reads the real ones again",
        );
    }

    fn device_loss(&self) {
        let (r, window) = (self.r, self.window());
        r.section("Losing the graphics device");
        self.until(5.0, || window.gfx().generation() > 1); // the first one was that of the processor
        self.pause(0.3);
        // How much there is to see for others. An empty window has one colour and a border.
        let ink = || {
            photograph(self.hwnd()).map_or(0, |image| {
                let empty = image.pixels[(image.width * (image.height - 20) + image.width / 2) as usize];
                image.pixels.iter().filter(|&&p| p != empty).count()
            })
        };
        let usual = ink();
        for i in 1..=3 {
            let (generation, frames) = (window.gfx().generation(), window.frames());
            window.hold_still(true); // whoever takes a picture asks for a new one first
            window.lose_device();
            (0..3).for_each(|_| _ = unsafe { DwmFlush() });
            let meanwhile = ink();
            window.hold_still(false);
            window.invalidate();
            r.check(
                usual > 10_000 && meanwhile > usual / 2 && window.frames() == frames,
                format!("loss {i}: the last picture stands until there is a new one, {meanwhile} of {usual} dots"),
            );
            self.until(5.0, || window.frames() > frames);
            r.check(
                window.gfx().generation() > generation && window.frames() > frames,
                "it is repaired and drawing goes on",
            );
        }
    }

    fn scales(&self) {
        let (r, ui) = (self.r, &self.app().ui);
        r.section("Scaling");
        let at = rect_of_window(self.hwnd());
        for dpi in [144, 192, 120, 96] {
            // Windows makes no window wider than all screens together, and at 200 % this one would be on many
            let wide = (1096 * dpi / 96).min(unsafe { GetSystemMetrics(SM_CXMAXTRACK) });
            let want = RECT { left: at.left, top: at.top, right: at.left + wide, bottom: at.top + 728 * dpi / 96 };
            let inside = (wide * 96 / dpi - 16) as f32;
            self.send(WM_DPICHANGED, (dpi << 16 | dpi) as usize, LPARAM(&raw const want as isize));
            self.pause(0.1);
            let (scale, wide) = (ui.scale(), ui.size().w);
            r.check(
                (scale - dpi as f32 / 96.0).abs() < 0.01 && (wide - inside).abs() < 14.0,
                format!("{} % keeps the layout ({wide:.0} DIPs wide)", dpi * 100 / 96),
            );
        }

        // The compact look
        let app = self.app();
        let compact = |on: bool| {
            let theme = app.settings.borrow().theme;
            app.choose_look(theme, on);
            self.pause(0.1);
        };
        let (before, wide) = (rect_of_window(self.hwnd()), ui.size().w);
        compact(true);
        let more = ui.size().w / wide;
        r.check(
            rect_of_window(self.hwnd()) == before && ui.scale() == 25.0 / 32.0 && (more - 1.28).abs() < 0.01,
            format!("the compact look leaves the window as it is, with {more:.2} times as much room in it"),
        );
        for dpi in [144, 96] {
            let want = RECT { right: at.left + 1096 * dpi / 96, bottom: at.top + 728 * dpi / 96, ..at };
            self.send(WM_DPICHANGED, (dpi << 16 | dpi) as usize, LPARAM(&raw const want as isize));
            self.pause(0.1);
            let expected = app.scale_on(dpi as f32 / 96.0);
            r.check(
                ui.scale() == expected && expected < 0.8 * dpi as f32 / 96.0,
                format!("{} % of it", dpi * 100 / 96),
            );
        }
        self.set_size(740, 440);
        self.window().pump();
        let least = rect_of_window(self.hwnd());
        r.check(least.right - least.left < 750 && least.bottom - least.top < 450, "it allows a smaller window");
        compact(false);
        let size = ui.size();
        r.check(
            ui.scale() == 1.0 && size.w >= 759.0 && size.h >= 519.0,
            format!("which grows again when it has to ({:.0} x {:.0})", size.w, size.h),
        );
        self.set_size(1096, 728);
        self.pause(0.1);
    }

    fn idling(&self) {
        let (r, app, window) = (self.r, self.app(), self.window());
        r.section("Doing nothing");
        app.show_home();
        self.pause(8.0); // the ribbon coasts to a stop
        // Windows counts in steps of 16 ms, and while other programs are busy it may count too much. What goes on all the time
        // is there each time.
        let (mut frames, mut used) = (0, 1.0);
        for _ in 0..3 {
            if used < 0.05 {
                break;
            }
            frames = window.frames();
            let cpu = cpu_seconds();
            self.pause(2.0);
            used = cpu_seconds() - cpu;
            frames = window.frames() - frames;
        }
        r.check(frames == 0, format!("at home no frame is drawn in two seconds ({frames})"));
        r.check(used < 0.05, format!("and no processor time is used ({:.0} ms)", used * 1000.0));
        self.open("D:\\Backups\\Harbour.furl");
        self.pause(1.5);
        let then = window.frames();
        self.pause(1.0);
        r.check(window.frames() == then, "nor in an open archive");
        self.chord(key::of('F'), Mods::CTRL);
        self.pause(7.0);
        let caret = window.frames();
        self.pause(1.5);
        r.check(window.frames() == caret, "nor with a text cursor, once it has stopped blinking");
        app.show_home();
        self.pause(0.3);
    }

    /// What the thread of the window has to do for one step of what people do all the time, in milliseconds of the processor:
    /// input, layout and drawing together. Waiting for the monitor does not count, nor do other programs.
    fn cost(&self, steps: u32, step: impl Fn(u32)) -> f64 {
        let cycles = || {
            let mut n = 0;
            _ = unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut n) };
            n as f64
        };
        // How many cycles there are in a millisecond: the most of several tries, as others may interrupt.
        let speed = (0..40).map(|_| {
            let (before, start) = (cycles(), Instant::now());
            while start.elapsed() < Duration::from_micros(500) {}
            (cycles() - before) / start.elapsed().as_secs_f64() / 1000.0
        });
        let speed = speed.fold(1.0, f64::max);
        let before = cycles();
        for i in 0..steps {
            let drawn = self.window().frames();
            step(i);
            self.until(0.2, || self.window().frames() > drawn);
        }
        (cycles() - before) / speed / f64::from(steps)
    }
    fn pace(&self) {
        let (r, app) = (self.r, self.app());
        r.section("Pace");
        // Half of what a monitor with 144 Hz leaves for each frame, but this has to hold on a busy PC as well.
        let report = |what: &str, ms: f64| r.check(ms < 7.0, format!("{what}: {ms:.2} ms"));
        let start = Instant::now();
        // in a process of its own, as after a double click
        let begin = || {
            let mut own = std::process::Command::new(platform::own_path());
            let done = own.args(["--first-picture", "D:\\Backups\\Harbour.furl"]).output().ok()?;
            done.status.success().then(|| String::from_utf8_lossy(&done.stdout).trim().parse::<f64>().ok()).flatten()
        };
        let starts: Vec<f64> = (0..5).filter_map(|_| begin()).collect();
        let best = starts.iter().copied().fold(f64::INFINITY, f64::min);
        r.check(
            starts.len() == 5 && best < 500.0,
            format!("{best:.0} ms after the start an archive can be seen, in the first picture"),
        );
        // the pictures of the processor are none that anybody sees for long
        let has_card = self.until(5.0, || self.window().gfx().generation() > 1);
        r.note(if has_card { "from the graphics card:" } else { "without a graphics card:" });
        app.show_home();
        self.pause(0.5);
        let mouse = |x: f32, y: f32| _ = self.send(WM_MOUSEMOVE, 0, self.pixels(point(x, y)));
        report(
            "the mouse over the start page",
            self.cost(60, |i| mouse(100.0 + 10.0 * i as f32, 420.0 + (i % 40) as f32)),
        );
        self.open_within("D:\\Backups\\huge.furl", 60.0);
        let archive = self.archive();
        archive.browse("frames", true);
        self.until(5.0, || archive.list().count() > 100_000);
        self.pause(0.5);
        let list = archive.list();
        report("the mouse over a list", self.cost(60, |i| mouse(300.0, 250.0 + (i * 7 % 400) as f32)));
        report("the wheel in a list", self.cost(60, |_| list.scroll_to(list.scroll_offset() + 40.0, true)));
        report("a page further in a list", self.cost(60, |_| list.scroll_to(list.scroll_offset() + 4000.0, true)));
        report("the arrow keys in a list", self.cost(60, |_| self.key(VK_DOWN.0)));
        // the view takes back the room of the banner step by step, as it has given it away
        self.updates.tell(PretendUpdates::news());
        r.check(self.until(5.0, || app.ui.strip().is_some()), "the banner of a new version comes");
        self.pause(0.5);
        report("the banner on its way out", self.cost(10, |i| _ = (i == 0).then(|| app.put_update_off())));
        self.updates.stage(Step::Current, 0.0, "");
        self.open("D:\\Backups\\Harbour.furl");
        self.archive().browse("", true);
        self.pause(0.5);
        let word = ["l", "la", "lan", "lant", "lante", "lanter", "lantern", ""];
        report("a letter in the search", self.cost(40, |i| self.archive().search(word[i as usize % word.len()])));
        self.send(WM_ENTERSIZEMOVE, 0, LPARAM(0));
        report("a new size of the window", self.cost(60, |i| self.set_size(900 + 4 * i as i32, 640 + 2 * i as i32)));
        self.send(WM_EXITSIZEMOVE, 0, LPARAM(0));
        self.set_size(1096, 728);
        self.extract("D:\\Nowhere", "Harbour.furl");
        self.pause(0.4);
        report("a frame of a running job", self.cost(60, |_| ()));
        app.cancel_job();
        self.until(5.0, || !self.working());
        app.show_home();
        self.pause(0.3);
        r.note(format!("all of that took {:.1} s", start.elapsed().as_secs_f64()));
    }

    fn million(&self) {
        let (r, app, window) = (self.r, self.app(), self.window());
        r.section("A million entries");
        let huge = Path::new("D:\\Backups\\huge.furl");
        let since = |start: Instant| start.elapsed().as_secs_f64();
        {
            // How much of the wait is ours: the engine's part is made up here anyway.
            let stop = StopToken::new();
            let Ok(archive) = crate::engine::open(huge, "", None, &stop) else { return };
            let start = Instant::now();
            let model = ArchiveModel::build(archive, "", Sort::default(), &stop).unwrap();
            let entries = format::count(model.len() as u64);
            r.note(format!("tree and totals of {entries} entries take {:.2} s", since(start)));
            let start = Instant::now();
            _ = model.detached();
            r.note(format!("a copy without the archive takes {:.2} s", since(start)));
            // a small folder is sorted without the order of all names, which a search for much makes
            let small = (0..model.len() as NodeId).find(|&id| (100..5000).contains(&model.children(id).len()));
            let small = small.unwrap_or(ROOT);
            let all = |model: &ArchiveModel| {
                let ways =
                    Column::ALL.iter().flat_map(|&column| [false, true].map(|descending| Sort { column, descending }));
                ways.map(|sort| model.list(small, sort, &stop)).collect::<Vec<_>>()
            };
            let before = all(&model);
            let start = Instant::now();
            let found = model.search(&Query::new("e"), Sort::default(), &stop).len();
            r.note(format!("the first search takes {:.2} s, {} found", since(start), format::count(found as u64)));
            r.check(
                before.len() == 12 && before[0].len() >= 100 && before == all(&model),
                format!("a folder with {} files has the same order before and after that", before[0].len()),
            );
        }
        self.longest.set((0.0, 0));
        let start = Instant::now();
        let archive = self.open_within(huge, 120.0);
        if !r.check(archive.is_some() && self.model().len() >= 1_000_000, "it opens") {
            return;
        }
        let deaf = || format!("{:.0} ms (message {:x})", self.longest.get().0 * 1000.0, self.longest.get().1);
        r.note(format!("opened in {:.2} s, longest pause {}", since(start) - 0.35, deaf()));
        let archive = archive.unwrap();
        let list = archive.list();
        let ready = || _ = self.until(60.0, || !archive.working());
        self.longest.set((0.0, 0));
        let start = Instant::now();
        archive.browse("frames", true);
        ready();
        r.check(list.count() == 500_000, format!("a folder with 500,000 files is listed in {:.2} s", since(start)));
        for column in [Column::Size, Column::Modified, Column::Type, Column::Name] {
            let start = Instant::now();
            list.on_sort.tell(&Sort { column, descending: true });
            ready();
            r.note(format!("sorted by {column:?} in {:.2} s", since(start)));
        }
        let model = self.model();
        let rows = list.rows();
        let sorted = rows.windows(2).step_by(997);
        let sorted = sorted.into_iter().all(|p| compare_names(model.name(p[0]), model.name(p[1])).is_gt());
        r.check(sorted, "sorting is right");
        drop(rows);
        for text in ["f", "fr", "fra", "fram", "frame_4", "frame_49", "lantern", "*.json", "e"] {
            let start = Instant::now();
            archive.search(text);
            ready();
            r.note(format!("\"{text}\": {} found in {:.2} s", format::count(list.count() as u64), since(start)));
        }
        r.check(list.count() > 700_000, "searching a million names works");
        // generous: other programs keep this machine busy
        r.check(self.longest.get().0 < 0.12, format!("the window was never deaf for longer than {}", deaf()));

        archive.search("");
        archive.browse("frames", true);
        ready();
        let (mut worst, mut sum) = (0.0f64, 0.0);
        const FRAMES: u32 = 120;
        for _ in 0..FRAMES {
            list.scroll_to(list.scroll_offset() + 90_000.0, true);
            let drawn = window.frames();
            self.until(1.0, || window.frames() > drawn);
            worst = worst.max(window.last_frame());
            sum += window.last_frame();
        }
        let each = sum / f64::from(FRAMES);
        let (each_ms, worst_ms) = (each * 1000.0, worst * 1000.0);
        r.check(each < 0.016, format!("scrolling costs {each_ms:.1} ms a frame, {worst_ms:.1} ms at worst"));
        let start = Instant::now();
        list.select_all();
        let totals = list.selection_totals();
        let took = since(start) * 1000.0;
        r.check(totals.files == 500_000, format!("selecting all of them and adding up takes {took:.0} ms"));
        list.select_none();
        drop(model);
        let start = Instant::now();
        app.show_home();
        self.pause(0.4);
        r.note(format!("closed in {:.0} ms", (since(start) - 0.4) * 1000.0));
    }

    /// A mistake in one thing that the window has to do does not take along what comes after it.
    fn slips(&self) {
        let r = self.r;
        r.section("Mistakes in the window");
        let (seen, ui) = (std::sync::Arc::new(std::sync::Mutex::new(Vec::new())), &self.app().ui);
        let see = |i: u32| {
            let seen = seen.clone();
            move || {
                assert!(i != 1, "this one is on purpose");
                seen.lock().unwrap().push(i);
            }
        };
        let post = self.window().post();
        (0..4).for_each(|i| post(Box::new(see(i))));
        self.until(2.0, || seen.lock().unwrap().len() == 3);
        r.check(*seen.lock().unwrap() == [0, 2, 3], "news from other threads still arrive, in their order");
        seen.lock().unwrap().clear();
        (0..4).for_each(|i| ui.after(0.0, crate::ui::widget::next_id(), see(i)));
        self.until(2.0, || seen.lock().unwrap().len() == 3);
        let mut all = seen.lock().unwrap().clone();
        all.sort();
        r.check(all == [0, 2, 3], "and so does what was to happen later");
    }
    fn closing(&self) {
        let r = self.r;
        r.section("Closing");
        let gone = || self.hwnd().is_invalid();
        self.open("D:\\Backups\\Harbour clean.furl");
        self.extract("D:\\Nowhere", "Harbour.furl");
        self.pause(0.2);
        self.press_caption("close", HTCLOSE);
        self.pause(0.3);
        r.check(!gone() && self.modal() && self.working(), "the close button during a job asks first");
        self.key(key::ESCAPE);
        self.pause(0.3);
        r.check(!gone() && self.working() && !self.modal(), "Escape keeps the job going");
        self.post(WM_CLOSE, 0, LPARAM(0));
        self.pause(0.4);
        // Windows ends, and only waits for as long as this message takes
        self.key(key::ESCAPE);
        self.pause(0.3);
        r.check(
            self.send(WM_QUERYENDSESSION, 0, LPARAM(0)) == 1,
            "whoever wants to shut down the PC is not kept from it",
        );
        let start = Instant::now();
        self.send(WM_ENDSESSION, 1, LPARAM(0));
        wait_for_all(Duration::ZERO);
        let took = start.elapsed().as_secs_f64();
        self.until(1.0, || !self.working());
        r.check(!self.working() && took < 1.0, format!("but the job clears up first, within {took:.2} s"));
        self.extract("D:\\Nowhere", "Harbour.furl");
        self.pause(0.2);
        self.post(WM_CLOSE, 0, LPARAM(0));
        self.pause(0.4);
        self.click("yes");
        r.check(self.until(5.0, gone), "the other answer stops it and closes the window");
        self.pause(0.1);
        r.check(self.ended.get(), "and the program ends");
    }

    // ---- what a screen reader sees, from another thread

    fn look(&self, with: impl FnOnce(&IUIAutomation, &IUIAutomationElement) + Send + 'static) -> bool {
        let window = self.hwnd().0 as isize;
        let client = std::thread::spawn(move || unsafe {
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                return;
            }
            let automation: windows::core::Result<IUIAutomation> =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER);
            if let Ok(automation) = automation
                && let Ok(element) = automation.ElementFromHandle(HWND(window as _))
            {
                with(&automation, &element);
            }
            CoUninitialize();
        });
        self.until(30.0, || client.is_finished())
    }
    fn everything(&self) -> Vec<Seen> {
        let all: std::sync::Arc<std::sync::Mutex<Vec<Seen>>> = Default::default();
        let out = all.clone();
        self.look(move |automation, element| unsafe {
            let read = || -> windows::core::Result<Vec<Seen>> {
                let found = element.FindAll(TreeScope_Descendants, &automation.CreateTrueCondition()?)?;
                (0..found.Length()?)
                    .map(|i| {
                        let e = found.GetElement(i)?;
                        Ok(Seen {
                            name: String::from_utf16_lossy(&e.CurrentName()?),
                            help: String::from_utf16_lossy(&e.CurrentHelpText()?),
                            kind: e.CurrentControlType()?,
                            enabled: e.CurrentIsEnabled()?.as_bool(),
                            focused: e.CurrentHasKeyboardFocus()?.as_bool(),
                            rect: e.CurrentBoundingRectangle()?,
                        })
                    })
                    .collect()
            };
            *out.lock().unwrap() = read().unwrap_or_default();
        });
        std::mem::take(&mut *all.lock().unwrap())
    }
    /// Finds an element and does something with it. Whether that worked.
    fn with_element(
        &self, property: UIA_PROPERTY_ID, value: &str,
        act: impl FnOnce(&IUIAutomationElement) -> windows::core::Result<()> + Send + 'static,
    ) -> bool {
        let (done, value) = (std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)), value.to_string());
        let tell = done.clone();
        self.look(move |automation, element| unsafe {
            let try_it = || -> windows::core::Result<()> {
                let condition = automation.CreatePropertyCondition(property, &VARIANT::from(value.as_str()))?;
                act(&element.FindFirst(TreeScope_Descendants, &condition)?)
            };
            let done = try_it();
            if let Err(e) = &done {
                super::say(&format!("        {value}: {e}"));
            }
            tell.store(done.is_ok(), std::sync::atomic::Ordering::Release);
        });
        done.load(std::sync::atomic::Ordering::Acquire)
    }
    fn accessibility(&self) {
        let (r, app) = (self.r, self.app());
        r.section("Screen readers");
        let has = |all: &[Seen], name: &str, kind: UIA_CONTROLTYPE_ID| {
            all.iter().any(|s| s.name.starts_with(name) && s.kind == kind && s.rect.right > s.rect.left)
        };
        let explained = |all: &[Seen], name: &str, help: &str| all.iter().any(|s| s.name == name && s.help == help);
        let disabled = |all: &[Seen], name: &str| all.iter().any(|s| s.name.starts_with(name) && !s.enabled);
        let focused = |all: &[Seen], name: &str| all.iter().any(|s| s.name == name && s.focused);
        let (button, item) = (UIA_ButtonControlTypeId, UIA_MenuItemControlTypeId);

        self.open("D:\\Backups\\Harbour.furl"); // then it is on the start page
        app.show_home();
        self.pause(0.4);
        let home = self.everything();
        r.check(!home.is_empty(), "the start page answers");
        r.check(
            has(&home, "Furl files", button)
                && has(&home, "Settings", button)
                && has(&home, "Close", button)
                && has(&home, "Recent archives", UIA_ListControlTypeId)
                && has(&home, "Harbour", UIA_ListItemControlTypeId),
            format!("buttons, list and rows have names and roles ({} elements)", home.len()),
        );
        r.check(explained(&home, "Furl files", "Create a new archive"), "Furl is explained in plain words");
        let pressed = self.with_element(UIA_NamePropertyId, "Furl files", |button| unsafe {
            let invoke: IUIAutomationInvokePattern = button.GetCurrentPatternAs(UIA_InvokePatternId)?;
            invoke.Invoke()
        });
        self.pause(0.4);
        r.check(pressed && self.view::<CreateView>().is_some(), "a button can be pressed");
        let form = self.everything();
        r.check(
            has(&form, "Name", UIA_EditControlTypeId)
                && has(&form, "Save in", UIA_EditControlTypeId)
                && has(&form, "Protect with a password", button)
                && has(&form, "Balanced", UIA_RadioButtonControlTypeId)
                && form.iter().any(|s| s.name == "Furl" && !s.enabled)
                && explained(&form, "Furl", "Create the archive"),
            "fields, switches, choices and disabled buttons are told apart",
        );
        let written = self.with_element(UIA_AutomationIdPropertyId, "name", |field| unsafe {
            let value: IUIAutomationValuePattern = field.GetCurrentPatternAs(UIA_ValuePatternId)?;
            value.SetValue(&BSTR::from("Written by a robot"))
        });
        let name = app.draft_or_new().borrow().name.clone();
        r.check(written && name == "Written by a robot", "a field can be filled in");
        self.find("name").enable(false);
        let written = self.with_element(UIA_AutomationIdPropertyId, "name", |field| unsafe {
            let value: IUIAutomationValuePattern = field.GetCurrentPatternAs(UIA_ValuePatternId)?;
            value.SetValue(&BSTR::from("Written by nobody"))
        });
        let name = app.draft_or_new().borrow().name.clone();
        r.check(!written && name == "Written by a robot", "but not while it is switched off");
        self.find("name").enable(true);
        // The kind of archive: a button with a name, a menu whose entries explain themselves, and reasons.
        r.check(has(&form, "Format: ", button), "the kind of archive is a button with a name");
        app.ui.focus(Some(&self.find("format")), true);
        self.key(key::DOWN);
        self.pause(0.2);
        let kinds = self.everything();
        r.check(
            has(&kinds, "ZIP, Works with most", item)
                && has(&kinds, "TAR.GZ, Common on Linux", item)
                && kinds.iter().filter(|s| s.kind == item).count() == furl_engine::CREATABLE_FORMATS.len()
                && kinds.iter().any(|s| s.focused && s.kind == item),
            "with a menu that explains each of them and has the focus",
        );
        self.type_in("t");
        self.key(key::ENTER);
        self.pause(0.2);
        let tar = self.everything();
        r.check(
            has(&tar, "Format: TAR.GZ", button)
                && disabled(&tar, "Protect with a password. TAR.GZ doesn't support passwords"),
            "and what a kind cannot do is said together with the reason",
        );
        if self.open("D:\\Backups\\Harbour.rar").is_some() {
            let rar = self.everything();
            let refused = |name: &str| disabled(&rar, name) && explained(&rar, name, "RAR 5 archives are read-only");
            r.check(refused("Add") && refused("Delete"), "buttons that are off for a reason tell it");
            let extract = self.find("extract").rect();
            self.click_at(point(extract.right() - 12.0, extract.centre().y));
            self.pause(0.2);
            let menu = self.everything();
            r.check(
                explained(&rar, "Unfurl all", "Extract to a folder  (Ctrl+E)")
                    && explained(&menu, "Unfurl here", "Extract to the same folder as the archive"),
                "and so are Unfurl and what is in its menu",
            );
            self.key(key::ESCAPE);
            self.pause(0.2);
            self.click("info");
            self.pause(0.3);
            let info = self.everything();
            r.check(
                info.iter().any(|s| s.name.contains("Format: RAR 5 (read-only)")),
                "the info dialog can be read out",
            );
            self.key(key::ESCAPE);
            self.pause(0.2);
        }
        let Some(archive) = self.open("D:\\Backups\\Harbour.furl") else { return };
        self.chord(key::of('A'), Mods::CTRL);
        let items = self.everything().iter().filter(|s| s.kind == UIA_ListItemControlTypeId).count();
        r.check((14..40).contains(&items), format!("of a long list only what is on screen is reported ({items} rows)"));
        archive.list().select_none();
        app.show_settings();
        self.pause(0.4);
        let sheet = self.everything();
        r.check(
            has(&sheet, "Settings", UIA_WindowControlTypeId)
                && has(&sheet, "Number of CPU threads to use", UIA_SliderControlTypeId)
                && !has(&sheet, "Files in the archive", UIA_ListControlTypeId),
            "an open sheet hides what is behind it",
        );
        r.check(sheet.iter().any(|s| s.focused), "and something in it has the focus");
        self.updates.stage(Step::Current, 0.0, "");
        self.pause(0.2);
        let about = self.everything();
        r.check(
            has(&about, "Check for updates", button)
                && has(&about, "Furl is up to date", UIA_TextControlTypeId)
                && about.iter().any(|s| s.name.starts_with("Look for updates when Furl starts") && s.kind == button),
            "the settings tell whether Furl is up to date",
        );
        self.key(key::ESCAPE);
        self.pause(0.3);

        self.updates.tell(PretendUpdates::news());
        let there = format!("Furl {} is available", PretendUpdates::news().latest);
        // not before the keyboard has been left alone for a second
        let came = self.until(5.0, || app.ui.strip().is_some());
        self.pause(0.4);
        let banner = self.everything();
        r.check(
            came && has(&banner, &format!("{there}. Windows will ask"), UIA_GroupControlTypeId)
                && ["What's new", "Update now", "Later"].iter().all(|name| has(&banner, name, button))
                && !banner.iter().any(|s| s.name == "Update"),
            "the banner of a new version can be read out, with its buttons",
        );
        self.click("banner-news");
        self.pause(0.3);
        let news = self.everything();
        let text = UIA_TextControlTypeId;
        r.check(
            has(&news, &there, UIA_WindowControlTypeId)
                && has(&news, "What's new", UIA_ListControlTypeId)
                && has(&news, "Files can be renamed inside an archive.", text)
                && has(&news, "Windows will ask for permission. Furl will restart", text)
                && focused(&news, "Update now"),
            "what is new can be read out, and what will happen",
        );
        self.click("update-now");
        self.updates.stage(Step::Downloading, 0.42, "");
        self.pause(0.2);
        let loading = self.everything();
        r.check(
            has(&loading, "Downloading", UIA_ProgressBarControlTypeId)
                && focused(&loading, "Cancel")
                && !has(&loading, "Update now", button),
            "the download is a progress bar, and Cancel has the focus",
        );
        self.key(key::ESCAPE);
        self.pause(0.2);
        self.key(key::ESCAPE);
        self.pause(0.3);
        r.check(
            !self.modal() && self.updates.cancels.get() == 1 && self.updates.installs.get() == 0,
            "Escape stops the download, and once more closes the sheet",
        );
        self.click("banner-later");
        self.pause(0.4);
        r.check(explained(&self.everything(), "Update", &there), "the button that stays says what it is for");
    }

    // ---- real files

    /// On the real engine: what the app says it did has to be there on the disk. Works in a folder of its own below the folder
    /// for temporary files.
    fn real_work(&self) {
        let (r, app) = (self.r, self.app());
        r.section("Real files");
        let base = std::env::temp_dir().join(format!("furl-app-test-{}", std::process::id()));
        let (from, out, file) = (base.join("Things"), base.join("out"), base.join("Things.furl"));
        let seed = Cell::new(5u64);
        let random = || {
            let mut x = seed.get();
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            seed.set(x);
            x >> 20
        };
        let write = |path: PathBuf, size: usize, text: bool| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mut data = Vec::with_capacity(size + 64);
            while data.len() < size {
                if text {
                    data.extend(format!("Line {} of a letter to {}\r\n", random() % 90, random() % 50).bytes());
                } else {
                    data.extend((random() as u32).to_le_bytes());
                }
            }
            data.truncate(size);
            std::fs::write(path, data).unwrap();
        };
        let load = |path: PathBuf| std::fs::read(path).unwrap_or_default();
        /// Whether everything in `a` is in `b` as well.
        fn same(a: &Path, b: &Path) -> bool {
            std::fs::read_dir(a).unwrap().flatten().all(|e| {
                let other = b.join(e.file_name());
                match e.path().is_dir() {
                    true => other.is_dir() && same(&e.path(), &other),
                    false => std::fs::read(e.path()).ok() == std::fs::read(other).ok(),
                }
            })
        }
        write(from.join("docs\\Letter.txt"), 60_000, true);
        write(from.join("docs\\Größe und Gewicht.md"), 9_000, true);
        write(from.join("noise.bin"), 2_000_000, false);
        write(from.join("nothing"), 0, true);
        std::fs::create_dir_all(from.join("an empty folder")).unwrap();
        write(base.join("Extra.txt"), 5_000, true);

        let done = || {
            self.pause(0.8);
            self.click("done");
        };
        let keep_versions = Cell::new(false);
        let pack = |name: &str, password: &str| {
            app.show_home();
            self.pause(0.2);
            app.show_create(Vec::new());
            let Some(create) = self.view::<CreateView>() else { return };
            create.add_paths(vec![from.clone()]);
            let draft = app.draft_or_new();
            self.until(20.0, || matches!(&draft.borrow().items[..], [item] if item.counted));
            {
                let mut d = draft.borrow_mut();
                d.name = name.into();
                d.name_typed = true;
                d.folder = base.clone();
                d.protect = !password.is_empty();
                d.password = password.into();
                d.repeated = password.into();
                d.versions = keep_versions.get();
            }
            create.create();
        };
        pack("Things", "");
        let size = |path: &Path| path.metadata().map_or(0, |m| m.len());
        if !r.check(self.finished(30.0).starts_with("Furled in") && size(&file) > 2_000_000, "an archive is created") {
            return;
        }
        done();

        let opened = self.open(&file).is_some();
        if !r.check(opened && self.model().info().files == 4, "and opens with everything in it") {
            return;
        }
        self.extract(&out, "Things.furl");
        r.check(
            self.finished(30.0).starts_with("Unfurled in") && same(&from, &out.join("Things")),
            "what comes out is what went in",
        );
        done();
        self.extract(&out, "Things.furl");
        r.check(self.until(10.0, || self.modal()), "extracting again asks about the files that are there");
        self.click("rest");
        self.click("both");
        r.check(
            self.finished(30.0).starts_with("Unfurled in")
                && load(out.join("Things\\docs\\Letter (2).txt")) == load(from.join("docs\\Letter.txt"))
                && same(&from, &out.join("Things")),
            "both versions are kept if so wished",
        );
        done();
        app.test_archive();
        r.check(self.finished(30.0) == "No problems found", "the archive passes its test");
        done();
        self.pause(0.3);

        let count = |files: u32| {
            let done = self.until(20.0, || self.settled(files));
            if !done {
                let now = app.model().map(|m| (m.archive().is_some(), m.info().files));
                r.note(format!("job {}, dialog {}, archive {now:?}", self.working(), self.modal()));
            }
            done
        };
        app.add_to_archive(vec![base.join("Extra.txt")], None);
        r.check(count(5), "a file is added");
        if let Ok(archive) = furl_engine::open(&file, "", &StopToken::new()) {
            let at = archive.entries().iter().position(|e| e.path == "Extra.txt");
            let data = at.and_then(|at| archive.read(at as u32, u64::MAX).ok());
            r.check(data == Some(load(base.join("Extra.txt"))), "and really is in the archive");
        }
        self.pause(0.3);
        self.key(key::DELETE);
        if r.check(self.modal(), "Delete asks first") {
            self.pause(0.3);
            self.key(key::ENTER);
        }
        r.check(count(4), "then deletes it again");
        self.pause(0.3);

        pack("Secret", "Slack water");
        self.finished(30.0);
        done();
        app.open_archive(&base.join("Secret.furl"));
        self.until(10.0, || self.modal());
        self.type_in("wrong");
        self.key(key::ENTER);
        r.check(self.until(10.0, || self.asks_for_password()), "a protected archive refuses a wrong password");
        self.type_in("Slack water");
        self.key(key::ENTER);
        r.check(self.until(10.0, || self.shows("Secret.furl")), "and opens with the right one");
        self.pause(0.3);

        let mut broken = load(file.clone());
        let middle = broken.len() / 2;
        broken[middle] = !broken[middle];
        std::fs::write(base.join("Damaged.furl"), broken).unwrap();
        self.open(base.join("Damaged.furl"));
        app.test_archive();
        r.check(self.finished(30.0) == "This archive is damaged", "a damaged archive fails its test");
        self.pause(0.3);
        app.show_home();
        self.pause(0.3);

        // Versions: the folder as it was, although it has changed since then.
        let versions = || app.model().map_or(Vec::new(), |m| m.info().versions.clone());
        let shown = |version: u32, of: usize| {
            let there = || self.settled(app.model().map_or(0, |m| m.info().files)) && versions().len() == of;
            self.until(20.0, || there() && app.model().unwrap().info().version == version)
        };
        let letter = from.join("docs\\Letter.txt");
        keep_versions.set(true);
        pack("Diary", "Slack water");
        keep_versions.set(false);
        self.finished(30.0);
        done();
        let diary = base.join("Diary.furl");
        app.open_archive(&diary);
        self.until(10.0, || self.modal());
        self.type_in("Slack water");
        self.key(key::ENTER);
        r.check(shown(1, 1), "an archive that keeps versions has a first one");
        let (before, old) = (size(&diary), load(letter.clone()));
        write(from.join("docs\\Letter.txt"), 61_000, true);
        self.pause(0.3);
        app.new_version();
        self.pause(0.3);
        let items = app.draft_or_new().borrow().items.iter().map(|i| i.path.clone()).collect::<Vec<_>>();
        r.check(items == [from.clone()], "the next one gets the same folder");
        self.click("create");
        let headline = self.finished(30.0);
        r.check(
            headline.starts_with("Furled in") && size(&diary) < before + 40_000,
            format!("and takes only what has changed: {}", format::size(size(&diary) - before)),
        );
        done();
        r.check(shown(2, 2), "the archive is there again with both");
        app.show_version(Some(1));
        r.check(shown(1, 2), "the first one can still be opened");
        self.extract(base.join("then"), "Diary.furl");
        self.finished(30.0);
        done();
        r.check(load(base.join("then\\Things\\docs\\Letter.txt")) == old, "and has the letter as it was");
        app.show_version(None);
        shown(2, 2);
        self.extract(base.join("now"), "Diary.furl");
        self.finished(30.0);
        done();
        r.check(same(&from, &base.join("now\\Things")), "the latest one has it as it is");
        app.forget_versions(vec![1]);
        r.check(shown(2, 1), "a version can be deleted while the archive is open");
        app.test_archive();
        r.check(self.finished(30.0) == "No problems found", "and what is left passes its test");
        done();
        self.pause(0.3);

        // One that has kept none so far, while it is on screen
        self.open(&file);
        app.new_version();
        self.pause(0.3);
        app.go_back();
        r.check(shown(0, 0), "going back from the form shows the archive again");
        app.new_version();
        self.pause(0.3);
        self.click("create");
        self.finished(30.0);
        done();
        r.check(shown(2, 2), "an ordinary archive begins to keep versions");
        app.show_version(Some(1));
        shown(1, 2);
        let letters = app.model().map_or(Vec::new(), |m| {
            let archive = m.archive().unwrap();
            let at = archive.entries().iter().position(|e| e.path.ends_with("Letter.txt")).unwrap();
            archive.read(at as u32, u64::MAX).unwrap_or_default()
        });
        r.check(letters == old, "with what was in it as the first");

        // The same with archives of other kinds.
        for kind in [Format::Zip, Format::SevenZip, Format::TarGz, Format::TarZst, Format::Tar] {
            let info = find_format(kind).unwrap();
            let file = base.join(format!("Other{}", info.extension));
            let to = base.join(format!("out of {}", info.name));
            let name = |what: &str| format!("{} {what}", info.name);
            app.settings.borrow_mut().format = kind;
            pack("Other", "");
            let made = self.finished(30.0).starts_with("Furled in");
            done();
            let there = made && self.open(&file).is_some();
            let right = there && self.model().info().format == kind && self.model().info().files == 4;
            if !r.check(right, name("is created and opens")) {
                continue;
            }
            self.extract(&to, &name_of(&file));
            r.check(
                self.finished(30.0).starts_with("Unfurled in") && same(&from, &to.join("Things")),
                name("gives back what went in"),
            );
            done();
            app.test_archive();
            let good = if kind == Format::Tar { "Furl could read all the files" } else { "No problems found" };
            r.check(self.finished(30.0) == good, name("passes its test"));
            done();
            self.pause(0.3);
            app.add_to_archive(vec![base.join("Extra.txt")], None);
            let added = count(5);
            self.pause(0.3);
            self.key(key::DELETE);
            self.pause(0.3);
            self.key(key::ENTER);
            r.check(added && count(4), name("takes a file and lets go of it"));
            self.pause(0.3);
        }
        // The list at the end of one is missing: what is there comes out, and the app says that this may not be all.
        let whole = load(base.join("Other.zip"));
        let end = whole.windows(4).position(|w| w == b"PK\x01\x02").unwrap_or(0);
        std::fs::write(base.join("Cut.zip"), &whole[..end]).unwrap();
        if r.check(self.open(base.join("Cut.zip")).is_some(), "an archive without its end opens") {
            self.extract(base.join("rest"), "Cut.zip");
            let warned = self.finished(30.0) == "Not everything was extracted";
            let label = self.view::<JobView>().map_or(String::new(), |v| v.label());
            r.check(
                warned && label.contains("Furl saved the files it could recover in rest"),
                "the result says that something may be missing",
            );
            r.check(
                load(base.join("rest\\Things\\docs\\Letter.txt")) == load(from.join("docs\\Letter.txt")),
                "and what could be read is there",
            );
            done();
            self.pause(0.3);
        }
        app.settings.borrow_mut().format = Format::Furl;
        pack("Secret.zip", "Slack water");
        self.finished(30.0);
        done();
        app.open_archive(&base.join("Secret.zip"));
        self.until(10.0, || self.modal());
        self.type_in("Slack water");
        self.key(key::ENTER);
        r.check(
            self.until(10.0, || self.shows("Secret.zip")) && self.model().info().encrypted,
            "a ZIP archive is protected with its password",
        );
        self.pause(0.3);
        app.show_home();
        self.pause(0.3);

        write(from.join("more noise.bin"), 60_000_000, false);
        pack("Paused.furl", ""); // the kind that was used last was another
        self.click("pause");
        self.pause(0.7);
        let stood = self.working() && self.view::<JobView>().is_some_and(|v| v.value().ends_with(", paused"));
        self.click("pause");
        r.check(stood && self.finished(20.0).starts_with("Furled in"), "a pause holds it up until somebody resumes");
        app.open_archive(&base.join("Paused.furl"));
        r.check(self.until(10.0, || self.shows("Paused.furl")), "and the archive is good");
        app.test_archive();
        r.check(self.finished(20.0) == "No problems found", "to the last byte");
        app.show_home();
        self.pause(0.3);
        pack("Stopped", "");
        app.cancel_job();
        self.until(10.0, || !self.working());
        self.pause(0.2);
        let left = std::fs::read_dir(&base).unwrap().flatten();
        let left = left.filter(|e| e.file_name().to_string_lossy().contains("Stopped")).count();
        r.check(left == 0 && self.view::<CreateView>().is_some(), "a cancelled archive leaves nothing behind");
        app.show_home();
        self.pause(0.3);
        _ = std::fs::remove_dir_all(&base); // ours alone: its name has the number of this process
    }
}

#[derive(Clone, Debug)]
struct Seen {
    name: String,
    help: String,
    kind: UIA_CONTROLTYPE_ID,
    enabled: bool,
    focused: bool,
    rect: RECT,
}

fn wait_for(window: &Window, at_most: f64, done: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(at_most);
    while !done() && Instant::now() < end {
        window.pump();
        std::thread::sleep(Duration::from_millis(2));
    }
    done()
}
/// On a thread of its own, because a window that closes ends the messages of its thread.
fn on_own_thread(r: &Report, f: impl FnOnce() + Send) {
    std::thread::scope(|scope| {
        let thread = scope.spawn(|| {
            let ready = unsafe { OleInitialize(None) }.is_ok();
            if ready {
                f();
                unsafe { OleUninitialize() };
            }
            ready
        });
        if !matches!(thread.join(), Ok(true)) {
            r.check(false, "the thread of this test has come to its end");
        }
    });
}
/// Results from another thread.
struct Shared<'a>(&'a Report);
// The thread that owns it waits meanwhile.
unsafe impl Sync for Shared<'_> {}
impl std::ops::Deref for Shared<'_> {
    type Target = Report;
    fn deref(&self) -> &Report {
        self.0
    }
}

/// The installer of an update closes every window of Furl. One that is in the middle of a job does not let it, and the others
/// know.
fn two_windows(r: &Report, options: &Options) {
    r.section("Two windows");
    let (shared, options) = (Shared(r), options.clone());
    let r = &shared;
    on_own_thread(shared.0, move || {
        let base = Options { test: true, ..options };
        let updates = Some(pretended as fn(Changed) -> Rc<dyn Updates>);
        let one = Window::create(Options { updates, ..base.clone() });
        let updates = MADE.take();
        let two = Window::create(base);
        let (Some(one), Some(two), Some(updates)) = (one, two, updates) else {
            r.check(false, "both open");
            return;
        };
        for w in [&one, &two] {
            w.app().run_command_line(&[]);
            w.show(SW_SHOWNOACTIVATE);
        }
        let ask = |message: u32, w: usize, why: u32| {
            let l = LPARAM(why as isize);
            unsafe { SendMessageW(two.handle(), message, Some(WPARAM(w)), Some(l)) }.0 != 0
        };
        r.check(
            !one.others_busy() && ask(WM_QUERYENDSESSION, 0, ENDSESSION_CLOSEAPP),
            "without a job either may be closed",
        );
        two.app().show_settings();
        one.app().choose_look(ThemeChoice::Light, true);
        wait_for(&one, 5.0, || two.app().ui.scale() < 0.8);
        let settings = two.app().settings.borrow().clone();
        r.check(
            settings.compact && settings.theme == ThemeChoice::Light && !two.app().theme().dark,
            "a look that is chosen in one window is there in the other one as well",
        );
        let sheet = two.app().ui.find("compact").unwrap();
        r.check(sheet.checked() == Some(true), "and in its settings");
        two.app().choose_look(ThemeChoice::System, false);
        wait_for(&one, 5.0, || one.app().ui.scale() == 1.0);
        r.check(one.app().ui.scale() == 1.0 && !one.app().settings.borrow().compact, "in both directions");
        two.app().ui.close(&*two.app().ui.top().unwrap());
        two.app().open_archive(Path::new("D:\\Backups\\Harbour clean.furl"));
        wait_for(&one, 20.0, || two.app().model().is_some());
        two.app().extract_into(Vec::new(), String::new(), "D:\\Nowhere".into(), "Harbour.furl".into());
        r.check(
            two.app().working() && one.others_busy() && !two.others_busy(),
            "the first one knows that the second one is busy",
        );
        r.check(
            !ask(WM_QUERYENDSESSION, 0, ENDSESSION_CLOSEAPP) && ask(WM_QUERYENDSESSION, 0, 0),
            "which refuses an installer then, but not the end of the Windows session",
        );
        updates.tell(crate::update::UpdateStatus { stage: Step::Ready, ..PretendUpdates::news() });
        wait_for(&one, 5.0, || one.app().update_offered());
        one.app().update_now();
        r.check(
            updates.installs.get() == 0 && one.app().update_failure().starts_with("Another Furl window"),
            "so the first one does not even start the installer",
        );
        two.app().cancel_job();
        wait_for(&one, 20.0, || !two.app().working());
        r.check(!one.others_busy() && ask(WM_QUERYENDSESSION, 0, ENDSESSION_CLOSEAPP), "until the job is over");
        one.app().update_now();
        r.check(
            updates.installs.get() == 1 && !one.handle().is_invalid() && one.app().updating(),
            "an update leaves it to the installer when to close the windows",
        );
        ask(WM_ENDSESSION, 1, ENDSESSION_CLOSEAPP);
        r.check(two.handle().is_invalid() && !one.handle().is_invalid(), "which they do when it goes ahead");
        one.app().close();
        two.app().close();
    });
}

/// Maximising and real activation would show on the user's screen, so they happen on a desktop nobody looks at.
fn other_desktop(r: &Report, options: &Options) {
    r.section("On a desktop of its own");
    let access = GENERIC_ALL.0;
    let desktop = unsafe { CreateDesktopW(w!("FurlSelfTest"), None, None, Default::default(), access, None) };
    let Ok(desktop) = desktop else { return r.note("skipped, Windows allows no second desktop here") };
    let (shared, options, place) = (Shared(r), options.clone(), desktop.0 as isize);
    let r = &shared;
    std::thread::scope(|scope| {
        scope.spawn(move || {
            if unsafe { SetThreadDesktop(HDESK(place as _)).is_err() || OleInitialize(None).is_err() } {
                return r.note("skipped");
            }
            desktop_window(r, options);
            unsafe { OleUninitialize() };
        });
    });
    _ = unsafe { CloseDesktop(desktop) };
}
fn desktop_window(r: &Report, options: Options) {
    let Some(window) = Window::create(options) else {
        r.check(false, "the window opens there");
        return;
    };
    let (hwnd, ui) = (window.handle(), window.app().ui.clone());
    window.app().run_command_line(&[]);
    window.show(SW_SHOWNORMAL);
    wait_for(&window, 5.0, || window.frames() > 3);
    r.check(unsafe { GetFocus() } == hwnd, "a new window has the keyboard");
    let before = rect_of_window(hwnd);
    let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    _ = unsafe { GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut monitor) };
    let work = monitor.rcWork;
    let middle = |r: &RECT| (r.left + r.right) / 2;
    r.check(
        before.left >= work.left && before.bottom <= work.bottom && (middle(&before) - middle(&work)).abs() < 4,
        "it starts in the middle of the screen",
    );
    let press = |tag: &str, code: u32| {
        ui.layout_now();
        let (p, s) = (ui.find(tag).unwrap().rect().centre(), ui.scale());
        let mut at = POINT { x: (p.x * s) as i32, y: (p.y * s) as i32 };
        let inside = at_pixel(at);
        unsafe {
            _ = ClientToScreen(hwnd, &mut at);
            _ = PostMessageW(Some(hwnd), WM_NCLBUTTONDOWN, WPARAM(code as usize), at_pixel(at));
            _ = PostMessageW(Some(hwnd), WM_LBUTTONUP, WPARAM(0), inside);
        }
    };
    let zoomed = || unsafe { IsZoomed(hwnd) }.as_bool();
    press("maximize", HTMAXBUTTON);
    r.check(wait_for(&window, 5.0, zoomed), "the maximise button maximises");
    wait_for(&window, 0.3, || false);
    let (mut full, mut origin) = (RECT::default(), POINT::default());
    unsafe {
        _ = GetClientRect(hwnd, &mut full);
        _ = ClientToScreen(hwnd, &mut origin);
    }
    let off = [
        origin.x - work.left,
        origin.y - work.top,
        origin.x + full.right - work.right,
        origin.y + full.bottom - work.bottom,
    ];
    r.check(off.iter().all(|d| d.abs() <= 1), format!("and the window fills the work area exactly {off:?}"));
    let top = at_pixel(POINT { x: origin.x + 400, y: origin.y + 1 });
    let at_top = unsafe { SendMessageW(hwnd, WM_NCHITTEST, None, Some(top)) }.0 as u32;
    r.check(at_top == HTCAPTION, "its top edge drags instead of resizing");
    press("maximize", HTMAXBUTTON);
    r.check(wait_for(&window, 5.0, || !zoomed()), "the same button restores it");
    wait_for(&window, 0.3, || false);
    r.check(rect_of_window(hwnd) == before, "to where it was");
    press("close", HTCLOSE);
    r.check(wait_for(&window, 5.0, || window.handle().is_invalid()), "the close button closes it");
    window.app().close();
    drop(window);

    // The small one: in the middle, only as large as it has to be, and nobody can change that.
    let Some(window) = Window::create(Options::default()) else { return };
    window.app().run_command_line(&["--extract-here".into(), "D:\\Backups\\Harbour.furl".into()]);
    window.show(SW_SHOWNORMAL);
    let hwnd = window.handle();
    let small = rect_of_window(hwnd);
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
    let edge = at_pixel(POINT { x: small.left + 2, y: middle(&small).min(small.top + 100) });
    let at_edge = unsafe { SendMessageW(hwnd, WM_NCHITTEST, None, Some(edge)) }.0 as u32;
    r.check(
        (middle(&small) - middle(&work)).abs() < 40 && style & WS_MAXIMIZEBOX.0 == 0 && at_edge != HTLEFT,
        "a small window is in the middle as well, and has one size",
    );
    wait_for(&window, 10.0, || window.app().ui.modal());
    let high = |r: RECT| r.bottom - r.top;
    let grown = wait_for(&window, 3.0, || high(rect_of_window(hwnd)) > high(small) + 40);
    r.check(grown, "it grows when it has to ask something");
    window.close_window();
    window.app().close();
    drop(window);

    // What is there to be asked from the beginning is in the first picture, unless this PC is very busy.
    let Some(window) = Window::create(Options::default()) else { return };
    window.app().run_command_line(&["--extract-here".into(), "D:\\Backups\\locked.furl".into()]);
    window.show(SW_SHOWNORMAL);
    let asks = wait_for(&window, 10.0, || window.app().ui.modal());
    let large = wait_for(&window, 3.0, || high(rect_of_window(window.handle())) > high(small) + 40);
    r.check(asks && large, "one that asks for a password has room for that");
    window.close_window();
    window.app().close();
}

/// The file pickers, also on a desktop of their own: do they come up, and does Cancel mean nothing was picked? Only on request
/// (`--pickers`), because Windows keeps notes about its file dialogs.
fn pickers(r: &Report) {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
    r.section("File pickers");
    let access = GENERIC_ALL.0;
    let desktop = unsafe { CreateDesktopW(w!("FurlSelfTest"), None, None, Default::default(), access, None) };
    let Ok(desktop) = desktop else { return r.note("skipped") };
    let (cancelled, stop) = (AtomicU32::new(0), AtomicBool::new(false));
    unsafe extern "system" fn cancel(window: HWND, count: LPARAM) -> BOOL {
        let mut name = [0u16; 32];
        unsafe {
            let length = GetClassNameW(window, &mut name) as usize;
            if String::from_utf16_lossy(&name[..length]) == "#32770" && IsWindowVisible(window).as_bool() {
                _ = PostMessageW(Some(window), WM_COMMAND, WPARAM(IDCANCEL.0 as usize), LPARAM(0));
                (*(count.0 as *const AtomicU32)).fetch_add(1, Relaxed);
            }
        }
        true.into()
    }
    let (shared, place) = (Shared(r), desktop.0 as isize);
    let r = &shared;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !stop.load(Relaxed) {
                let count = LPARAM(&raw const cancelled as isize);
                _ = unsafe { EnumDesktopWindows(Some(HDESK(place as _)), Some(cancel), count) };
                std::thread::sleep(Duration::from_millis(700));
            }
        });
        scope.spawn(|| {
            if unsafe { SetThreadDesktop(HDESK(place as _)).is_err() || OleInitialize(None).is_err() } {
                stop.store(true, Relaxed);
                return r.note("skipped");
            }
            if let Some(window) = Window::create(Options::default()) {
                window.app().run_command_line(&[]);
                window.show(SW_SHOWNORMAL);
                let mut before = 0;
                let mut came = |nothing: bool, name: &str| {
                    r.check(nothing && cancelled.load(Relaxed) > before, name);
                    before = cancelled.load(Relaxed);
                };
                came(window.pick_files().is_empty(), "files");
                came(window.pick_folders().is_empty(), "folders");
                came(window.pick_folder("Extract here", Path::new("C:\\Windows")).is_none(), "one folder");
                came(window.pick_archive().is_none(), "an archive");
                window.close_window();
                window.app().close();
            }
            stop.store(true, Relaxed);
            unsafe { OleUninitialize() };
        });
    });
    _ = unsafe { CloseDesktop(desktop) };
}
