//! Inside an archive: what it is at the top, what can be done with it, where we are, and the files.
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use furl_engine::{Format, StopToken, Version};

use super::archive_list::{ArchiveList, HEADER};
use super::dialogs::{confirm, info_dialog};
use super::versions_sheet::versions_sheet;
use super::{DragFiles, View};
use crate::base::format;
use crate::base::geom::*;
use crate::base::words;
use crate::core::app::{App, Session};
use crate::core::archive_model::{ArchiveModel, Column, NodeId, ROOT, SYNC_LIMIT, Sort};
use crate::core::names::{Query, folder_name};
use crate::core::scan::name_of;
use crate::core::worker::LatestWorker;
use crate::gfx::canvas::Canvas;
use crate::gfx::icons::Icon;
use crate::gfx::roll::{Roll, band, bands_of};
use crate::gfx::text::Type;
use crate::gfx::theme::Tok;
use crate::ui::anim::*;
use crate::ui::controls::{Button, CompositionBar, Look};
use crate::ui::list::List;
use crate::ui::menu::{MenuItem, open_menu, open_menu_under};
use crate::ui::text_field::TextField;
use crate::ui::widget::*;

/// Seconds before anything says "please wait".
const PATIENCE: f64 = 0.15;

// ---- the path being browsed as a row of links

struct Part {
    name: String,
    /// None: the archive around this one.
    path: Option<String>,
    icon: Icon,
    button: Rc<Button>,
}
struct Breadcrumb {
    me: Weak<Breadcrumb>,
    base: Base,
    parts: RefCell<Vec<Part>>,
    /// Stands for the parts that do not fit.
    more: Rc<Button>,
    hidden: Cell<usize>,
    /// Full path of the folder, "" for the top.
    on_go: Handler<str>,
    /// To the archive around this one.
    on_leave: Handler,
}
impl Breadcrumb {
    const GAP: f32 = 14.0;

    fn new() -> Rc<Self> {
        let crumbs = Rc::new_cyclic(|me: &Weak<Self>| Self {
            me: me.clone(),
            base: Base::new(me),
            parts: RefCell::default(),
            more: Button::new("...", Icon::None, Look::Ghost),
            hidden: Cell::default(),
            on_go: Handler::default(),
            on_leave: Handler::default(),
        });
        crumbs.more.set_label(t!("More folders"));
        crumbs.more.on_click(when(&crumbs.me, Self::open_more));
        crumbs
    }
    fn go_to(&self, part: &Part) -> impl Fn() + 'static {
        let path = part.path.clone();
        when(&self.me, move |crumbs: &Self| match &path {
            Some(path) => crumbs.on_go.tell(path),
            None => crumbs.on_leave.call(),
        })
    }
    fn open_more(&self) {
        let parts = self.parts.borrow();
        let hidden = parts.iter().take(self.hidden.get());
        let entries = hidden.map(|part| MenuItem::new(part.name.clone(), part.icon, self.go_to(part)));
        open_menu_under(&self.ui(), self.more.rect(), entries.collect(), 0);
    }
    /// `around`: the archive that this one lies in.
    fn set(&self, around: Option<&str>, archive: &str, folder: &str) {
        self.clear();
        self.add(self.more.clone());
        let mut parts = Vec::new();
        if let Some(around) = around {
            let button = Button::new(around, Icon::Archive, Look::Ghost);
            button.set_tooltip(t!("Back to {}", around));
            parts.push(Part { name: around.into(), path: None, icon: Icon::Archive, button });
        }
        // The archive itself is an icon: its name is already in large letters right above.
        let icon = if around.is_some() { Icon::Drive } else { Icon::Archive };
        let top = Button::new("", icon, Look::Ghost);
        top.set_label(archive);
        top.set_tooltip(t!("Root of {}", archive));
        parts.push(Part { name: archive.into(), path: Some(String::new()), icon, button: top });
        let mut end = 0;
        for name in folder.split('/').filter(|name| !name.is_empty()) {
            end += name.len();
            let button = Button::new(name, Icon::None, Look::Ghost);
            parts.push(Part { name: name.into(), path: Some(folder[..end].into()), icon: Icon::Folder, button });
            end += 1;
        }
        let last = parts.len() - 1;
        for (i, part) in parts.iter().enumerate() {
            part.button.set_quiet(i != last);
            part.button.on_click(self.go_to(part));
            self.add(part.button.clone());
        }
        *self.parts.borrow_mut() = parts;
    }
}
impl Widget for Breadcrumb {
    fn base(&self) -> &Base {
        &self.base
    }
    fn layout(&self) {
        let parts = self.parts.borrow();
        if parts.is_empty() {
            return;
        }
        // The last folder always shows; earlier ones fold into "..." from the left when space runs out.
        let widths: Vec<f32> = parts.iter().map(|p| p.button.measure(0.0).w.min(260.0)).collect();
        let mut total = widths.iter().map(|w| w + Self::GAP).sum::<f32>() - Self::GAP;
        let mut hidden = 0;
        while total > self.rect().w && hidden + 1 < parts.len() {
            if hidden == 0 {
                total += 36.0 + Self::GAP;
            }
            total -= widths[hidden] + Self::GAP;
            hidden += 1;
        }
        self.hidden.set(hidden);
        self.more.show(hidden > 0);
        let mut r = self.rect();
        if hidden > 0 {
            self.more.place(r.cut_left(36.0, Self::GAP).middle(36.0, 28.0));
        }
        for (i, (part, w)) in parts.iter().zip(widths).enumerate() {
            part.button.show(i >= hidden);
            if i >= hidden {
                part.button.place(r.cut_left(w, Self::GAP).middle(w, 28.0));
            }
        }
    }
    fn paint(&self, c: &Canvas) {
        self.paint_children(c);
        for part in self.parts.borrow().iter().skip(self.hidden.get().max(1)) {
            let b = part.button.rect();
            c.icon_sized(rect(b.x - 14.0, b.y, 14.0, b.h), Icon::ChevronRight, c[Tok::Text3], 8.0);
        }
    }
}

// ---- the page

#[derive(Clone, Copy, Default)]
struct Places {
    roll: Rect,
    name: Rect,
    facts: Rect,
    status: Rect,
    results: Rect,
    message: Rect,
    /// What `Texts::hint` says, if there is room for it below the rows.
    hint: [Rect; 2],
}
#[derive(Clone, Default)]
struct Texts {
    facts: String,
    status: String,
    selection: String,
    drag: String,
    /// What is being dragged over the window.
    held: String,
    /// Below the rows: what to do with them, in large letters and in small ones. Empty if that goes without saying.
    hint: [String; 2],
}
/// What is to be extracted: entries (none = everything), what goes from their paths, what they are called together.
struct Choice {
    entries: Vec<u32>,
    prefix: String,
    what: String,
}
pub struct ArchiveView {
    me: Weak<ArchiveView>,
    base: Base,
    app: Weak<App>,
    /// Its own hold: the view still fades out after the app has let go.
    session: Rc<Session>,
    extract: Rc<Button>,
    add: Rc<Button>,
    delete: Rc<Button>,
    test: Rc<Button>,
    info: Rc<Button>,
    /// Only for Furl's own archives.
    versions: Rc<Button>,
    search: Rc<TextField>,
    up: Rc<Button>,
    crumbs: Rc<Breadcrumb>,
    list: Rc<ArchiveList>,
    /// Opens the only image in an archive that has nothing else in it.
    look: Rc<Button>,
    bar: Rc<CompositionBar>,
    worker: LatestWorker,
    /// To the first result, as soon as there are any.
    go_there: Cell<bool>,
    places: Cell<Places>,
    texts: RefCell<Texts>,
    /// The folder under what is held, if any.
    drop_folder: RefCell<Option<String>>,
    turn: Cell<Fade>,
    dragged: Cell<Fade>,
    wait: Cell<Fade>,
    loading_since: Cell<f64>,
    searching: Cell<bool>,
}
impl ArchiveView {
    pub fn new(app: &Weak<App>, session: &Rc<Session>) -> Rc<Self> {
        let view = Rc::new_cyclic(|me: &Weak<Self>| Self {
            me: me.clone(),
            base: Base::new(me),
            app: app.clone(),
            session: session.clone(),
            extract: Button::new(t!("Unfurl all"), Icon::Extract, Look::Accent),
            add: Button::new(t!("Add"), Icon::Add, Look::Ghost),
            delete: Button::new(t!("Delete"), Icon::Delete, Look::Ghost),
            test: Button::new(t!("Test"), Icon::Test, Look::Ghost),
            info: Button::new(t!("Info"), Icon::Info, Look::Ghost),
            versions: Button::new(t!("Versions"), Icon::History, Look::Ghost),
            search: TextField::new(t!("Search"), t!("Search the archive")),
            up: Button::new("", Icon::Up, Look::Ghost),
            crumbs: Breadcrumb::new(),
            list: ArchiveList::new(),
            look: Button::plain(t!("Look inside")),
            bar: CompositionBar::new(),
            worker: LatestWorker::default(),
            go_there: Cell::default(),
            places: Cell::default(),
            texts: RefCell::default(),
            drop_folder: RefCell::default(),
            turn: Cell::default(),
            dragged: Cell::default(),
            wait: Cell::default(),
            loading_since: Cell::default(),
            searching: Cell::default(),
        });
        view.set_up();
        view
    }
    fn set_up(&self) {
        let me = &self.me;
        WidgetExt::add(self, self.bar.clone());
        for (button, tag, tip, action) in [
            (
                &self.extract,
                "extract",
                words::with_keys("Extract to a folder", "Ctrl+E"),
                Self::extract_chosen as fn(&Self),
            ),
            (&self.add, "add", String::new(), Self::open_add_menu),
            (&self.delete, "delete", words::with_keys("Delete from the archive", "Del"), Self::delete_selection),
            (&self.test, "test", words::with_keys("Check the archive for errors", "F5"), |view: &Self| {
                view.app().test_archive()
            }),
            (&self.info, "info", String::new(), Self::show_info),
            (&self.versions, "versions", t!("View and manage saved versions").into(), Self::show_versions),
        ] {
            WidgetExt::add(self, button.clone()).set_tag(tag);
            button.set_tooltip(&tip);
            button.on_click(when(me, action));
        }
        self.extract.may_say([t!("Unfurl all"), ""]);
        let only_reads = self.app().only_reads();
        if !only_reads {
            self.extract.on_menu.set(when(me, |view: &Self| {
                open_menu_under(&view.ui(), view.extract.rect(), view.extract_entries(), 0);
            }));
        }
        self.add.show(!only_reads);
        self.delete.show(!only_reads);

        WidgetExt::add(self, self.search.clone()).set_tag("search");
        self.search.set_icon(Icon::Search);
        self.search.set_clearable();
        self.search.on_change.set_with(when_told(me, |view: &Self, text: &str| view.search(text)));
        self.search.on_enter.set(when(me, Self::go_to_results));
        let to_results = me.clone();
        self.search.on_key(move |e| {
            let view = to_results.upgrade().filter(|v| e.vk == key::DOWN && (v.worker.busy() || v.list.count() > 0));
            if let Some(view) = &view {
                view.go_to_results();
            }
            view.is_some()
        });

        WidgetExt::add(self, self.up.clone()).set_tag("up");
        self.up.set_label(t!("Up one folder"));
        self.up.set_tooltip(words::with_keys("Up one folder", "Backspace"));
        self.up.on_click(when(me, Self::go_up));
        WidgetExt::add(self, self.crumbs.clone());
        self.crumbs.on_go.set_with(when_told(me, |view: &Self, folder: &str| {
            view.stop_searching();
            view.browse(folder, true);
        }));
        self.crumbs.on_leave.set(when(me, |view: &Self| view.app().leave()));

        WidgetExt::add(self, self.list.clone());
        {
            let app = self.app();
            let s = app.settings.borrow();
            self.list.set_widths(&s.columns);
            self.list.set_sort(s.sort());
        }
        self.list.on_sort.set_with(when_told(me, |view: &Self, sort: &Sort| view.set_sort(*sort)));
        self.list.on_widths.set(when(me, |view: &Self| {
            view.app().settings.borrow_mut().columns = view.list.widths();
        }));
        self.list.on_activate.set_with(when_told(me, |view: &Self, &id: &NodeId| view.open_node(id)));
        self.list.on_menu.set_with(when_told(me, |view: &Self, &(id, at): &(NodeId, Point)| view.row_menu(id, at)));
        self.list.on_drag.set(when(me, |view: &Self| view.app().drag_out(view.list.selection())));
        self.list.list().on_selection.set(when(me, Self::selection_changed));
        WidgetExt::add(self, self.look.clone()).set_tag("look-inside");
        self.look.show(false);
        self.look.on_click(when(me, |view: &Self| view.list.rows().first().iter().for_each(|&&id| view.open_node(id))));
    }
    fn app(&self) -> Rc<App> {
        self.app.upgrade().expect("the app outlives its views")
    }
    pub fn list(&self) -> &ArchiveList {
        &self.list
    }
    pub fn search_field(&self) -> &TextField {
        &self.search
    }
    /// Another thread is still sorting.
    pub fn working(&self) -> bool {
        self.worker.busy()
    }
    pub fn shows(&self, session: &Rc<Session>) -> bool {
        Rc::ptr_eq(&self.session, session)
    }
    fn model(&self) -> Option<Arc<ArchiveModel>> {
        self.session.model.borrow().clone()
    }
    /// The contents on screen are those of the file. After a change the old ones are shown until the new ones are there. That
    /// can take a while: 7z and TAR archives have to be read from end to end.
    fn ready(&self) -> bool {
        self.model().is_some_and(|m| m.archive().is_some())
    }

    /// The session has its model now.
    pub fn model_ready(&self) {
        let (Some(model), s) = (self.model(), &self.session) else { return };
        let info = model.info();
        self.list.set_model(model.clone());
        self.bar.set(*model.kinds());
        let (something, ready) = (model.len() > 1, self.ready());
        self.extract.enable(something && ready);
        self.test.enable(something && ready);
        self.search.enable(something);
        self.add.enable(info.can_change && ready);
        self.info.enable(true);
        // Furl's own can always begin to keep some. Others have them or not.
        self.versions.show(info.format == Format::Furl || !info.versions.is_empty());
        self.versions.enable(ready);
        let only_read = self.only_read();
        self.add.set_tooltip(if info.can_change { "" } else { &only_read });
        let delete = words::with_keys("Delete from the archive", "Del");
        self.delete.set_tooltip(if info.can_change { &delete } else { &only_read });
        // What kind of archive it is goes without saying for Furl's own.
        let own = info.format == Format::Furl;
        let mut facts = if own { String::new() } else { format!("{}: ", info.format_name) };
        // of an image: the version of the archive around it
        let around = s.around.as_ref().and_then(|around| around.model.borrow().clone());
        let old = self.old_version(around.as_ref().unwrap_or(&model));
        if let Some(old) = &old {
            facts = t!("Version {} from {}: ", old.number, format::date(old.created));
        }
        if something {
            let (before, after) = (info.bytes_unpacked, info.bytes_packed);
            let files = format::plural(info.files.into(), "file", "files");
            facts += &format!("{files}, {}", format::size(before));
            // these all share what they have in common, so there is nothing to say about a single one
            let versions = format::plural(info.versions.len() as u64, "version", "versions");
            let saved = match info.versions.len() {
                // most of it may be free space
                _ if info.is_disk => String::new(),
                0 => {
                    facts += &t!(", packed to {}", format::size(after));
                    format::saved_text(before, after)
                }
                _ if old.is_some() || (own && !info.can_change) => String::new(),
                _ => t!("{} packed to {}", versions, format::size(after)),
            };
            if !saved.is_empty() {
                facts += &format!(", {saved}");
            }
        } else {
            facts += match (own, info.can_change) {
                (true, _) => t!("No files yet"),
                (false, true) => t!("no files yet"),
                (false, false) => t!("no files"),
            };
        }
        if info.encrypted {
            facts += t!(", protected");
        }
        if !info.flaw.is_empty() {
            facts += t!(". Furl couldn't read the latest changes"); // why stands with the versions, and in the results
        } else if model.ends_early {
            facts += t!(". The end of this archive is missing, so some files may be missing as well");
        } else if info.damaged {
            facts += t!(". This archive is damaged. Some files may be missing");
        } else if info.more_behind {
            facts += t!(". More files follow after the end of this TAR archive. Furl left them out");
        }
        self.texts.borrow_mut().facts = facts;
        // The roll settles by a few degrees, once.
        self.turn.snap(1.0);
        self.turn.go(0.0, self.now(), 0.7);
        self.search.set_text(&s.query.borrow());
        // Where to go is kept for the new contents.
        let scroll = s.scroll.get();
        if ready {
            s.scroll.set(0.0);
        }
        let folder = s.folder.take();
        self.browse_at(&folder, false, scroll);
        if self.ui().focused().is_none() {
            self.ui().focus(Some(&self.list.this()), false);
        }
    }
    /// The same contents, but the file is about to be replaced.
    pub fn model_detached(&self) {
        self.worker.cancel();
        self.session.scroll.set(self.list.scroll_offset());
        if let Some(model) = self.model() {
            self.list.swap_model(model);
        }
        // Looking around stays possible; everything that needs the file waits for model_ready().
        let all = [&self.extract, &self.add, &self.delete, &self.test, &self.versions, &self.look];
        all.iter().for_each(|b| b.enable(false));
    }

    // ---- where we are

    pub fn browse(&self, folder: &str, remember: bool) {
        self.browse_at(folder, remember, 0.0);
    }
    fn browse_at(&self, folder: &str, remember: bool, scroll: f64) {
        let (Some(model), s) = (self.model(), &self.session) else { return };
        let found = model.path(model.find_folder(folder)).to_string();
        let before = s.folder.replace(found.clone());
        if remember && found != before {
            s.back.borrow_mut().push(before.clone());
            s.forward.borrow_mut().clear();
        }
        // Coming up again, the folder we were in is the one to stand on.
        let below = match before.strip_prefix(&found[..]) {
            Some(rest) if !found.is_empty() => rest.strip_prefix('/'),
            below => below,
        };
        if let Some(below) = below.filter(|below| !below.is_empty()) {
            *s.focus_name.borrow_mut() = below.split('/').next().unwrap_or("").into();
        }
        let around = s.around.as_ref().map(|around| name_of(&around.path));
        self.crumbs.set(around.as_deref(), &self.title(), &found);
        self.up.enable(!found.is_empty() || around.is_some());
        self.list.select_none();
        self.list.set_focus_row(None, false);
        self.refresh(Some(scroll));
    }
    pub fn search(&self, text: &str) {
        *self.session.query.borrow_mut() = text.into();
        self.list.select_none();
        self.refresh(Some(0.0));
    }
    fn stop_searching(&self) {
        if self.searching.get() {
            self.search.set_text("");
            self.session.query.borrow_mut().clear();
        }
    }
    fn go_to_results(&self) {
        if self.worker.busy() {
            // what is on the screen is not what somebody has looked for
            self.go_there.set(true);
        } else if self.list.count() > 0 {
            self.ui().focus(Some(&self.list.this()), true);
            self.list.set_focus_row(Some(0), true);
            self.list.select_only(0);
            self.selection_changed();
        }
    }
    /// `scroll`: how far down the new rows begin. None: where the list is.
    fn refresh(&self, scroll: Option<f64>) {
        let (Some(model), s) = (self.model(), &self.session) else { return };
        self.go_there.set(false);
        let (folder, sort) = (model.find_folder(&s.folder.borrow()), self.list.sort());
        let query = Query::new(&s.query.borrow());
        let searching = !query.is_empty();
        let wanted = query.clone();
        let rows = move |model: &ArchiveModel, stop: &StopToken| {
            if searching { model.search(&wanted, sort, stop) } else { model.list(folder, sort, stop) }
        };
        if !searching && let Some(rows) = model.ready(folder, sort) {
            self.worker.cancel();
            return self.rows_ready(rows, query, scroll);
        }
        let many = if searching { model.len() } else { model.children(folder).len() };
        if many <= SYNC_LIMIT {
            self.worker.cancel();
            return self.rows_ready(rows(&model, &StopToken::new()), query, scroll);
        }
        // Too much for one frame. The old rows stay until the new ones are there.
        let me = self.me.clone();
        self.worker.run(
            &*self.app().host(),
            move |stop| Some(rows(&model, stop)).filter(|_| !stop.stopped()),
            move |rows| {
                if let Some(view) = me.upgrade() {
                    view.rows_ready(rows, query.clone(), scroll);
                }
            },
        );
        self.wait.snap(0.0);
        self.ui().cancel_timers(self.id());
        self.ui().after(
            PATIENCE,
            self.id(),
            when(&self.me, |view: &Self| {
                if view.worker.busy() {
                    view.wait.go(1.0, view.now(), MENU);
                    view.repaint();
                }
            }),
        );
    }
    fn rows_ready(&self, rows: Vec<NodeId>, query: Query, scroll: Option<f64>) {
        let (Some(model), s) = (self.model(), &self.session) else { return };
        let searching = !query.is_empty();
        self.wait.snap(0.0);
        self.searching.set(searching);
        let folders = rows.iter().filter(|&&id| model.node(id).folder).count() as u64;
        let files = rows.len() as u64 - folders;
        let name = s.focus_name.borrow().clone();
        let focus = rows.iter().position(|&id| !name.is_empty() && model.name(id) == name);
        self.hint(&model, &rows, searching);
        self.list.set_rows(rows, searching, query, scroll.is_none());
        if let Some(scroll) = scroll.filter(|scroll| *scroll > 0.0) {
            self.list.layout();
            self.list.scroll_to(scroll, true);
        }
        if let Some(row) = focus {
            self.list.layout();
            self.list.select_only(row);
            self.list.set_focus_row(Some(row), true);
        }
        if self.ready() {
            s.focus_name.borrow_mut().clear();
        }
        let (folder_text, file_text) =
            (format::plural(folders, "folder", "folders"), format::plural(files, "file", "files"));
        self.texts.borrow_mut().status = match (folders, files) {
            _ if searching => format::plural(folders + files, "match", "matches"),
            (0, _) => file_text,
            (_, 0) => folder_text,
            _ => format!("{folder_text}, {file_text}"),
        };
        self.crumbs.show(!searching);
        self.up.show(!searching);
        self.selection_changed();
        self.relayout();
        if self.go_there.take() {
            self.go_to_results();
        }
    }
    /// A backup of a whole PC only has one large file for each disk, and whoever looks for a letter has to know that it is in there. It is the same the other way round if Furl can't look into what it shows.
    fn hint(&self, model: &ArchiveModel, rows: &[NodeId], searching: bool) {
        let all = |is_it: &dyn Fn(NodeId) -> bool| !searching && !rows.is_empty() && rows.iter().all(|&id| is_it(id));
        // as Furl Backup makes them. Others may be anything, such as a collection of old floppy disks.
        let is_image = all(&|id| model.name(id).ends_with(".vhdx") && App::is_image(model, id));
        let one = rows.len() == 1;
        let hint = if is_image {
            let (title, note) = match one {
                true => (
                    t!("Your files are in this disk image"),
                    t!("Double-click it to see them. You don't have to unfurl all of it."),
                ),
                false => (
                    t!("Your files are in these disk images"),
                    t!("Double-click one to see them. You don't have to unfurl all of it."),
                ),
            };
            [title.into(), note.into()]
        } else if all(&|id| App::closed_drive(model, id).is_some()) {
            let kind = App::closed_drive(model, rows[0]).unwrap_or_default();
            let why = t!("Furl can't read files on {} drives.", kind);
            let title = t!("Furl can't look into this drive");
            [title.into(), format!("{why} {}", t!("You can still unfurl the whole image."))]
        } else {
            Default::default()
        };
        self.texts.borrow_mut().hint = hint;
        self.look.show(is_image && one);
        self.look.enable(self.ready());
    }
    fn step_history(&self, forward: bool) {
        let s = &self.session;
        let (from, to) = if forward { (&s.forward, &s.back) } else { (&s.back, &s.forward) };
        let Some(folder) = from.borrow_mut().pop() else { return };
        to.borrow_mut().push(s.folder.borrow().clone());
        self.browse(&folder, false);
    }
    fn go_up(&self) {
        let folder = self.session.folder.borrow().clone();
        if !folder.is_empty() {
            self.browse(folder.rfind('/').map_or("", |slash| &folder[..slash]), true);
        } else if self.session.around.is_some() {
            self.app().leave();
        }
    }
    fn set_sort(&self, sort: Sort) {
        self.list.set_sort(sort);
        {
            let app = self.app();
            let mut s = app.settings.borrow_mut();
            s.sort_column = sort.column as usize;
            s.sort_descending = sort.descending;
        }
        self.refresh(None);
    }
    fn sort_by(&self, column: Column) {
        let now = self.list.sort();
        let largest_first = matches!(column, Column::Size | Column::Modified);
        let descending = if now.column == column { !now.descending } else { largest_first };
        self.set_sort(Sort { column, descending });
    }

    // ---- what can be done

    fn selection_changed(&self) {
        let n = self.list.selected_count();
        self.delete.enable(n > 0 && self.ready() && self.can_change());
        let number = format::count(n as u64);
        self.extract.set_text(if n > 0 { t!("Unfurl {}", number) } else { t!("Unfurl all").into() });
        let bytes = || format::size(self.list.selection_totals().size);
        let text = if n > 0 { t!("{} selected, {}", number, bytes()) } else { String::new() };
        self.texts.borrow_mut().selection = text;
        self.repaint();
    }
    fn choice(&self) -> Choice {
        let (picked, model) = (self.list.selection(), self.model());
        let Some(model) = model.filter(|_| !picked.is_empty()) else {
            return Choice { entries: Vec::new(), prefix: String::new(), what: self.title() };
        };
        let one = if picked.len() == 1 { Some(picked[0]) } else { None };
        let prefix = match one {
            _ if !self.searching.get() => self.session.folder.borrow().clone(),
            // Results come from everywhere: keep their folders, except for a single one.
            Some(id) => folder_of(&model, id).into(),
            None => String::new(),
        };
        let what = one.map_or_else(|| format::plural(picked.len() as u64, "item", "items"), |id| model.name(id).into());
        Choice { entries: model.entries_of(&picked), prefix, what }
    }
    fn extract_chosen(&self) {
        let Choice { entries, prefix, what } = self.choice();
        self.app().extract_to(entries, prefix, what);
    }
    fn extract_entries(&self) -> Vec<MenuItem> {
        let archive = self.session.on_disk();
        let (beside, name) = (archive.parent().unwrap_or(archive).to_path_buf(), folder_name(&self.title()));
        let count = self.list.selected_count() as u64;
        let n = format::count(count);
        let beside_it = format!("\"{name}\\\"");
        // whole sentences, because every language puts these words into another order
        let [to, here, into_new] = match count {
            0 => [t!("Unfurl to...").into(), t!("Unfurl here").into(), t!("Unfurl to {}", beside_it)],
            1 => [
                t!("Unfurl selected to...").into(),
                t!("Unfurl selected here").into(),
                t!("Unfurl selected to {}", beside_it),
            ],
            _ => [
                t!("Unfurl {} selected to...", n),
                t!("Unfurl {} selected here", n),
                t!("Unfurl {} selected to {}", n, beside_it),
            ],
        };
        // A search may be done while the menu is open. "Selected" must not stand for everything then.
        let still = move |view: &Self| view.list.selected_count() as u64 == count;
        let into = |folder: PathBuf| {
            when(&self.me, move |view: &Self| {
                let Choice { entries, prefix, what } = view.choice();
                if still(view) {
                    view.app().extract_into(entries, prefix, folder.clone(), what);
                }
            })
        };
        let ask = when(&self.me, move |view: &Self| {
            if still(view) {
                view.extract_chosen();
            }
        });
        let to = MenuItem::new(to, Icon::Extract, ask).help(t!("Extract to a folder")).shortcut("Ctrl+E");
        if self.app().only_reads() {
            return vec![to]; // there is no folder beside it
        }
        vec![
            to,
            MenuItem::new(here, Icon::FolderOpen, into(beside.clone()))
                .help(t!("Extract to the same folder as the archive")),
            MenuItem::new(into_new, Icon::FolderAdd, into(beside.join(&name)))
                .help(t!("Extract to a new folder beside the archive")),
        ]
    }
    fn add_files(&self) {
        let app = self.app();
        app.add_to_archive(app.host().pick_files(), None);
    }
    fn add_folders(&self) {
        let app = self.app();
        app.add_to_archive(app.host().pick_folders(), None);
    }
    fn open_add_menu(&self) {
        let entries = vec![
            MenuItem::new(t!("Add files..."), Icon::Page, when(&self.me, Self::add_files)),
            MenuItem::new(t!("Add folder..."), Icon::Folder, when(&self.me, Self::add_folders)),
        ];
        open_menu_under(&self.ui(), self.add.rect(), entries, 0);
    }
    fn row_menu(&self, id: NodeId, at: Point) {
        let Some(model) = self.model() else { return };
        let me = &self.me;
        let (changes, only_reads) = (self.can_change() && self.ready(), self.app().only_reads());
        let mut entries = Vec::new();
        if id == ROOT {
            if !only_reads {
                entries.push(MenuItem::new(t!("Add files..."), Icon::Add, when(me, Self::add_files)).enabled(changes));
                entries.push(
                    MenuItem::new(t!("Add folder..."), Icon::FolderAdd, when(me, Self::add_folders)).enabled(changes),
                );
                entries.push(MenuItem::line());
            }
            let all = when(me, |view: &Self| {
                view.list.select_all();
                view.selection_changed();
            });
            let some = self.list.count() > 0;
            entries.push(MenuItem::new(t!("Select all"), Icon::None, all).shortcut("Ctrl+A").enabled(some));
            entries.push(MenuItem::line());
            for (text, keys, column) in [
                (t!("Sort by name"), "Ctrl+F3", Column::Name),
                (t!("Sort by type"), "Ctrl+F4", Column::Type),
                (t!("Sort by date"), "Ctrl+F5", Column::Modified),
                (t!("Sort by size"), "Ctrl+F6", Column::Size),
            ] {
                let icon = if self.list.sort().column == column { Icon::Check } else { Icon::None };
                let sort = when(me, move |view: &Self| view.sort_by(column));
                entries.push(MenuItem::new(text, icon, sort).shortcut(keys));
            }
        } else {
            let icon = if model.node(id).folder { Icon::FolderOpen } else { Icon::OpenFile };
            entries.push(
                MenuItem::new(t!("Open"), icon, when(me, move |view: &Self| view.open_node(id))).shortcut("Enter"),
            );
            let name = model.name(id).to_string();
            if self.searching.get() {
                let (folder, name) = (folder_of(&model, id).to_string(), name.clone());
                let show = when(me, move |view: &Self| {
                    view.stop_searching();
                    *view.session.focus_name.borrow_mut() = name.clone();
                    view.browse(&folder, true);
                });
                entries.push(MenuItem::new(t!("Open containing folder"), Icon::Folder, show));
            }
            entries.push(MenuItem::line());
            entries.extend(self.extract_entries());
            entries.push(MenuItem::line());
            let copy = when(me, move |view: &Self| _ = view.app().host().set_clipboard(&name));
            entries.push(MenuItem::new(t!("Copy name"), Icon::Copy, copy));
            let delete = MenuItem::new(t!("Delete"), Icon::Delete, when(me, Self::delete_selection));
            if !only_reads {
                entries.push(delete.shortcut("Del").enabled(changes).danger());
            }
        }
        open_menu(&self.ui(), at, entries);
    }
    /// In the middle of what the rows leave free. Nothing if that isn't enough.
    fn place_hint(&self, table: Rect) -> [Rect; 2] {
        let (ui, t) = (self.ui(), self.texts.borrow());
        let mut free = table;
        free.cut_top(HEADER + self.list.count() as f32 * self.list.list().row_height(), 0.0);
        let w = (free.w - 48.0).min(460.0 * ui.text().room());
        let note = ui.text().measure_in(&t.hint[1], Type::Row.wrapped(), w).h;
        let button = if self.look.visible() { 16.0 + 32.0 } else { 0.0 };
        let high = 24.0 + 4.0 + note + button;
        if t.hint[0].is_empty() || free.h < high + 24.0 {
            self.look.place(Rect::default());
            return Default::default();
        }
        let mut r = free.middle(w, high);
        let places = [r.cut_top(24.0, 4.0), r.cut_top(note, 16.0)];
        self.look.place(r.middle(self.look.measure(0.0).w, 32.0));
        places
    }
    fn open_node(&self, id: NodeId) {
        let Some(model) = self.model() else { return };
        if !model.node(id).folder {
            return self.app().open_entry(id);
        }
        self.stop_searching();
        self.browse(model.path(id), true);
    }
    fn delete_selection(&self) {
        let picked = self.list.selection();
        let Some(model) = self.model().filter(|_| !picked.is_empty() && self.ready()) else { return };
        if !self.can_change() {
            return self.say_only_read();
        }
        // an archive can have a file with the name of a folder
        let end = |id| if model.node(id).folder { "/" } else { "" };
        let paths: Vec<String> = picked.iter().map(|&id| format!("{}{}", model.path(id), end(id))).collect();
        let totals = self.list.selection_totals();
        let (one, bytes) = (picked.len() == 1, format::size(totals.size));
        let what = if one {
            format!("\"{}\"", model.name(picked[0]))
        } else {
            format::plural(picked.len() as u64, "item", "items")
        };
        let note = if one && !model.node(picked[0]).folder {
            t!("Uncompressed size: {}.", bytes)
        } else {
            t!("{} ({} uncompressed).", format::plural(totals.files, "file", "files"), bytes)
        };
        let earlier = match model.info().versions.is_empty() {
            true => t!("This cannot be undone."),
            false => t!("Earlier versions won't change."),
        };
        let note = format!("{note} {} {earlier}", t!("Files outside the archive are not touched."));
        let delete = when(&self.app, move |app: &App| app.delete_from_archive(paths.clone()));
        let title = t!("Delete {} from this archive?", what);
        confirm(&self.ui(), &title, &note, (t!("Delete"), Look::Danger), t!("Cancel"), delete);
    }
    fn show_info(&self) {
        if let Some(model) = self.model() {
            self.ui().open(info_dialog(&model, &self.session.path));
        }
    }
    pub fn show_versions(&self) {
        self.show_versions_with(&[]);
    }
    /// `picked`: the numbers of those that are selected in the list, or none for the one on screen.
    pub fn show_versions_with(&self, picked: &[u32]) {
        if let Some(model) = self.model().filter(|_| self.ready()) {
            self.ui().open(versions_sheet(&self.app(), &self.session, &model, picked));
        }
    }
    /// What is on screen is not the latest one.
    fn old_version(&self, model: &ArchiveModel) -> Option<Version> {
        let info = model.info();
        info.versions.iter().rev().skip(1).find(|v| v.number == info.version).cloned()
    }
    fn can_change(&self) -> bool {
        self.model().is_some_and(|m| m.info().can_change)
    }
    /// Why nothing can be added or deleted.
    fn only_read(&self) -> String {
        let Some(model) = self.model() else { return String::new() };
        let info = model.info();
        if self.app().only_reads() {
            return t!("You can only read this backup here").into();
        }
        if info.is_disk {
            return t!("Disk images are read-only").into();
        }
        if info.format == Format::Other {
            return t!("{} archives are read-only", info.format_name);
        }
        if self.old_version(&model).is_some() {
            return t!("Only the latest version can be changed").into();
        }
        // Others of its kind can be changed. This one has something in it that would get lost.
        t!("This {} archive is read-only", info.format_name)
    }
    fn say_only_read(&self) {
        self.ui().toast(self.only_read(), Icon::Info);
    }
    fn say_drop(&self) {
        let folder = self.drop_folder.borrow().clone().unwrap_or_else(|| self.session.folder.borrow().clone());
        let place = if folder.is_empty() { self.title() } else { folder.rsplit('/').next().unwrap_or("").into() };
        let mut t = self.texts.borrow_mut();
        t.drag = t!("Release to add {} to {}", t.held, place);
        drop(t);
        self.repaint();
    }
}
/// Where it lies: "a/b" for "a/b/c".
fn folder_of(model: &ArchiveModel, id: NodeId) -> &str {
    &model.path(id)[..(model.node(id).name_at as usize).saturating_sub(1)]
}
impl View for ArchiveView {
    fn title(&self) -> String {
        name_of(&self.session.path)
    }
    /// If there is nothing else in this window: only from something in it back to the archive.
    fn has_back(&self) -> bool {
        let is_old = || self.model().is_some_and(|m| self.old_version(&m).is_some());
        !self.app().only_reads() || self.session.around.is_some() || is_old()
    }
    fn shown(&self) {
        self.loading_since.set(self.now());
        if self.model().is_some() {
            self.model_ready();
        } else {
            let all = [&self.extract, &self.add, &self.delete, &self.test, &self.info, &self.versions, &self.up];
            all.iter().for_each(|b| b.enable(false));
            self.versions.show(false); // nobody knows yet what it is
            self.search.enable(false);
            if let Some(around) = &self.session.around {
                // nobody has to wait for a large one
                self.crumbs.set(Some(&name_of(&around.path)), &self.title(), "");
                self.up.enable(true);
            }
        }
        if !self.ready() {
            self.ui().after(
                PATIENCE,
                self.id(),
                when(&self.me, |view: &Self| {
                    view.wait.go(1.0, view.now(), VIEW);
                    view.repaint();
                }),
            );
        }
    }
    /// One step at a time: the search, the selection, an old version, then the archive itself. From an image back to the archive around it.
    fn back(&self) {
        if !self.search.is_empty() {
            self.search.set_text("");
            self.search("");
            self.ui().focus(Some(&self.list.this()), self.ui().focus_visible());
        } else if self.list.selected_count() > 0 {
            self.list.select_none();
            self.selection_changed();
        } else if self.model().is_some_and(|m| self.old_version(&m).is_some()) {
            self.app().show_version(None);
        } else {
            self.app().leave();
        }
    }
    fn forward(&self) {
        self.step_history(true);
    }
    fn shortcut(&self, e: &KeyEvent) -> bool {
        const A: u16 = key::of('A');
        const E: u16 = key::of('E');
        const F: u16 = key::of('F');
        if self.model().is_none() {
            return false;
        }
        let Mods { ctrl, shift, alt } = e.mods;
        match e.vk {
            F if ctrl && !alt && !shift => {
                self.ui().focus(Some(&self.search.this()), true);
                self.search.select_all();
            }
            E if ctrl && !alt => self.extract.invoke(),
            A if ctrl && !alt => {
                self.list.select_all();
                self.selection_changed();
            }
            key::F5 if !ctrl => self.test.invoke(),
            key::DELETE if !ctrl && !alt => self.delete_selection(),
            key::BACK if !ctrl => self.go_up(),
            key::UP if alt => self.go_up(),
            key::LEFT if alt => self.step_history(false),
            key::RIGHT if alt => self.step_history(true),
            key::ENTER if alt => self.show_info(),
            key::F3 if ctrl && !alt && !shift => self.sort_by(Column::Name),
            key::F4 if ctrl && !alt && !shift => self.sort_by(Column::Type),
            key::F5 if ctrl && !alt && !shift => self.sort_by(Column::Modified),
            key::F6 if ctrl && !alt && !shift => self.sort_by(Column::Size),
            _ => return false,
        }
        true
    }
    fn takes_drop(&self) -> bool {
        self.can_change() && self.ready()
    }
    fn refuse_drop(&self) {
        if self.ready() {
            self.say_only_read();
        }
    }
    fn drag(&self, files: Option<&DragFiles>) {
        if let Some(files) = files {
            self.texts.borrow_mut().held = match &files.paths[..] {
                [path] => name_of(path),
                paths => format::plural(paths.len() as u64, "item", "items"),
            };
            self.drop_folder.take();
            self.say_drop();
        } else {
            self.list.set_drop_row(None);
        }
        self.dragged.go(if files.is_some() { 1.0 } else { 0.0 }, self.now(), MENU);
        self.repaint();
    }
    fn drag_move(&self, p: Point) {
        // Near the ends of the list it scrolls along, so that every folder can be reached.
        let l = self.list.rect();
        let (above, below) = (l.y + HEADER + 20.0 - p.y, p.y - l.bottom() + 20.0);
        if l.contains(p) && (above > 0.0 || below > 0.0) {
            self.list.scroll_to(self.list.scroll_offset() + if above > 0.0 { -12.0 } else { 12.0 }, true);
        }
        let Some(model) = self.model() else { return };
        let row = self.list.row_at(p).filter(|&row| model.node(self.list.node_at(row)).folder);
        self.list.set_drop_row(row);
        let target = row.map(|row| model.path(self.list.node_at(row)).to_string());
        if self.drop_folder.replace(target.clone()) != target {
            self.say_drop();
        }
    }
    fn drop_files(&self, paths: Vec<PathBuf>) {
        let into = self.drop_folder.take();
        self.app().add_to_archive(paths, into);
    }
}
impl Widget for ArchiveView {
    fn base(&self) -> &Base {
        &self.base
    }
    fn layout(&self) {
        let mut r = self.rect().inset_by(24.0, 0.0);
        let mut p = Places::default();
        r.cut_top(2.0, 0.0);
        let mut head = r.cut_top(60.0, 10.0);
        p.roll = head.cut_left(76.0, 14.0);
        p.name = head.cut_top(26.0, 0.0);
        p.facts = head.cut_top(18.0, 2.0);
        self.bar.place(head.cut_top(14.0, 0.0));

        let mut tools = r.cut_top(32.0, 6.0);
        self.extract.place(tools.cut_left(self.extract.measure(0.0).w, 10.0));
        // On a narrow window the search field gives way first, then the labels stay and it stops at a usable width.
        let buttons = [&self.add, &self.delete, &self.test, &self.info, &self.versions];
        let buttons = buttons.into_iter().filter(|b| b.visible()).map(|b| (b, b.measure(0.0).w));
        let rest = tools.w - buttons.clone().map(|(_, w)| w + 2.0).sum::<f32>() - 10.0;
        self.search.place(tools.cut_right((tools.w * 0.36).min(rest).clamp(170.0, 300.0), 12.0));
        for (button, w) in buttons {
            button.place(tools.cut_left(w, 2.0));
        }

        let mut path = r.cut_top(32.0, 2.0);
        p.results = path;
        // Hung out by its padding, so that the arrow itself lines up with the text below.
        self.up.place(path.cut_left(22.0, 6.0).middle(22.0, 28.0).moved(-6.0, 0.0).widened(6.0));
        self.crumbs.place(path);

        p.status = r.cut_bottom(32.0, 0.0);
        // The table reaches a little into the margin so its text lines up with everything above.
        p.message = rect(r.x - 14.0, r.y, r.w + 28.0, r.h);
        self.list.place(p.message);
        p.hint = self.place_hint(p.message);
        self.places.set(p);
    }
    fn paint(&self, c: &Canvas) {
        // A list that scrolls with a rubber band changes the texts while it is painted.
        let (p, t, model) = (self.places.get(), self.texts.borrow().clone(), self.model());
        let wait = c.follow(&self.wait);

        // Header
        let roll = Roll::fitted(56.0, c.scale);
        if let Some(model) = &model {
            let turn = c.follow(&self.turn) * 26.0;
            roll.draw_still_left(c, p.roll, &bands_of(c.theme, model.stripes()), turn);
            c.text(p.facts, &t.facts, Type::Row.tabular(), c[Tok::Text2]);
        } else {
            roll.draw_still_left(c, p.roll, &[band(c[Tok::Surface3], 1.0)], 0.0);
            c.text(p.facts, t!("Opening..."), Type::Row, c[Tok::Text2].alpha(wait));
        }
        let file = c.text_engine.fit_middle(&self.title(), Type::Heading, p.name.w - 28.0);
        if model.as_ref().is_some_and(|m| m.info().encrypted) {
            let w = c.measure(&file, Type::Heading).w;
            let lock = rect(p.name.x + w + 6.0, p.name.y + 1.0, 16.0, p.name.h);
            c.icon_sized(lock, Icon::Lock, c[Tok::Text2], 14.0);
        }
        c.text(p.name, &file, Type::Heading, c[Tok::Text1]);

        // While searching, the path line says so instead.
        let searching = self.searching.get();
        if searching && model.is_some() {
            let results = t!("Results for \"{}\"", self.session.query.borrow());
            c.text(p.results, &results, Type::RowStrong, c[Tok::Text1]);
        }
        self.paint_children(c);

        // An empty table explains itself.
        if let Some(model) = model.filter(|_| self.list.count() == 0 && !self.worker.busy()) {
            let (title, note) = match (searching, model.len() <= 1) {
                (true, _) => (t!("Nothing found"), t!("Try a shorter search or a pattern like *.png")),
                (false, true) => (t!("This archive is empty"), ""),
                (false, false) => (t!("This folder is empty"), ""),
            };
            let note = if !searching && self.can_change() { t!("Drop files here to add them") } else { note };
            let mut area = p.message;
            area.cut_top(HEADER, 0.0);
            let mut area = area.middle(area.w, 50.0);
            c.text(area.cut_top(24.0, 2.0), title, Type::BodyStrong.centre(), c[Tok::Text1]);
            c.text(area.cut_top(20.0, 0.0), note, Type::Row.centre(), c[Tok::Text2]);
        }

        let [title, note] = &t.hint;
        if p.hint[0].h > 0.0 {
            c.text(p.hint[0], title, Type::BodyStrong.centre(), c[Tok::Text1]);
            c.text_top(p.hint[1], note, Type::Row.centre().wrapped(), c[Tok::Text2]);
        }

        // Status line
        let l = self.list.rect();
        c.hline(l.x, l.right(), p.status.y, c[Tok::Line]);
        c.text(p.status, &t.status, Type::Caption.tabular(), c[Tok::Text2]);
        c.text(p.status, &t.selection, Type::CaptionStrong.end().tabular(), c[Tok::Text1]);

        // Working on something that takes longer than a blink: a thin line runs under the table header.
        if (!self.ready() || self.worker.busy()) && wait > 0.0 {
            let (y, w) = (l.y + HEADER - 2.0, l.w * 0.22);
            let t = ((c.now - self.loading_since.get()) % 1.4 / 1.4) as f32;
            let _clip = c.clip(rect(l.x, y, l.w, 2.0));
            if motion_enabled() {
                let x = l.x - w + (l.w + w) * ease(Ease::InOut, t);
                c.fill(rect(x, y, w, 2.0), c[Tok::Accent].alpha(wait), 1.0);
                c.request_frame();
            } else {
                c.fill(rect(l.x, y, l.w, 2.0), c[Tok::Accent].alpha(0.6 * wait), 0.0);
            }
        }
        let drag = c.follow(&self.dragged);
        if drag > 0.0 {
            let style = Type::RowStrong.centre();
            let (m, w) = (p.message, (c.measure(&t.drag, style).w + 40.0).min(p.message.w - 40.0));
            let pill = rect(m.centre().x - w / 2.0, m.bottom() - 54.0 + 8.0 * (1.0 - drag), w, 38.0);
            let _fade = c.layer(drag, pill.inset(-30.0));
            c.shadow(pill, 10.0, 20.0, 5.0, if c.theme.dark { 0.5 } else { 0.2 });
            c.fill(pill, c[Tok::Accent], 10.0);
            c.text(pill.inset_by(14.0, 0.0), &t.drag, style, c[Tok::OnAccent]);
        }
        self.bar.paint_legend(c);
    }
    fn role(&self) -> Role {
        Role::Group
    }
    fn label(&self) -> String {
        self.title()
    }
    fn value(&self) -> String {
        let t = self.texts.borrow();
        let hint = t.hint.iter().filter(|x| !x.is_empty()).map(|x| format!(". {}", x.trim_end_matches('.')));
        t.facts.clone() + &hint.collect::<String>()
    }
}
