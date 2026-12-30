//! The start page: one ribbon, one sentence, two buttons, and what was open recently.
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use super::{DragFiles, View};
use crate::base::format;
use crate::base::geom::*;
use crate::base::kinds::Kind;
use crate::core::app::App;
use crate::core::archive_model::simplify;
use crate::core::scan::{glance, name_of};
use crate::core::settings::Recent;
use crate::gfx::canvas::Canvas;
use crate::gfx::icons::Icon;
use crate::gfx::roll::*;
use crate::gfx::text::Type;
use crate::gfx::theme::Tok;
use crate::ui::anim::{Ease, Fade, Moves, motion_enabled};
use crate::ui::controls::{Button, Look};
use crate::ui::list::{List, ListState, RowLook};
use crate::ui::menu::{MenuItem, open_menu};
use crate::ui::widget::*;

const RIBBON: f32 = 18.0;
const MOST_WIDTH: f32 = 960.0;
/// Narrower lists leave the folder column out.
const FOLDER_FROM: f32 = 640.0;

// ---- recent archives

pub struct RecentList {
    me: Weak<RecentList>,
    base: Base,
    list: ListState,
    app: Weak<App>,
}
impl RecentList {
    fn new(app: &Weak<App>) -> Rc<Self> {
        let list = Rc::new_cyclic(|me: &Weak<Self>| Self {
            me: me.clone(),
            base: Base::new(me),
            list: ListState::new(32.0, false, true),
            app: app.clone(),
        });
        list.set_up(list.me.clone());
        list.set_tag("recent");
        list
    }
    fn app(&self) -> Rc<App> {
        self.app.upgrade().expect("the app outlives its views")
    }
    fn at(&self, row: usize) -> Recent {
        self.app().settings.borrow().recent[row].clone()
    }
    fn forget(&self, path: &Path) {
        self.app().settings.borrow_mut().forget(path);
        self.app().save_settings();
        self.rows_changed(true);
    }
}
fn folder_of(path: &Path) -> String {
    path.parent().unwrap_or(Path::new("")).display().to_string()
}
/// Where things go in a row.
struct RecentPlaces {
    roll: Rect,
    name: Rect,
    /// Not in a narrow window.
    folder: Option<Rect>,
    size: Rect,
    saved: Rect,
    day: Rect,
}
impl RecentPlaces {
    fn of(r: Rect, room: f32) -> Self {
        let mut line = r.inset_by(10.0, 0.0);
        let roll = line.cut_left(30.0, 10.0);
        let day = line.cut_right(96.0 * room, 0.0);
        let saved = line.cut_right(96.0 * room, 0.0);
        let size = line.cut_right(84.0 * room, 16.0);
        let folder = (r.w >= FOLDER_FROM * room).then(|| line.cut_right(line.w * 0.52, 16.0));
        Self { roll, name: line, folder, size, saved, day }
    }
}
impl List for RecentList {
    fn list(&self) -> &ListState {
        &self.list
    }
    fn count(&self) -> usize {
        self.app.upgrade().map_or(0, |app| app.settings.borrow().recent.len())
    }
    fn paint_row(&self, c: &Canvas, row: usize, r: Rect, look: RowLook) {
        let item = self.at(row);
        if look.hot {
            c.fill(r, c[Tok::Surface2], 6.0);
            c.stroke(r, c[Tok::Line], 6.0);
        }
        if look.ring {
            c.stroke_wide(r.inset(1.0), c[Tok::Focus], 6.0, 2.0);
        }
        let (p, number, quiet) = (RecentPlaces::of(r, c.room()), Type::Row.end().tabular(), c[Tok::Text2]);
        let bands = bands_of(c.theme, &simplify(&item.stripes, 5));
        Roll::fitted(22.0, c.scale).draw_still(c, p.roll, &bands, 0.0);
        c.text(p.day, &format::day(item.opened), Type::Row.end(), quiet);
        c.text(p.saved, &format::saved_text(item.size, item.packed), number, quiet);
        c.text(p.size, &format::size(item.packed), number, quiet);
        if let Some(place) = p.folder {
            let folder = c.text_engine.fit_middle(&folder_of(&item.path), Type::Row, place.w);
            c.text(place, &folder, Type::Row, quiet);
        }
        // many names only differ at the end, where they have a date or a number
        let name = c.text_engine.fit_middle(&name_of(&item.path), Type::RowStrong, p.name.w);
        c.text(p.name, &name, Type::RowStrong, c[Tok::Text1]);
    }
    fn row_tooltip(&self, row: usize) -> String {
        let (path, ui) = (self.at(row).path, self.ui());
        let (text, p) = (ui.text(), RecentPlaces::of(self.row_rect(row), ui.text().room()));
        let fits = |words: &str, kind, place: Rect| text.measure(words, kind).w <= place.w;
        let is_whole = fits(&name_of(&path), Type::RowStrong, p.name)
            && p.folder.is_some_and(|place| fits(&folder_of(&path), Type::Row, place));
        if is_whole { String::new() } else { path.display().to_string() }
    }
    fn row_label(&self, row: usize) -> String {
        let item = self.at(row);
        format!("{}, {}, {}", name_of(&item.path), folder_of(&item.path), format::size(item.packed))
    }
    fn activate(&self, row: usize) {
        self.app().open_archive(&self.at(row).path);
    }
    fn row_menu(&self, row: Option<usize>, at: Point) {
        let Some(row) = row else { return };
        let path = self.at(row).path;
        let with_app = |f: fn(&App, &Path)| {
            let path = path.clone();
            when(&self.app, move |app: &App| f(app, &path))
        };
        let gone = path.clone();
        let entries = vec![
            MenuItem::new(t!("Open"), Icon::OpenFile, with_app(|app, path| app.open_archive(path))),
            MenuItem::new(t!("Unfurl to..."), Icon::Extract, with_app(|app, path| app.open_and_extract(path)))
                .help(t!("Extract to a folder")),
            MenuItem::new(t!("Show in folder"), Icon::FolderOpen, with_app(|app, path| app.host().reveal(path))),
            MenuItem::line(),
            MenuItem::new(t!("Remove from list"), Icon::Remove, when(&self.me, move |list: &Self| list.forget(&gone)))
                .shortcut("Del"),
        ];
        open_menu(&self.ui(), at, entries);
    }
}
impl Widget for RecentList {
    fn base(&self) -> &Base {
        &self.base
    }
    fn behaviour(&self) -> Behaviour<'_> {
        Behaviour::List(self)
    }
    fn key_down(&self, e: &KeyEvent) -> bool {
        if e.vk == key::DELETE
            && let Some(row) = self.focus_row()
        {
            self.forget(&self.at(row).path);
            return true;
        }
        self.key_in_list(e)
    }
    fn cursor(&self, _: Point) -> Cursor {
        if self.hot_row().is_some() { Cursor::Hand } else { Cursor::Arrow }
    }
    fn label(&self) -> String {
        t!("Recent archives").into()
    }
}

// ---- the page

/// What is held over the window.
#[derive(Default)]
struct Held {
    single: bool,
    stripes: Vec<Stripe>,
    name: String,
}
#[derive(Clone, Copy, Default)]
struct Places {
    ribbon_y: f32,
    headline: Rect,
    hint: Rect,
    recent_title: Rect,
}
pub struct HomeView {
    base: Base,
    app: Weak<App>,
    create: Rc<Button>,
    open: Rc<Button>,
    recent: Rc<RecentList>,
    places: Cell<Places>,
    // The ribbon coasts to a stop by itself: energy decays, and with none left nothing asks for frames.
    energy: Cell<f64>,
    phase: Cell<f64>,
    last: Cell<f64>,
    lift: Cell<Fade>,
    tint: Cell<Fade>,
    dragging: Cell<bool>,
    held: RefCell<Held>,
    last_mouse: Cell<Option<Point>>,
}
impl HomeView {
    pub fn new(app: &Weak<App>) -> Rc<Self> {
        let view = Rc::new_cyclic(|me: &Weak<Self>| Self {
            base: Base::new(me),
            app: app.clone(),
            create: Button::new(t!("Furl files"), Icon::Add, Look::Accent),
            open: Button::new(t!("Open archive"), Icon::OpenFile, Look::Plain),
            recent: RecentList::new(app),
            places: Cell::default(),
            energy: Cell::default(),
            phase: Cell::new(0.6),
            last: Cell::default(),
            lift: Cell::default(),
            tint: Cell::default(),
            dragging: Cell::default(),
            held: RefCell::default(),
            last_mouse: Cell::default(),
        });
        view.add(view.create.clone()).set_tag("create");
        view.create.set_tooltip(t!("Create a new archive"));
        view.create.on_click(when(app, |app: &App| app.show_create(Vec::new())));
        view.add(view.open.clone()).set_tag("open");
        view.open.on_click(when(app, |app: &App| {
            if let Some(path) = app.host().pick_archive() {
                app.open_archive(&path);
            }
        }));
        view.add(view.recent.clone());
        view
    }
    fn stir(&self, energy: f64) {
        if !motion_enabled() {
            return;
        }
        if self.energy.get() <= 0.0 {
            self.last.set(self.now());
        }
        self.energy.set(self.energy.get().max(energy));
        self.repaint();
    }
}
impl View for HomeView {
    fn has_back(&self) -> bool {
        false
    }
    fn back(&self) {}
    fn shown(&self) {
        self.stir(1.0);
    }
    fn takes_drop(&self) -> bool {
        true
    }
    fn drag(&self, files: Option<&DragFiles>) {
        self.dragging.set(files.is_some());
        let now = self.now();
        self.lift.go(if files.is_some() { 1.0 } else { 0.0 }, now, 0.28);
        if let Some(files) = files {
            let single = files.single_archive();
            *self.held.borrow_mut() = Held {
                single,
                stripes: if single { Vec::new() } else { glance(&files.paths) },
                name: match &files.paths[..] {
                    [path] => name_of(path),
                    paths => format::plural(paths.len() as u64, "item", "items"),
                },
            };
            self.tint.snap(0.0);
            self.tint.go_with(1.0, now, 0.42, Ease::InOut);
            self.stir(1.0);
        } else {
            self.tint.go(0.0, now, 0.24);
        }
        self.repaint();
    }
    fn drop_files(&self, paths: Vec<PathBuf>) {
        let Some(app) = self.app.upgrade() else { return };
        let files = DragFiles { paths };
        if files.single_archive() {
            app.open_archive(&files.paths[0]);
        } else {
            app.show_create(files.paths);
        }
    }
}
impl Widget for HomeView {
    fn base(&self) -> &Base {
        &self.base
    }
    fn takes_mouse(&self) -> bool {
        true
    }
    fn mouse_move(&self, e: &MouseEvent) {
        // A hand brushing past the ribbon sets it going.
        let last = self.last_mouse.replace(Some(e.at));
        if let Some(last) = last.filter(|_| (e.at.y - self.places.get().ribbon_y).abs() < 34.0) {
            let speed = f64::from((e.at.x - last.x).abs() + (e.at.y - last.y).abs());
            self.stir((self.energy.get() + speed / 160.0).min(1.0));
        }
    }
    fn layout(&self) {
        let mut r = self.rect();
        let count = self.recent.count();
        let list = count > 0;
        // The ribbon has the upper third to itself; without a list everything moves towards the middle.
        let above = (r.h * if list { 0.235 } else { 0.42 }).clamp(92.0, 380.0);
        let ribbon_y = (r.y + above * if list { 0.50 } else { 0.60 }).round();
        r.cut_top(above, 0.0);
        let headline = r.cut_top(38.0, 4.0);
        let hint = r.cut_top(20.0, 20.0);
        let buttons = r.cut_top(32.0, 32.0);
        let width = |b: &Button| b.measure(0.0).w.max(148.0);
        let (a, b) = (width(&self.create), width(&self.open));
        let mut buttons = buttons.middle(a + b + 10.0, 32.0);
        self.create.place(buttons.cut_left(a, 10.0));
        self.open.place(buttons);

        self.recent.show(list);
        let mut area = r.inset_by(24.0, 0.0);
        area = area.middle(area.w.min(MOST_WIDTH * self.ui().text().room()), area.h);
        let recent_title = area.cut_top(24.0, 4.0).inset_by(10.0, 0.0);
        area.cut_bottom(12.0, 0.0);
        // Only whole rows; what does not fit is a taller window away.
        let rows = (count as f32).min((area.h / 32.0).floor());
        self.recent.place(area.cut_top(rows * 32.0, 0.0));
        self.places.set(Places { ribbon_y, headline, hint, recent_title });
    }
    fn paint(&self, c: &Canvas) {
        let dragging = self.dragging.get();
        if self.energy.get() > 0.0 {
            let (dt, energy) = ((c.now - self.last.replace(c.now)).clamp(0.0, 0.05), self.energy.get());
            self.phase.set(self.phase.get() + dt * (0.25 + 1.5 * energy) * (energy * 4.0).min(1.0));
            self.energy.set(if dragging { (energy - dt * 0.25).max(0.35) } else { energy - dt * 0.24 });
            if self.energy.get() > 0.0 {
                c.request_frame();
            }
        }
        let (lift, tint) = (c.follow(&self.lift), c.follow(&self.tint));
        let energy = self.energy.get().max(0.0) as f32;
        let held = self.held.borrow();

        // At rest the ribbon is coral with one stripe of each content colour. Held files bring their own stripes: they come in
        // from the right, where new ribbon always enters.
        let coral = c.theme.roll_coral;
        let mut bands = vec![band(coral, 0.56)];
        for kind in [Kind::Picture, Kind::Media, Kind::Program, Kind::Code, Kind::Text] {
            bands.push(band(c.theme.ribbon(kind), 0.044));
        }
        bands.push(band(coral, 0.22));
        if tint > 0.0 && !held.stripes.is_empty() {
            let seam = 1.0 - tint;
            let mut kept = 0.0;
            let mut both = Vec::new();
            for b in bands {
                if kept < seam {
                    both.push(band(b.color, b.share.min(seam - kept)));
                }
                kept += b.share;
            }
            let mut at = 0f32;
            for s in &held.stripes {
                let (from, to) = (at.max(seam), at + s.share);
                if to > from {
                    both.push(band(c.theme.ribbon(s.kind), to - from));
                }
                at = to;
            }
            bands = both;
        }
        let (r, p) = (self.rect(), self.places.get());
        {
            // Inside the outline that shows while something is held over the window, the ribbon ends at its edges.
            let _clip = c.clip(r.inset_by(9.0 * lift, 0.0));
            let wave = Wave {
                amplitude: 6.5 + 2.5 * energy,
                length: (r.w * 0.52).max(420.0),
                phase: self.phase.get() as f32,
                lift: 26.0 * lift,
            };
            let y = p.ribbon_y - 8.0 * lift;
            draw_ribbon(c, r.x - 20.0, r.right() + 20.0, y, RIBBON + 2.0 * lift, &wave, &bands);
        }
        let headline = match (dragging, held.single) {
            (false, _) => t!("Drop files here to \"furl\" them into an archive"),
            (true, true) => t!("Release to open"),
            (true, false) => t!("Release to create an archive"),
        };
        c.text(p.headline, headline, Type::Title.centre(), c[Tok::Text1]);
        let hint = Type::Body.centre();
        c.text(p.hint, t!("or open an archive to look inside"), hint, c[Tok::Text2].alpha(1.0 - lift));
        if lift > 0.0 {
            c.text(p.hint, &held.name, hint, c[Tok::Text2].alpha(lift));
        }
        if self.recent.visible() {
            c.text(p.recent_title, t!("Recent"), Type::RowStrong, c[Tok::Text2]);
        }
        self.paint_children(c);
    }
    fn role(&self) -> Role {
        Role::Group
    }
    fn label(&self) -> String {
        t!("Drop files here to create an archive, or open one to look inside").into()
    }
}
