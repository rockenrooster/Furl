//! What an archive that unpacks itself shows when somebody starts it: what is in it and where it goes.
use std::cell::Cell;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use furl_engine::Entry;
use windows::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;

use super::View;
use super::job_view::JobView;
use crate::base::format;
use crate::base::geom::*;
use crate::core::app::App;
use crate::core::archive_model::{ArchiveModel, ROOT};
use crate::core::draft::documents;
use crate::core::names::{bare_name, folder_name, visible_name};
use crate::core::scan::name_of;
use crate::gfx::canvas::Canvas;
use crate::gfx::icons::Icon;
use crate::gfx::roll::{Roll, bands_of};
use crate::gfx::text::Type;
use crate::gfx::theme::Tok;
use crate::ui::controls::{Button, Checkbox, Look};
use crate::ui::text_field::TextField;
use crate::ui::widget::*;

const ROLL: Size = size(106.0, 76.0);
/// Of the words beside the roll, without the comment.
const WORDS: f32 = 24.0 + 2.0 + 20.0;
/// As much of the comment as fits into so much.
const COMMENT: f32 = 6.0 * 17.0;

/// Where things go unless somebody wants something else: beside the archive, in a folder of their own if there are several.
pub fn suggested_folder(archive: &Path, model: &ArchiveModel) -> PathBuf {
    place_for(archive, model.children(ROOT).len() > 1)
}
/// The same without a model.
pub fn suggested_folder_of(archive: &Path, entries: &[Entry]) -> PathBuf {
    let first = |e: &Entry| e.path.split('/').next().unwrap_or("").to_string();
    let mut names = entries.iter().map(first);
    let one = names.next();
    place_for(archive, names.any(|name| Some(name) != one))
}
fn place_for(archive: &Path, several: bool) -> PathBuf {
    let beside = archive.parent().unwrap_or(Path::new(""));
    // it may lie on a DVD, or where only administrators can write
    let place = if can_write(beside) { beside.to_path_buf() } else { documents() };
    if several { place.join(folder_name(&name_of(archive))) } else { place }
}
fn can_write(folder: &Path) -> bool {
    let probe = folder.join(format!("furl-{}.tmp", std::process::id()));
    let mut how = std::fs::OpenOptions::new();
    how.write(true).create_new(true).custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0).open(probe).is_ok()
}

#[derive(Clone, Copy, Default)]
struct Places {
    roll: Rect,
    name: Rect,
    facts: Rect,
    comment: Rect,
    label: Rect,
}
pub struct UnfurlView {
    me: Weak<UnfurlView>,
    base: Base,
    app: Weak<App>,
    name: String,
    facts: String,
    comment: String,
    model: Arc<ArchiveModel>,
    folder: Rc<TextField>,
    browse: Rc<Button>,
    /// Only if there is something to be opened afterwards.
    open: Rc<Checkbox>,
    go: Rc<Button>,
    cancel: Rc<Button>,
    places: Cell<Places>,
}
impl UnfurlView {
    /// `opens`: the file that is opened afterwards if the tick stays, or empty.
    pub fn new(
        app: &Rc<App>, archive: &Path, model: Arc<ArchiveModel>, folder: &Path, opens: &str, tick: bool,
    ) -> Rc<Self> {
        let info = model.info();
        let files = format::plural(info.files.into(), "file", "files");
        let facts = format!("{files}, {}", format::size_round(info.bytes_unpacked));
        let comment = info.comment.lines().map(visible_name).collect::<Vec<_>>().join("\n").trim().to_string();
        let opened = visible_name(opens.trim_start_matches('/'));
        let view = Rc::new_cyclic(|me: &Weak<Self>| Self {
            me: me.clone(),
            base: Base::new(me),
            app: Rc::downgrade(app),
            name: bare_name(&name_of(archive)).into(),
            facts,
            comment,
            model,
            folder: TextField::new("Unfurl to", "Folder"),
            browse: Button::plain("Browse"),
            open: Checkbox::new(format!("Open {opened} afterwards")),
            go: Button::new("Unfurl", Icon::Extract, Look::Accent),
            cancel: Button::plain("Cancel"),
            places: Cell::default(),
        });
        view.add(view.folder.clone()).set_tag("folder");
        view.folder.set_text(&folder.display().to_string());
        view.folder.on_change.set_with(when_told(&view.me, |v: &Self, _: &str| v.folder.set_error(false)));
        let me = view.me.clone();
        view.folder.on_key(move |e| {
            let enter = e.vk == key::ENTER;
            if let Some(view) = me.upgrade().filter(|_| enter) {
                view.start();
            }
            enter
        });
        view.add(view.browse.clone()).set_tag("browse");
        view.browse.on_click(when(&view.me, Self::browse));
        view.add(view.open.clone()).set_tag("open-after");
        view.open.set_on(tick);
        view.open.show(!opens.is_empty());
        view.add(view.go.clone()).set_tag("unfurl");
        view.go.set_tooltip("Extract everything to this folder");
        view.go.on_click(when(&view.me, Self::start));
        view.add(view.cancel.clone()).set_tag("cancel");
        view.cancel.on_click(when(&view.app, |app: &App| app.host().close_window()));
        view
    }
    fn browse(&self) {
        let Some(app) = self.app.upgrade() else { return };
        // the nearest one that is there already
        let typed = PathBuf::from(self.folder.text());
        let start = typed.ancestors().find(|p| p.is_dir()).unwrap_or(&typed);
        if let Some(picked) = app.host().pick_folder("Unfurl to", start) {
            self.folder.set_text(&picked.display().to_string());
            self.folder.set_error(false);
        }
    }
    pub fn start(&self) {
        let Some(app) = self.app.upgrade() else { return };
        let text = self.folder.text();
        let folder = Path::new(text.trim());
        // where a program is started from means nothing to whoever has clicked on it
        if !folder.is_absolute() {
            self.folder.set_error(true);
            return self.ui().focus(Some(&self.folder.this()), true);
        }
        app.unfurl_to(folder, self.open.on());
    }
    /// The comment, or as much of it as there is room for.
    fn shown_comment(&self, width: f32) -> (String, f32) {
        if self.comment.is_empty() {
            return Default::default();
        }
        let (ui, look) = (self.ui(), Type::Caption.wrapped());
        let height = |text: &str| ui.text().measure_in(text, look, width).h;
        let mut text = self.comment.clone();
        while height(&text) > COMMENT {
            let trimmed = text.trim_end_matches("...");
            let end = trimmed.len() * 9 / 10;
            if end == 0 {
                text = "...".into();
                break;
            }
            text.truncate(text.floor_char_boundary(end));
            text.truncate(text.trim_end().len());
            if text.is_empty() {
                text = "...".into();
                break;
            }
            text += "...";
        }
        let h = height(&text).ceil();
        (text, h)
    }
}
impl View for UnfurlView {
    fn title(&self) -> String {
        self.name.clone()
    }
    fn has_back(&self) -> bool {
        false
    }
    fn back(&self) {
        if let Some(app) = self.app.upgrade() {
            app.host().close_window();
        }
    }
    fn shown(&self) {
        let ui = self.ui();
        ui.focus(Some(&self.go.this()), ui.focus_visible());
    }
    fn wants_more(&self) -> Size {
        let words = JobView::SMALL.w - 40.0 - ROLL.w - 14.0;
        let comment = self.shown_comment(words).1;
        let upper = ROLL.h.max(WORDS + if comment > 0.0 { 8.0 + comment } else { 0.0 });
        let open = if self.open.visible() { 12.0 + 24.0 } else { 0.0 };
        let all = 8.0 + upper + 16.0 + 18.0 + 4.0 + 32.0 + open + 20.0 + 32.0 + 16.0;
        size(0.0, all - JobView::SMALL.h)
    }
}
impl Widget for UnfurlView {
    fn base(&self) -> &Base {
        &self.base
    }
    fn layout(&self) {
        let mut r = self.rect().inset_by(20.0, 0.0);
        r.cut_top(8.0, 0.0);
        r.cut_bottom(16.0, 0.0);
        let mut row = r.cut_bottom(32.0, 20.0);
        self.cancel.place(row.cut_right(self.cancel.measure(0.0).w.max(96.0), 8.0));
        self.go.place(row.cut_right(self.go.measure(0.0).w.max(112.0), 8.0));
        if self.open.visible() {
            let line = r.cut_bottom(24.0, 12.0);
            self.open.place(rect(line.x, line.y, self.open.measure(0.0).w.min(line.w), line.h));
        }
        let mut field = r.cut_bottom(32.0, 4.0);
        self.browse.place(field.cut_right(self.browse.measure(0.0).w.max(84.0), 8.0));
        self.folder.place(field);
        let label = r.cut_bottom(18.0, 16.0);
        let roll = r.cut_left(ROLL.w, 14.0);
        let comment = self.shown_comment(r.w).1;
        let mut words = r;
        if comment == 0.0 {
            words = rect(r.x, r.y, r.w, ROLL.h).middle(r.w, WORDS);
        }
        let name = words.cut_top(24.0, 2.0);
        let facts = words.cut_top(20.0, 8.0);
        let comment = rect(words.x, words.y, words.w, comment);
        self.places.set(Places { roll: rect(roll.x, roll.y, ROLL.w, ROLL.h), name, facts, comment, label });
    }
    fn paint(&self, c: &Canvas) {
        let p = self.places.get();
        let bands = bands_of(c.theme, self.model.stripes());
        Roll::with(p.roll.h / 2.0, 4.0, 1.1, 0.19, 1.35).draw_still(c, p.roll, &bands, 0.0);
        let name = c.text_engine.fit_middle(&visible_name(&self.name), Type::BodyStrong, p.name.w);
        c.text(p.name, &name, Type::BodyStrong, c[Tok::Text1]);
        c.text(p.facts, &self.facts, Type::Row.tabular(), c[Tok::Text2]);
        if p.comment.h > 0.0 {
            let (text, _) = self.shown_comment(p.comment.w);
            c.text_top(p.comment, &text, Type::Caption.wrapped(), c[Tok::Text1]);
        }
        c.text(p.label, "Unfurl to", Type::Caption, c[Tok::Text2]);
        self.paint_children(c);
    }
    fn role(&self) -> Role {
        Role::Group
    }
    fn label(&self) -> String {
        let comment = if self.comment.is_empty() { String::new() } else { format!(" {}", self.comment) };
        format!("{}. {}.{comment}", self.name, self.facts)
    }
}
