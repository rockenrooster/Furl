//! New archive: what goes in on the left, how to pack it on the right.
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use furl_engine::{CREATABLE_FORMATS, Errc, Error, Format, Level, StopToken, format_of};

use super::dialogs::confirm;
use super::{DragFiles, View};
use crate::base::format;
use crate::base::geom::*;
use crate::base::kinds::kind_of;
use crate::core::app::App;
use crate::core::draft::{Draft, DraftItem, free_name, password_strength};
use crate::core::scan::{ScanTotals, name_of, scan};
use crate::core::worker::Inbox;
use crate::engine;
use crate::gfx::canvas::Canvas;
use crate::gfx::icons::Icon;
use crate::gfx::text::Type;
use crate::gfx::theme::Tok;
use crate::ui::anim::{Fade, MENU, Moves};
use crate::ui::controls::{Button, CompositionBar, Look, Switch};
use crate::ui::dialog::Dialog;
use crate::ui::list::{List, ListState, RowLook};
use crate::ui::menu::{MenuItem, open_menu, open_menu_under};
use crate::ui::scroll::ScrollView;
use crate::ui::text_field::TextField;
use crate::ui::widget::*;

type SharedDraft = Rc<RefCell<Draft>>;

const FORM_WIDTH: f32 = 352.0;
const LABEL: f32 = 20.0;
/// Wider than this, names and sizes would lose sight of each other.
const PAGE_WIDTH: f32 = 1320.0;

// ---- what goes in

struct InputList {
    me: Weak<InputList>,
    base: Base,
    list: ListState,
    app: Weak<App>,
    draft: SharedDraft,
    on_cross: Cell<bool>,
    on_remove: Handler<usize>,
}
impl InputList {
    fn new(app: &Weak<App>, draft: &SharedDraft) -> Rc<Self> {
        let list = Rc::new_cyclic(|me: &Weak<Self>| Self {
            me: me.clone(),
            base: Base::new(me),
            list: ListState::new(36.0, false, false),
            app: app.clone(),
            draft: draft.clone(),
            on_cross: Cell::default(),
            on_remove: Handler::default(),
        });
        list.set_up(list.me.clone());
        list.set_tag("inputs");
        list
    }
    fn cross_of(row: &Rect) -> Rect {
        rect(row.right() - 40.0, row.y, 28.0, row.h).middle(24.0, 24.0)
    }
    fn crossed_row(&self, p: Point) -> Option<usize> {
        self.row_at(p).filter(|&row| Self::cross_of(&self.row_rect(row)).contains(p))
    }
}
impl List for InputList {
    fn list(&self) -> &ListState {
        &self.list
    }
    fn count(&self) -> usize {
        self.draft.borrow().items.len()
    }
    fn paint_row(&self, c: &Canvas, row: usize, r: Rect, look: RowLook) {
        let item = &self.draft.borrow().items[row];
        let card = r.inset_by(6.0, 1.0);
        if look.selected && look.active {
            c.fill(card, c[Tok::Surface3], 6.0);
            c.fill(rect(card.x, card.y + 9.0, 3.0, card.h - 18.0), c[Tok::Accent], 1.5);
        } else if look.hot || look.selected {
            c.fill(card, c[Tok::Surface2], 6.0);
        }
        if look.ring {
            c.stroke_wide(card, c[Tok::Focus], 6.0, 2.0);
        }
        let mut line = r;
        line.cut_right(48.0, 0.0);
        line.cut_left(18.0, 0.0);
        let name = match name_of(&item.path) {
            name if name.is_empty() => item.path.display().to_string(),
            name => name,
        };
        let kind = kind_of(&name);
        let (icon, ink) = if item.folder { (Icon::FolderFill, c[Tok::Text2]) } else { (Icon::of(kind), c[kind]) };
        c.icon(line.cut_left(16.0, 12.0), icon, ink);
        let number = Type::Row.end().tabular();
        let busy = !item.counted && item.totals.files == 0;
        let bytes = if busy { "...".into() } else { format::size(item.totals.bytes) };
        c.text(line.cut_right(84.0, 12.0), &bytes, number, c[Tok::Text2]);
        if item.folder && r.w > 430.0 {
            let files = format::plural(item.totals.files.into(), "file", "files");
            c.text(line.cut_right(104.0, 12.0), if busy { "" } else { &files }, number, c[Tok::Text2]);
        }
        c.text(line, &name, Type::Row, c[Tok::Text1]);

        let cross = Self::cross_of(&r);
        if look.hot && self.on_cross.get() {
            c.fill(cross, c[Tok::Surface3].mix(c[Tok::LineStrong], 0.3), 4.0);
            c.stroke(cross, c[Tok::LineStrong], 4.0);
        }
        c.icon_sized(cross, Icon::Remove, c[if look.hot { Tok::Text1 } else { Tok::Text3 }], 12.0);
    }
    fn row_label(&self, row: usize) -> String {
        let item = &self.draft.borrow().items[row];
        format!("{}, {}", name_of(&item.path), format::size(item.totals.bytes))
    }
    fn row_menu(&self, row: Option<usize>, at: Point) {
        let Some(row) = row else { return };
        let path = self.draft.borrow().items[row].path.clone();
        let entries = vec![
            MenuItem::new(
                "Show in folder",
                Icon::FolderOpen,
                when(&self.app, move |app: &App| app.host().reveal(&path)),
            ),
            MenuItem::new("Remove", Icon::Remove, when(&self.me, move |list: &Self| list.on_remove.tell(&row)))
                .shortcut("Del"),
        ];
        open_menu(&self.ui(), at, entries);
    }
}
impl Widget for InputList {
    fn base(&self) -> &Base {
        &self.base
    }
    fn behaviour(&self) -> Behaviour<'_> {
        Behaviour::List(self)
    }
    fn mouse_down(&self, e: &MouseEvent) -> bool {
        if let Some(row) = self.crossed_row(e.at).filter(|_| !e.right) {
            self.on_remove.tell(&row);
            return true;
        }
        self.press_in_list(e)
    }
    fn mouse_move(&self, e: &MouseEvent) {
        let on = self.crossed_row(e.at).is_some();
        if self.on_cross.replace(on) != on {
            self.repaint();
        }
        self.move_in_list(e);
    }
    fn mouse_leave(&self) {
        self.on_cross.set(false);
        self.leave_list();
    }
    fn key_down(&self, e: &KeyEvent) -> bool {
        if e.vk == key::DELETE
            && let Some(row) = self.focus_row()
        {
            self.on_remove.tell(&row);
            return true;
        }
        self.key_in_list(e)
    }
    fn label(&self) -> String {
        "Files to put into the archive".into()
    }
}

// ---- level

const LEVELS: [(&str, &str); 3] =
    [("Fast", "Quickest"), ("Balanced", "Best for almost everything"), ("Maximum", "Smallest file")];

/// How the levels compare, also between formats, measured with 200 MB of all kinds of files: speed and saving. Speed: 500,
/// 120, 30 and 8 MB a second and less. Saving: from 79 % down to 64 %.
const fn merits_of(format: Format) -> [(u32, u32); 3] {
    match format {
        Format::Zip => [(5, 1), (4, 2), (3, 2)],
        Format::SevenZip | Format::TarXz => [(3, 3), (2, 3), (1, 4)],
        Format::TarGz => [(4, 1), (4, 2), (3, 2)],
        Format::TarBz2 => [(4, 3), (3, 3), (3, 3)],
        Format::TarZst => [(5, 2), (4, 3), (2, 3)],
        _ => [(5, 3), (4, 4), (3, 5)],
    }
}

/// Fast, Balanced, Maximum as three cards; arrow keys move between them.
struct LevelCards {
    base: Base,
    control: Control,
    level: Cell<Level>,
    /// The levels of each are worth something else.
    format: Cell<Format>,
    hot: Cell<Option<usize>>,
    on_change: Handler<Level>,
}
impl LevelCards {
    const CARD: f32 = 54.0;
    const GAP: f32 = 6.0;

    fn new() -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            base: Base::new(me),
            control: Control::default(),
            level: Cell::default(),
            format: Cell::default(),
            hot: Cell::default(),
            on_change: Handler::default(),
        })
    }
    fn select(&self, level: Level) {
        self.level.set(level);
        self.repaint();
    }
    fn set_format(&self, format: Format) {
        self.format.set(format);
        self.repaint();
    }
    fn card(&self, index: usize) -> Rect {
        let r = self.rect();
        rect(r.x, r.y + index as f32 * (Self::CARD + Self::GAP), r.w, Self::CARD)
    }
    fn index_at(&self, p: Point) -> Option<usize> {
        (0..3).find(|&i| self.card(i).contains(p))
    }
    fn pick(&self, index: usize) {
        if self.enabled() {
            self.select(Level::ALL[index + 1]);
            self.on_change.tell(&self.level.get());
        }
    }
}
impl Widget for LevelCards {
    fn base(&self) -> &Base {
        &self.base
    }
    fn behaviour(&self) -> Behaviour<'_> {
        Behaviour::Control(&self.control)
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, 3.0 * Self::CARD + 2.0 * Self::GAP)
    }
    fn mouse_move(&self, e: &MouseEvent) {
        self.control.moved(&self.base, e);
        let hot = self.index_at(e.at);
        if self.hot.replace(hot) != hot {
            self.repaint();
        }
    }
    fn mouse_leave(&self) {
        self.control.leave(&self.base);
        self.hot.set(None);
    }
    fn mouse_up(&self, e: &MouseEvent) {
        self.control.up(&self.base, e);
        if let Some(i) = self.index_at(e.at) {
            self.pick(i);
        }
    }
    fn key_down(&self, e: &KeyEvent) -> bool {
        let level = self.level.get() as usize;
        match e.vk {
            key::UP | key::LEFT => self.pick(level.saturating_sub(2)),
            key::DOWN | key::RIGHT => self.pick(level.min(2)),
            _ => return false,
        }
        true
    }
    fn paint(&self, c: &Canvas) {
        use Tok::*;
        let (press, focus) = (c.follow(&self.control.press), self.control.ring(c));
        let (dark, usable) = (c.theme.dark, self.enabled());
        let _dim = c.layer(if usable { 1.0 } else { 0.45 }, self.rect().inset(-6.0));
        for (i, ((name, note), (speed, saving))) in LEVELS.into_iter().zip(merits_of(self.format.get())).enumerate() {
            let r = self.card(i);
            let (on, hot) = (usable && self.level.get() as usize == i + 1, usable && self.hot.get() == Some(i));
            let fill = match (hot, on && dark) {
                (true, both) => c[Surface2].mix(c[Surface3], press.max(if both { 0.6 } else { 0.0 })),
                (false, true) => c[Surface2],
                (false, false) => c[Surface1],
            };
            c.fill(r, fill, 10.0);
            let line = if hot { LineStrong } else { Line };
            c.stroke_wide(r, c[if on { Accent } else { line }], 10.0, if on { 2.0 } else { 0.0 });
            if on && focus > 0.0 {
                c.focus_ring(r, 10.0, focus);
            }
            let mut line = r.inset_by(14.0, 0.0);
            let dot = line.cut_left(16.0, 12.0).centre();
            let rest = if hot { Text1 } else { Text3 };
            c.ring(dot, 8.0, c[if on { Accent } else { rest }], if on { 5.0 } else { 1.5 });

            // Two meters of five blocks; more blocks are better in both.
            let mut meters = line.cut_right(104.0, 0.0).middle(104.0, 32.0);
            for (label, value) in [("Speed", speed), ("Saving", saving)] {
                let mut m = meters.cut_top(16.0, 0.0);
                c.text(m.cut_left(42.0, 0.0), label, Type::Caption, c[Text2]);
                for k in 0..5 {
                    let block = rect(m.x + k as f32 * 12.0, m.centre().y - 2.5, 10.0, 5.0);
                    let full = c[if on { Accent } else { Text2 }];
                    c.fill(block, if k < value { full } else { c[Text3].alpha(0.28) }, 1.5);
                }
            }
            let mut words = line.middle(line.w, 37.0);
            c.text(words.cut_top(20.0, 0.0), name, Type::BodyStrong, c[Text1]);
            c.text(words, note, Type::Caption, c[Text2]);
        }
    }
    fn role(&self) -> Role {
        Role::Radio
    }
    fn label(&self) -> String {
        "Level".into()
    }
    fn value(&self) -> String {
        (self.level.get() as usize).checked_sub(1).map_or("Store", |i| LEVELS[i].0).into()
    }
    fn items(&self) -> Range<usize> {
        0..3
    }
    fn item(&self, i: usize) -> Item {
        let (name, note) = LEVELS[i];
        Item {
            name: format!("{name}, {note}"),
            rect: self.card(i),
            role: Role::Radio,
            selected: self.level.get() as usize == i + 1,
            position: i + 1,
            count: 3,
            ..Default::default()
        }
    }
    fn select_item(&self, i: usize) {
        self.pick(i);
    }
    fn invoke_item(&self, i: usize) {
        self.pick(i);
    }
}

// ---- how good a password is

struct StrengthBar {
    base: Base,
    strength: Cell<usize>,
    mismatch: Cell<bool>,
    hides_names: Cell<bool>,
}
impl StrengthBar {
    fn new() -> Rc<Self> {
        let (strength, mismatch) = Default::default();
        Rc::new_cyclic(|me| Self { base: Base::new(me), strength, mismatch, hides_names: Cell::new(true) })
    }
    fn set(&self, password: &str, mismatch: bool, hides_names: bool) {
        self.strength.set(password_strength(password));
        self.mismatch.set(mismatch);
        self.hides_names.set(hides_names);
        self.repaint();
    }
}
impl Widget for StrengthBar {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, 40.0)
    }
    fn paint(&self, c: &Canvas) {
        let mut r = self.rect();
        let mut bar = r.cut_top(5.0, 7.0);
        let strength = self.strength.get();
        let color = match strength {
            0 | 1 => Tok::Bad,
            2 => Tok::Warn,
            _ => Tok::Good,
        };
        let w = (bar.w - 9.0) / 4.0;
        for i in 0..4 {
            let fill = if i < strength { c[color] } else { c[Tok::Text3].alpha(0.28) };
            c.fill(bar.cut_left(w, 3.0), fill, 2.0);
        }
        c.text_top(r, &self.label(), Type::Caption, c[if self.mismatch.get() { Tok::Bad } else { Tok::Text2 }]);
    }
    fn role(&self) -> Role {
        Role::Text
    }
    fn label(&self) -> String {
        if self.mismatch.get() {
            return "The two passwords are not the same.".into();
        }
        let names = if self.hides_names.get() { "File names are encrypted too." } else { "File names stay readable." };
        match self.strength.get() {
            0 => names.into(),
            n => format!("{}. {names}", ["Easy to guess", "Could be longer", "Strong", "Very strong"][n - 1]),
        }
    }
}

// ---- how to pack it

#[derive(Clone, Copy, Default)]
struct Labels {
    name: Rect,
    folder: Rect,
    level: Rect,
    open: Rect,
}
pub struct CreateForm {
    me: Weak<CreateForm>,
    base: Base,
    app: Weak<App>,
    draft: SharedDraft,
    name: Rc<TextField>,
    /// At the end of the name, showing the extension.
    format: Rc<Button>,
    folder: Rc<TextField>,
    browse: Rc<Button>,
    levels: Rc<LevelCards>,
    /// What an archive that unpacks itself opens then. Only there for one.
    open: Rc<TextField>,
    find: Rc<Button>,
    versions: Rc<Switch>,
    protect: Rc<Switch>,
    password: Rc<TextField>,
    repeated: Rc<TextField>,
    strength: Rc<StrengthBar>,
    labels: Cell<Labels>,
}
/// "Furl, ZIP and 7z"
fn formats_with_passwords() -> String {
    let names: Vec<&str> = CREATABLE_FORMATS
        .iter()
        .filter(|f| f.passwords && f.format != Format::SelfExtracting)
        .map(|f| f.name)
        .collect();
    let (last, first) = names.split_last().unwrap();
    format!("{} and {last}", first.join(", "))
}
const KEEP_VERSIONS: &str = "Later ones only take what has changed";
const NOT_INSIDE: &str = "Only a file that goes into the archive can be opened afterwards.";
impl CreateForm {
    fn new(app: &Weak<App>, draft: &SharedDraft) -> Rc<Self> {
        let form = Rc::new_cyclic(|me: &Weak<Self>| Self {
            me: me.clone(),
            base: Base::new(me),
            app: app.clone(),
            draft: draft.clone(),
            name: TextField::new("Name", "Name of the archive"),
            format: Button::plain(""),
            folder: TextField::new("Save in", "Next to the files"),
            browse: Button::plain("Browse"),
            levels: LevelCards::new(),
            open: TextField::new("Open afterwards", "Nothing"),
            find: Button::plain("Browse"),
            versions: Switch::new("Keep versions", ""),
            protect: Switch::new("Protect with a password", ""),
            password: TextField::new("Password", "Password"),
            repeated: TextField::new("Repeat password", "Repeat password"),
            strength: StrengthBar::new(),
            labels: Cell::default(),
        });
        form.set_up();
        form
    }
    fn set_up(&self) {
        let me = &self.me;
        self.add(self.name.clone()).set_tag("name");
        self.name.on_change.set_with(when_told(me, |form: &Self, text: &str| {
            {
                let mut d = form.draft.borrow_mut();
                d.name = text.into();
                d.name_typed = !text.is_empty();
            }
            form.name.set_error(false);
            form.format_changed(true);
        }));
        self.add(self.format.clone()).set_tag("format");
        self.format.set_drop_down(true);
        self.format.set_tooltip("Choose another kind of archive");
        self.format.on_click(when(me, Self::open_formats));
        self.add(self.folder.clone()).set_tag("folder");
        self.folder.on_change.set_with(when_told(me, |form: &Self, text: &str| {
            {
                let mut d = form.draft.borrow_mut();
                d.folder = text.into();
                d.folder_typed = true;
            }
            form.folder.set_error(false);
        }));
        self.add(self.browse.clone()).set_tag("browse");
        self.browse.on_click(when(me, |form: &Self| {
            let start = form.draft.borrow().folder.clone();
            let Some(app) = form.app.upgrade() else { return };
            if let Some(picked) = app.host().pick_folder("Save the archive in", &start) {
                form.folder.set_text(&picked.display().to_string());
                let mut d = form.draft.borrow_mut();
                d.folder = picked;
                d.folder_typed = true;
            }
        }));
        self.add(self.levels.clone()).set_tag("level");
        self.levels.on_change.set_with(when_told(me, |form: &Self, &level: &Level| {
            form.draft.borrow_mut().level = level;
        }));
        self.add(self.open.clone()).set_tag("open-after");
        self.open.set_tooltip("Opened when somebody has unpacked it, a setup.exe for example");
        self.open.on_change.set_with(when_told(me, |form: &Self, text: &str| {
            form.draft.borrow_mut().open_after = text.into();
            form.open.set_error(false);
        }));
        self.add(self.find.clone()).set_tag("find");
        self.find.set_label("Browse for the file to open afterwards");
        self.find.on_click(when(me, Self::find_opened));
        self.add(self.versions.clone()).set_tag("keep-versions");
        self.versions.on_change.set_with(when_told(me, |form: &Self, &on: &bool| {
            form.draft.borrow_mut().versions = on;
        }));
        self.add(self.protect.clone()).set_tag("protect");
        self.protect.on_change.set_with(when_told(me, |form: &Self, &on: &bool| {
            form.draft.borrow_mut().protect = on;
            form.relayout();
            if on {
                let ui = form.ui();
                ui.focus(Some(&form.password.this()), ui.focus_visible());
            }
        }));
        self.add(self.password.clone()).set_tag("password");
        self.add(self.repeated.clone()).set_tag("repeat");
        self.password.set_password();
        self.repeated.set_password();
        self.password.on_change.set_with(when_told(me, |form: &Self, text: &str| {
            form.draft.borrow_mut().password = text.into();
            form.passwords_changed();
        }));
        self.repeated.on_change.set_with(when_told(me, |form: &Self, text: &str| {
            form.draft.borrow_mut().repeated = text.into();
            form.passwords_changed();
        }));
        self.add(self.strength.clone()).set_tag("strength");
    }
    fn find_opened(&self) {
        let Some(app) = self.app.upgrade() else { return };
        let first = self.draft.borrow().items.first().map(|item| (item.path.clone(), item.folder));
        let Some((path, folder)) = first else { return self.ui().toast("Add the files first.", Icon::Warning) };
        let start = if folder { &path } else { path.parent().unwrap_or(&path) };
        let Some(picked) = app.host().pick_file("Open afterwards", start) else { return };
        let inside = self.draft.borrow().path_inside(&picked);
        match inside {
            Some(inside) => {
                self.open.set_text(&inside);
                self.open.set_error(false);
                self.draft.borrow_mut().open_after = inside;
            }
            None => self.ui().toast(NOT_INSIDE, Icon::Warning),
        }
    }
    /// From the draft.
    fn load(&self) {
        let d = self.draft.borrow().clone();
        self.name.set_text(&d.name);
        self.folder.set_text(&d.folder.display().to_string());
        self.levels.select(d.level);
        self.password.set_text(&d.password);
        self.repeated.set_text(&d.repeated);
        self.open.set_text(&d.open_after);
        let new = d.next_of.is_none();
        self.name.enable(new);
        self.format.enable(new);
        self.folder.enable(new);
        self.browse.enable(new);
        self.format_changed(false);
    }
    fn open_formats(&self) {
        let now = self.draft.borrow().kind().format;
        let entries = CREATABLE_FORMATS.iter().map(|f| {
            let (icon, chosen) = (if f.format == now { Icon::Check } else { Icon::None }, f.format);
            MenuItem::new(f.name, icon, when(&self.me, move |form: &Self| form.choose(chosen))).note(f.about)
        });
        let start = CREATABLE_FORMATS.iter().position(|f| f.format == now).unwrap_or(0);
        // Under the field, in line with its right end.
        let (field, button) = (self.name.rect(), self.format.rect());
        let under = rect(button.x, field.y, field.right() - button.x, field.h);
        open_menu_under(&self.ui(), under, entries.collect(), start);
    }
    pub fn choose(&self, format: Format) {
        self.draft.borrow_mut().choose(format);
        if let Some(app) = self.app.upgrade() {
            app.settings.borrow_mut().remember_format(format);
            app.save_settings();
        }
        let name = self.draft.borrow().name.clone();
        self.name.set_text(&name);
        self.format_changed(true);
    }
    /// Shows what this kind of archive can do, and says why the rest is switched off.
    fn format_changed(&self, animate: bool) {
        let d = self.draft.borrow().clone();
        let kind = d.kind();
        // What will be put behind the name. When that says it already, the kind.
        let typed = format_of(d.name.as_ref()).is_some();
        self.format.set_text(if typed { kind.name } else { kind.extension });
        self.format.set_label(format!("Format: {}", kind.name));
        let packs = kind.format != Format::Tar;
        self.levels.set_format(kind.format);
        self.levels.enable(packs);
        self.levels.set_tooltip(if packs { "" } else { "TAR does not compress" });
        let own = kind.format == Format::Furl;
        self.versions.enable(own);
        let why = || format!("Not with {}, only with Furl", kind.name);
        self.versions.set_note(if own { KEEP_VERSIONS.into() } else { why() });
        if !animate {
            self.versions.set_on(d.keeps_versions());
        } else if self.versions.on() != d.keeps_versions() {
            self.versions.slide_to(d.keeps_versions());
        }
        self.protect.enable(kind.passwords);
        let note = format!("Not with {}, only with {}", kind.name, formats_with_passwords());
        self.protect.set_note(if kind.passwords { String::new() } else { note });
        if !animate {
            self.protect.set_on(d.encrypted());
        } else if self.protect.on() != d.encrypted() {
            self.protect.slide_to(d.encrypted());
        }
        self.passwords_changed();
        self.relayout();
    }
    fn passwords_changed(&self) {
        let d = self.draft.borrow();
        // Only complain once the second one is as long as the first; before that it is still being typed.
        let long_enough = !d.repeated.is_empty() && d.repeated.chars().count() >= d.password.chars().count();
        let wrong = long_enough && d.password != d.repeated;
        self.repeated.set_error(wrong);
        self.strength.set(&d.password, wrong, d.kind().hides_names);
    }
    fn suggest_name(&self) {
        let Some(app) = self.app.upgrade() else { return };
        self.draft.borrow_mut().suggest(&app.settings.borrow());
        let d = self.draft.borrow().clone();
        self.name.set_text(&d.name);
        self.folder.set_text(&d.folder.display().to_string());
        self.format_changed(true);
    }
    pub fn target(&self) -> PathBuf {
        self.draft.borrow().target()
    }
    /// False when something is missing; points at it.
    fn check(&self) -> bool {
        let d = self.draft.borrow().clone();
        let point_at = |field: &TextField, why: &str| {
            field.set_error(true);
            self.ui().focus(Some(&field.this()), true);
            if !why.is_empty() {
                self.ui().toast(why, Icon::Warning);
            }
            false
        };
        if d.name.is_empty() {
            return point_at(&self.name, "Give the archive a name.");
        }
        if d.name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
            return point_at(&self.name, "A name cannot contain \\ / : * ? \" < > |");
        }
        if !d.folder.as_os_str().is_empty() && !d.folder.is_absolute() {
            return point_at(&self.folder, "That is not a folder on this PC.");
        }
        if d.unpacks_itself() && !d.open_after.trim().is_empty() && d.file_of(&d.open_after).is_none() {
            return point_at(&self.open, NOT_INSIDE);
        }
        if d.next_of.is_some() {
            return true; // nobody can have typed anything
        }
        if d.encrypted() && d.password.is_empty() {
            return point_at(&self.password, "Type a password, or turn protection off.");
        }
        if d.encrypted() && d.password != d.repeated {
            self.strength.set(&d.password, true, d.kind().hides_names);
            return point_at(&self.repeated, "");
        }
        true
    }
}
impl Widget for CreateForm {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        let fixed = 2.0 * (LABEL + 32.0 + 14.0) + LABEL + 2.0 + 10.0;
        let mut h = fixed + self.levels.measure(max_width).h;
        if self.draft.borrow().next_of.is_some() {
            return size(max_width, h);
        }
        h += self.versions.measure(max_width).h + 6.0 + self.protect.measure(max_width).h;
        if self.draft.borrow().unpacks_itself() {
            h += LABEL + 32.0 + 10.0;
        }
        if self.draft.borrow().encrypted() {
            h += 6.0 + 32.0 + 8.0 + 32.0 + 10.0 + self.strength.measure(max_width).h;
        }
        size(max_width, h)
    }
    fn layout(&self) {
        let mut r = self.rect();
        let mut labels = Labels { name: r.cut_top(LABEL, 0.0), ..Default::default() };
        let field = r.cut_top(32.0, 14.0);
        let w = self.format.measure(0.0).w;
        self.name.set_end_room(w);
        self.name.place(field);
        self.format.place(rect(field.right() - w - 3.0, field.y + 3.0, w, field.h - 6.0));
        labels.folder = r.cut_top(LABEL, 0.0);
        let mut row = r.cut_top(32.0, 14.0);
        self.browse.place(row.cut_right(self.browse.measure(0.0).w, 8.0));
        self.folder.place(row);
        labels.level = r.cut_top(LABEL, 2.0);
        self.levels.place(r.cut_top(self.levels.measure(r.w).h, 10.0));
        let opens = self.draft.borrow().unpacks_itself();
        self.open.show(opens);
        self.find.show(opens);
        if opens {
            labels.open = r.cut_top(LABEL, 0.0);
            let mut row = r.cut_top(32.0, 10.0);
            self.find.place(row.cut_right(self.find.measure(0.0).w, 8.0));
            self.open.place(row);
        }
        self.labels.set(labels);
        // the versions of an archive all have what it was made with
        let new = self.draft.borrow().next_of.is_none();
        self.versions.show(new);
        self.protect.show(new);
        if new {
            self.versions.place(r.cut_top(self.versions.measure(r.w).h, 6.0));
            self.protect.place(r.cut_top(self.protect.measure(r.w).h, 6.0));
        }
        let on = new && self.draft.borrow().encrypted();
        self.password.show(on);
        self.repeated.show(on);
        self.strength.show(on);
        if on {
            self.password.place(r.cut_top(32.0, 8.0));
            self.repeated.place(r.cut_top(32.0, 10.0));
            self.strength.place(r.cut_top(self.strength.measure(r.w).h, 0.0));
        }
    }
    fn paint(&self, c: &Canvas) {
        let labels = self.labels.get();
        c.text_top(labels.name, "Name", Type::Row, c[Tok::Text2]);
        c.text_top(labels.folder, "Save in", Type::Row, c[Tok::Text2]);
        c.text_top(labels.level, "Level", Type::Row, c[Tok::Text2]);
        if labels.open.h > 0.0 {
            c.text_top(labels.open, "Open afterwards", Type::Row, c[Tok::Text2]);
        }
        if !self.levels.enabled() {
            c.text_top(labels.level, "TAR does not compress", Type::Caption.end(), c[Tok::Text2]);
        }
        self.paint_children(c);
    }
}

// ---- the page

#[derive(Clone, Copy, Default)]
struct Places {
    card: Rect,
    total: Rect,
    heading: Rect,
}
/// News from a scan: of which item, and whether it is done with it.
type News = (u32, ScanTotals, bool);
pub struct CreateView {
    base: Base,
    app: Weak<App>,
    draft: SharedDraft,
    list: Rc<InputList>,
    add_files: Rc<Button>,
    add_folder: Rc<Button>,
    bar: Rc<CompositionBar>,
    scroll: Rc<ScrollView>,
    form: Rc<CreateForm>,
    create: Rc<Button>,
    places: Cell<Places>,
    sum: RefCell<ScanTotals>,
    counting: Cell<bool>,
    dragged: Cell<Fade>,
    news: Inbox<News>,
    stop: StopToken,
}
impl Drop for CreateView {
    fn drop(&mut self) {
        self.stop.stop();
    }
}
impl CreateView {
    pub fn new(app: &Rc<App>) -> Rc<Self> {
        let draft = app.draft_or_new();
        let app = &Rc::downgrade(app);
        let view = Rc::new_cyclic(|me: &Weak<Self>| Self {
            base: Base::new(me),
            app: app.clone(),
            list: InputList::new(app, &draft),
            add_files: Button::new("Add files", Icon::Add, Look::Plain),
            add_folder: Button::new("Add folder", Icon::FolderAdd, Look::Plain),
            bar: CompositionBar::new(),
            scroll: ScrollView::new(),
            form: CreateForm::new(app, &draft),
            create: Button::new("Furl", Icon::None, Look::Accent),
            draft,
            places: Cell::default(),
            sum: RefCell::default(),
            counting: Cell::default(),
            dragged: Cell::default(),
            news: Inbox::new({
                let me = me.clone();
                move |news| {
                    if let Some(view) = me.upgrade() {
                        view.counted(news);
                    }
                }
            }),
            stop: StopToken::new(),
        });
        let me = &Rc::downgrade(&view);
        view.add(view.list.clone()).on_remove.set_with(when_told(me, |view: &Self, &row: &usize| {
            if row < view.list.count() {
                view.draft.borrow_mut().items.remove(row);
                view.list.rows_changed(true);
                view.items_changed();
            }
        }));
        view.add(view.add_files.clone()).set_tag("add-files");
        view.add_files.on_click(when(me, |view: &Self| view.add_paths(view.app().host().pick_files())));
        view.add(view.add_folder.clone()).set_tag("add-folder");
        view.add_folder.on_click(when(me, |view: &Self| view.add_paths(view.app().host().pick_folders())));
        view.add(view.bar.clone());
        view.add(view.scroll.clone()).set_bleed(18.0); // the bar lives in the page margin
        view.scroll.set_content(view.form.clone());
        view.add(view.create.clone()).set_tag("create");
        let next = view.adds_version();
        view.create.set_tooltip(if next { "Add the version to the archive" } else { "Create the archive" });
        view.create.on_click(when(me, Self::create));
        view
    }
    fn app(&self) -> Rc<App> {
        self.app.upgrade().expect("the app outlives its views")
    }
    pub fn form(&self) -> &CreateForm {
        &self.form
    }
    /// To the archive that is open.
    fn adds_version(&self) -> bool {
        self.draft.borrow().next_of.is_some()
    }

    pub fn add_paths(&self, paths: Vec<PathBuf>) {
        let mut fresh = Vec::new();
        // The same thing twice makes no sense; quietly keep the first.
        let key = |p: &PathBuf| p.to_string_lossy().to_lowercase();
        let mut there: HashSet<String> = self.draft.borrow().items.iter().map(|i| key(&i.path)).collect();
        for path in paths {
            if there.insert(key(&path)) {
                let item = DraftItem { folder: path.is_dir(), path, id: next_id(), ..Default::default() };
                fresh.push(item.id);
                self.draft.borrow_mut().items.push(item);
            }
        }
        if !fresh.is_empty() {
            self.list.rows_changed(true);
            self.list.reveal_row(self.list.count() - 1, false);
            self.scan_items(&fresh);
            self.form.suggest_name();
            self.items_changed();
        }
    }
    /// Already counted: for screenshots and tests.
    pub fn add_ready(&self, path: impl Into<PathBuf>, folder: bool, totals: ScanTotals) {
        let item = DraftItem { path: path.into(), folder, totals, counted: true, id: next_id() };
        self.draft.borrow_mut().items.push(item);
        self.list.rows_changed(true);
        self.form.suggest_name();
        self.items_changed();
    }
    fn scan_items(&self, ids: &[u32]) {
        let items = self.draft.borrow().items.clone();
        let work: Vec<(u32, PathBuf)> =
            items.into_iter().filter(|i| ids.contains(&i.id)).map(|i| (i.id, i.path)).collect();
        let (stop, news) = (self.stop.clone(), self.news.sender(&*self.app().host()));
        // without a thread the sizes are missing, and that is all
        _ = std::thread::Builder::new().name("furl scan".into()).spawn(move || {
            for (id, path) in work {
                let totals = scan(&path, &stop, &|t| news.send((id, t.clone(), false)));
                if stop.stopped() {
                    return;
                }
                news.send((id, totals, true));
            }
        });
    }
    fn counted(&self, (id, totals, done): News) {
        let known = match self.draft.borrow_mut().items.iter_mut().find(|i| i.id == id) {
            Some(item) => {
                item.totals = totals;
                item.counted = done;
                true
            }
            None => false,
        };
        if known {
            self.items_changed();
        }
    }
    fn items_changed(&self) {
        let (mut sum, d) = (ScanTotals::default(), self.draft.borrow());
        d.items.iter().for_each(|item| sum.add(&item.totals));
        self.counting.set(d.items.iter().any(|item| !item.counted));
        self.bar.set(sum.kinds);
        self.create.enable(!d.items.is_empty());
        *self.sum.borrow_mut() = sum;
        self.relayout();
    }

    fn begin(&self, archive: &std::path::Path) {
        let app = self.app();
        let mut plan = {
            let (d, mut s) = (self.draft.borrow(), app.settings.borrow_mut());
            if d.next_of.is_none() {
                s.remember_format(d.kind().format);
            }
            d.plan(archive, s.threads)
        };
        app.save_settings();
        // it may be the one that is open
        plan.work.wait_for = app.let_go(archive);
        app.start(plan);
    }
    /// Asks what is unclear, then starts.
    pub fn create(&self) {
        if self.draft.borrow().items.is_empty() || !self.form.check() {
            return;
        }
        let (ui, target) = (self.ui(), self.form.target());
        if self.adds_version() {
            return self.begin(&target);
        }
        let folder = target.parent().map(PathBuf::from).unwrap_or_default();
        let any: Rc<dyn std::any::Any> = self.this();
        let Ok(me) = any.downcast::<Self>().map(|me| Rc::downgrade(&me)) else { return };
        if !folder.is_dir() {
            let note = format!("{} does not exist yet.", folder.display());
            let make = when(&me, move |view: &Self| match view.app().host().make_folder(&folder) {
                Ok(()) => view.create(),
                Err(e) => {
                    let os_code = e.raw_os_error().unwrap_or(0) as u32;
                    let e = Error { os_code, ..Error::new(Errc::Io, "", &folder) };
                    view.app().show_error(&e, "The folder could not be made");
                }
            });
            confirm(&ui, "Make a new folder?", &note, ("Make folder", Look::Accent), "Cancel", make);
            return;
        }
        if !target.exists() {
            return self.begin(&target);
        }
        let wants_versions = self.draft.borrow().keeps_versions();
        let can_add = engine::keeps_versions(&target).is_some_and(|keeps| keeps || wants_versions);
        let title = format!("{} already exists", name_of(&target));
        let note = match (can_add, wants_versions) {
            (true, true) => "Add this to it as its next version, or give the new archive another name?",
            (true, false) => {
                "It keeps versions. Add this as the next one, give the new archive another name, or replace \
                              the old one with all its versions?"
            }
            (false, true) => {
                "It is no Furl archive, so this cannot become a version of it. Give the new one another name?"
            }
            (false, false) => "Replace it, or give the new archive another name?",
        };
        let dialog = Dialog::new(title, note, if can_add && !wants_versions { 500.0 } else { Dialog::WIDTH });
        dialog.set_icon(Icon::Warning, Tok::Warn);
        if can_add {
            let archive = target.clone();
            let add = when(&me, move |view: &Self| {
                view.draft.borrow_mut().versions = true;
                view.begin(&archive);
            });
            dialog.add_button("Add version", Look::Accent, add).set_tag("add-version");
        }
        let (other, look) = (target.clone(), if can_add { Look::Plain } else { Look::Accent });
        dialog.add_button("Keep both", look, when(&me, move |view: &Self| view.begin(&free_name(&other))));
        if !wants_versions {
            dialog.add_button("Replace", Look::Plain, when(&me, move |view: &Self| view.begin(&target)));
        }
        dialog.add_button("Cancel", Look::Plain, || {});
        ui.open(dialog);
    }
}
impl View for CreateView {
    fn title(&self) -> String {
        self.draft.borrow().next_of.as_deref().map_or("Furl".into(), name_of)
    }
    fn window_title(&self) -> String {
        self.label()
    }
    fn shown(&self) {
        self.form.load();
        self.form.suggest_name();
        let waiting: Vec<u32> = self.draft.borrow().items.iter().filter(|i| !i.counted).map(|i| i.id).collect();
        if !waiting.is_empty() {
            self.scan_items(&waiting);
        }
        self.items_changed();
    }
    fn back(&self) {
        let app = self.app();
        app.draft.take();
        // Ctrl+N may have been pressed in an archive
        let Some(model) = app.model() else { return app.show_home() };
        app.show_archive();
        if model.archive().is_none() {
            app.reload_archive("");
        }
    }
    fn shortcut(&self, e: &KeyEvent) -> bool {
        let wanted = e.vk == key::ENTER && (e.mods.ctrl || (!e.mods.alt && self.create.enabled()));
        if wanted {
            self.create();
        }
        wanted
    }
    fn takes_drop(&self) -> bool {
        true
    }
    fn drag(&self, files: Option<&DragFiles>) {
        self.dragged.go(if files.is_some() { 1.0 } else { 0.0 }, self.now(), MENU);
        self.repaint();
    }
    fn drop_files(&self, paths: Vec<PathBuf>) {
        self.add_paths(paths);
    }
}
impl Widget for CreateView {
    fn base(&self) -> &Base {
        &self.base
    }
    fn layout(&self) {
        let mut r = self.rect().inset_by(24.0, 0.0);
        if r.w > PAGE_WIDTH {
            r = r.middle(PAGE_WIDTH, r.h);
        }
        r.cut_top(4.0, 0.0);
        let heading = r.cut_top(40.0, 12.0);
        r.cut_bottom(24.0, 0.0);
        let mut right = r.cut_right(FORM_WIDTH.min(r.w * 0.5), 28.0);
        self.create.place(right.cut_bottom(36.0, 14.0));
        self.scroll.place(right);

        let mut inner = r;
        let mut foot = inner.cut_bottom(48.0, 0.0).inset_by(12.0, 0.0);
        for (button, gap) in [(&self.add_files, 8.0), (&self.add_folder, 12.0)] {
            let w = button.measure(0.0).w;
            button.place(foot.cut_left(w, gap).middle(w, 32.0));
        }
        foot.cut_right(6.0, 0.0);
        self.places.set(Places { card: r, total: foot, heading });
        self.bar.place(inner.cut_bottom(18.0, 0.0).inset_by(14.0, 0.0));
        inner.cut_top(6.0, 0.0);
        self.list.place(inner);
    }
    fn paint(&self, c: &Canvas) {
        let (p, drag) = (self.places.get(), c.follow(&self.dragged));
        c.text(p.heading, &self.label(), Type::Title, c[Tok::Text1]);
        c.fill(p.card, c[Tok::Surface1], 10.0);
        c.stroke(p.card, c[Tok::Line], 10.0);
        let empty = self.list.count() == 0;
        if empty {
            let area = self.list.rect().inset_by(14.0, 8.0);
            c.dashes(area, c[Tok::LineStrong].mix(c[Tok::Accent], drag), 8.0, 1.0 + drag);
            let mut words = area.middle(area.w, 86.0);
            c.icon_sized(words.cut_top(30.0, 10.0), Icon::Add, c[Tok::Text3].mix(c[Tok::Accent], drag), 24.0);
            let what = if drag > 0.5 { "Release to add" } else { "Drop files and folders here" };
            c.text(words.cut_top(22.0, 2.0), what, Type::Body.centre(), c[Tok::Text1]);
            let hint = "or add them with the buttons below";
            c.text(words.cut_top(20.0, 0.0), hint, Type::Caption.centre(), c[Tok::Text2].alpha(1.0 - drag));
            let bar = self.bar.rect();
            c.fill(bar.middle(bar.w, 6.0), c[Tok::Surface3], 3.0);
        } else {
            let sum = self.sum.borrow();
            let number = Type::Row.end().tabular();
            let mut total =
                format!("{}, {}", format::plural(sum.files.into(), "file", "files"), format::size(sum.bytes));
            if self.counting.get() {
                total = format!("Counting... {total}");
            }
            if c.measure(&total, number).w > p.total.w {
                total = format::size(sum.bytes);
            }
            c.text(p.total, &total, number, c[Tok::Text2]);
        }
        self.paint_children(c);
        self.bar.paint_legend(c);
    }
    fn role(&self) -> Role {
        Role::Group
    }
    fn label(&self) -> String {
        if self.adds_version() { "New version" } else { "New archive" }.into()
    }
}
