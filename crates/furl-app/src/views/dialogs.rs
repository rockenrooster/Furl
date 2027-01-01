//! The questions and messages the app shows.
use std::cell::Cell;
use std::path::Path;
use std::rc::{Rc, Weak};

use furl_engine::{AboutLinks, Conflict, Errc, Error, Format, LinkOutside, MethodShare};

use crate::base::format;
use crate::base::geom::*;
use crate::base::kinds::kind_of;
use crate::base::words;
use crate::core::archive_model::ArchiveModel;
use crate::core::job::Existing;
use crate::core::names::visible_name;
use crate::core::scan::name_of;
use crate::engine;
use crate::gfx::canvas::Canvas;
use crate::gfx::icons::Icon;
use crate::gfx::text::Type;
use crate::gfx::theme::Tok;
use crate::ui::controls::{Button, Checkbox, Look};
use crate::ui::dialog::Dialog;
use crate::ui::file_list::FileList;
use crate::ui::list::List;
use crate::ui::scroll::ScrollView;
use crate::ui::text_field::TextField;
use crate::ui::ui::Ui;
use crate::ui::widget::*;

/// Returns the id of the dialog.
pub fn confirm(
    ui: &Ui, title: &str, note: &str, (yes, look): (&str, Look), no: &str, action: impl Fn() + 'static,
) -> u32 {
    let dialog = Dialog::new(title, note, Dialog::WIDTH);
    dialog.add_button(yes, look, action).set_tag("yes");
    dialog.add_button(no, Look::Plain, || {}).set_tag("cancel");
    ui.open(dialog).id()
}

// ---- password

struct PasswordBody {
    base: Base,
    field: Rc<TextField>,
    wrong: Cell<bool>,
    note: Cell<Rect>,
}
impl PasswordBody {
    fn new(wrong: bool) -> Rc<Self> {
        let body = Rc::new_cyclic(|me: &Weak<Self>| Self {
            base: Base::new(me),
            field: TextField::new(t!("Password"), t!("Password")),
            wrong: Cell::new(wrong),
            note: Cell::default(),
        });
        let field = body.add(body.field.clone());
        field.set_tag("password");
        field.set_password();
        field.set_error(wrong);
        field.on_change.set_with(when_told(&Rc::downgrade(&body), |body: &Self, _: &str| {
            body.field.set_error(false);
            body.wrong.set(false);
            body.repaint();
        }));
        body
    }
}
impl Widget for PasswordBody {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, 52.0)
    }
    fn layout(&self) {
        let mut r = self.rect();
        self.field.place(r.cut_top(32.0, 4.0));
        self.note.set(r);
    }
    fn paint(&self, c: &Canvas) {
        self.paint_children(c);
        if self.wrong.get() {
            c.text(self.note.get(), t!("That password didn't work. Try again."), Type::Caption, c[Tok::Bad]);
        }
    }
}
/// `why`: what somebody who tried to open it was told.
pub fn password_dialog(
    archive: &str, why: &Error, ok: impl Fn(String) + 'static, cancel: impl Fn() + 'static,
) -> Rc<Dialog> {
    let mut note = t!("Type the password for {}.", archive);
    if !why.detail.is_empty() {
        // it may have been the right one, and something else is in the way
        note += &format!(" {}", words::of_any(&why.detail));
    }
    let dialog = Dialog::new(t!("Password needed"), note, 420.0);
    dialog.set_icon(Icon::Lock, Tok::Accent);
    let field = dialog.set_body(PasswordBody::new(why.code == Errc::WrongPassword)).field.clone();
    dialog.set_first_focus(&*field);
    let field = Rc::downgrade(&field);
    let open = move || {
        if let Some(field) = field.upgrade() {
            ok(field.text());
        }
    };
    dialog.add_button(t!("Open"), Look::Accent, open).set_tag("ok");
    let cancel = Rc::new(cancel);
    let also = cancel.clone();
    dialog.add_button(t!("Cancel"), Look::Plain, move || also()).set_tag("cancel");
    dialog.on_cancel.set(move || cancel());
    dialog
}

// ---- a file exists

struct ConflictBody {
    base: Base,
    question: Existing,
    rest: Rc<Checkbox>,
    cards: Cell<[Rect; 2]>,
}
impl ConflictBody {
    fn new(question: Existing) -> Rc<Self> {
        let body = Rc::new_cyclic(|me: &Weak<Self>| Self {
            base: Base::new(me),
            question,
            rest: Checkbox::new(t!("Do this for all remaining files")),
            cards: Cell::default(),
        });
        body.add(body.rest.clone()).set_tag("rest");
        body
    }
    fn card(&self, c: &Canvas, mut r: Rect, title: &str, bytes: u64, modified: u64, newer: bool) {
        c.fill(r, c[if c.theme.dark { Tok::Surface2 } else { Tok::Surface1 }], 10.0);
        c.stroke(r, c[Tok::Line], 10.0);
        let kind = kind_of(&name_of(&self.question.destination));
        r = r.inset_by(14.0, 0.0);
        c.icon_sized(r.cut_left(20.0, 12.0), Icon::of(kind), c[kind], 20.0);
        let mut words = r.middle(r.w, 38.0);
        let first = words.cut_top(19.0, 0.0);
        let used = c.text(first, title, Type::RowStrong, c[Tok::Text1]);
        if newer {
            let width = c.measure(t!("Newer"), Type::Caption).w + 14.0;
            let chip = rect(first.x + used + 8.0, first.centre().y - 9.0, width, 18.0);
            c.stroke(chip, c[Tok::Good], 9.0);
            c.text(chip, t!("Newer"), Type::Caption.centre(), c[Tok::Good]);
        }
        let facts = format!("{}, {}", format::size(bytes), format::date(modified));
        c.text(words, &facts, Type::Caption.tabular(), c[Tok::Text2]);
    }
}
impl Widget for ConflictBody {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, 2.0 * 52.0 + 8.0 + 16.0 + 24.0)
    }
    fn layout(&self) {
        let mut r = self.rect();
        self.cards.set([r.cut_top(52.0, 8.0), r.cut_top(52.0, 16.0)]);
        self.rest.place(r.cut_top(24.0, 0.0));
    }
    fn paint(&self, c: &Canvas) {
        let ([there, new], q) = (self.cards.get(), &self.question);
        let (old, other) = (q.existing_modified, q.incoming_modified);
        self.card(c, there, t!("Existing file"), q.existing_size, old, old > other);
        self.card(c, new, t!("In the archive"), q.incoming_size, other, other > old);
        self.paint_children(c);
    }
}
pub fn conflict_dialog(q: Existing, answer: impl Fn(Conflict, bool) + 'static) -> Rc<Dialog> {
    let folder = q.destination.parent().unwrap_or(Path::new("")).display().to_string();
    let title = t!("{} already exists", name_of(&q.destination));
    let dialog = Dialog::new(title, t!("In {}", folder), 460.0);
    dialog.set_icon(Icon::Warning, Tok::Warn);
    let rest = Rc::downgrade(&dialog.set_body(ConflictBody::new(q)).rest);
    let answer = Rc::new(answer);
    let choose = |choice| {
        let (rest, answer) = (rest.clone(), answer.clone());
        move || answer(choice, choice != Conflict::Abort && rest.upgrade().is_some_and(|rest| rest.on()))
    };
    dialog.add_button(t!("Replace"), Look::Accent, choose(Conflict::Replace)).set_tag("replace");
    dialog.add_button(t!("Skip"), Look::Plain, choose(Conflict::Skip)).set_tag("skip");
    dialog.add_button(t!("Keep both"), Look::Plain, choose(Conflict::Rename)).set_tag("both");
    dialog.add_button(t!("Cancel"), Look::Plain, choose(Conflict::Abort)).set_tag("cancel");
    dialog.on_cancel.set(choose(Conflict::Abort));
    dialog
}

// ---- links that lead out of what was chosen

struct LinksBody {
    base: Base,
    list: Rc<FileList>,
}
impl LinksBody {
    const AROUND: f32 = 4.0;

    fn new(links: &[LinkOutside]) -> Rc<Self> {
        let leads_to = |x: &LinkOutside| (name_of(&x.path), t!("points to {}", x.to.display()));
        let list = FileList::new(t!("Links"), true, links.iter().map(leads_to).collect());
        let body = Rc::new_cyclic(|me: &Weak<Self>| Self { base: Base::new(me), list });
        body.add(body.list.clone()).set_tag("links");
        body
    }
}
impl Widget for LinksBody {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, self.list.count().min(5) as f32 * FileList::ROW + 2.0 * Self::AROUND)
    }
    fn layout(&self) {
        self.list.place(self.rect().inset_by(0.0, Self::AROUND));
    }
    fn paint(&self, c: &Canvas) {
        c.fill(self.rect(), c[if c.theme.dark { Tok::Surface2 } else { Tok::Surface1 }], 10.0);
        c.stroke(self.rect(), c[Tok::Line], 10.0);
        self.paint_children(c);
    }
}
/// `more`: they were found behind others that somebody has just included.
pub fn links_dialog(links: &[LinkOutside], more: bool, answer: impl Fn(AboutLinks) + 'static) -> Rc<Dialog> {
    let n = links.len() as u64;
    let (title, text) = match more {
        false => {
            let title = match n {
                1 => t!("1 link points outside your selection").into(),
                _ => t!("{} links point outside your selection", format::count(n)),
            };
            (title, t!("Include the files and folders these links point to?"))
        }
        true => {
            let title = match n {
                1 => t!("1 more link points outside your selection").into(),
                _ => t!("{} more links point outside your selection", format::count(n)),
            };
            (title, t!("Furl found more links in the folders you included. Add the files and folders they point to?"))
        }
    };
    let dialog = Dialog::new(title, text, 460.0);
    dialog.set_icon(Icon::Link, Tok::Accent);
    dialog.set_body(LinksBody::new(links));
    let answer = Rc::new(answer);
    let choose = |choice| {
        let answer = answer.clone();
        move || answer(choice)
    };
    dialog.add_button(t!("Include"), Look::Accent, choose(AboutLinks::Follow)).set_tag("include");
    dialog.add_button(t!("Leave out"), Look::Plain, choose(AboutLinks::LeaveOut)).set_tag("leave-out");
    dialog.add_button(t!("Cancel"), Look::Plain, choose(AboutLinks::Abort)).set_tag("cancel");
    dialog.on_cancel.set(choose(AboutLinks::Abort));
    dialog
}

// ---- what is known about an archive

const NAME_WIDTH: f32 = 96.0;
const HOW_PACKED: &str = "Compression methods";
struct InfoBody {
    base: Base,
    facts: Vec<(&'static str, String)>,
    methods: Vec<MethodShare>,
}
impl InfoBody {
    fn new(model: &ArchiveModel, path: &Path) -> Rc<Self> {
        let info = model.info();
        let own = info.format.is_own();
        let folder = path.parent().unwrap_or(Path::new("")).display().to_string();
        let mut facts = vec![(t!("Location"), folder)];
        if info.created != 0 {
            facts.push((t!("Created"), format::date(info.created)));
        }
        let (files, folders) = (
            format::plural(info.files.into(), "file", "files"),
            format::plural(info.folders.into(), "folder", "folders"),
        );
        facts.push((t!("Contents"), format!("{files}, {folders}")));
        let (before, after) = (format::size(info.bytes_unpacked), format::size(info.bytes_packed));
        let all = if info.versions.is_empty() { "" } else { t!("all versions ") };
        let size = if info.is_disk {
            t!("{} in a disk image of {}", before, after)
        } else {
            t!("{}, {}packed to {}", before, all, after)
        };
        facts.push((t!("Size"), size));
        if let [first, ..] = &info.versions[..] {
            let count = format::count(info.versions.len() as u64);
            let shown = info.version;
            facts.push((
                t!("Versions"),
                t!("{} since {}. Viewing version {}", count, format::date(first.created), shown),
            ));
        }
        if info.bytes_deduplicated != 0 {
            facts.push((t!("Duplicates"), t!("{} stored only once", format::size(info.bytes_deduplicated))));
        }
        // Other programs do not write down how they packed.
        if own {
            let level =
                [t!("No compression"), t!("Fast"), t!("Balanced"), t!("Maximum"), t!("Ultra")][info.level as usize];
            facts.push((t!("Level"), level.into()));
        }
        // Nothing else can have it, and to read it takes as long as the disk or the network does.
        let is_program = info.format == Format::SelfExtracting;
        let opens = if is_program { engine::settings_of(path).open } else { String::new() };
        if !opens.is_empty() {
            facts.push((t!("Opens after extraction"), visible_name(&opens)));
        }
        let protection = match info.format {
            _ if !info.encrypted => t!("None"),
            Format::Furl | Format::SelfExtracting => t!("Files and names encrypted"),
            Format::Zip => t!("Files encrypted, names visible"),
            _ => t!("Password"),
        };
        facts.push((t!("Protection"), protection.into()));
        let name = &info.format_name;
        facts.push((
            t!("Format"),
            match own {
                true => {
                    let blocks = format::plural(info.blocks.into(), "block", "blocks");
                    t!("{}, version {}, {}", name, info.format_version, blocks)
                }
                false if info.can_change => name.clone(),
                false => t!("{} (read-only)", name),
            },
        ));
        if !info.comment.is_empty() {
            facts.push((t!("Comment"), info.comment.clone()));
        }
        // Many kinds have only one method, and that says no more than the lines above.
        let methods = if own || info.methods.len() > 1 { info.methods.clone() } else { Vec::new() };
        Rc::new_cyclic(|me| Self { base: Base::new(me), facts, methods })
    }
    fn row_height(&self, value: &str, width: f32) -> f32 {
        let (ui, look) = (self.ui(), Type::Row.wrapped().tabular());
        ui.text().measure_in(value, look, width - NAME_WIDTH * ui.text().room()).h + 8.0
    }
}
fn sizes(m: &MethodShare) -> String {
    t!("{} to {}", format::size(m.bytes_in), format::size(m.bytes_packed))
}
impl Widget for InfoBody {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        let facts: f32 = self.facts.iter().map(|f| self.row_height(&f.1, max_width)).sum();
        let methods = if self.methods.is_empty() { 0.0 } else { 22.0 + 24.0 + self.methods.len() as f32 * 26.0 };
        size(max_width, facts + methods)
    }
    fn paint(&self, c: &Canvas) {
        let (mut r, room) = (self.rect(), c.room());
        for (name, value) in &self.facts {
            let mut line = r.cut_top(self.row_height(value, r.w), 0.0).inset_by(0.0, 3.0);
            c.text_top(line.cut_left(NAME_WIDTH * room, 0.0), name, Type::Row, c[Tok::Text2]);
            c.text_top(line, value, Type::Row.wrapped().tabular(), c[Tok::Text1]);
        }
        if self.methods.is_empty() {
            return;
        }
        r.cut_top(11.0, 0.0);
        c.hline(r.x, r.right(), r.y, c[Tok::Line]);
        r.cut_top(11.0, 0.0);
        c.text(r.cut_top(24.0, 0.0), words::of(HOW_PACKED), Type::RowStrong, c[Tok::Text1]);
        let most = self.methods.iter().map(|m| m.bytes_in).max().unwrap_or(0).max(1);
        for m in &self.methods {
            let mut line = r.cut_top(26.0, 0.0);
            c.text(line.cut_left((NAME_WIDTH + 24.0) * room, 0.0), &words::of_any(&m.name), Type::Row, c[Tok::Text2]);
            c.text(line.cut_right(148.0 * room, 0.0), &sizes(m), Type::Row.end().tabular(), c[Tok::Text2]);
            line.cut_right(16.0, 0.0);
            // The long bar is what went in, the solid part what came out.
            let share = |v: u64| (line.w * (v as f64 / most as f64) as f32).max(2.0);
            let bar = line.middle(line.w, 6.0);
            c.fill(rect(bar.x, bar.y, share(m.bytes_in), bar.h), c[Tok::Accent].alpha(0.28), 3.0);
            c.fill(rect(bar.x, bar.y, share(m.bytes_packed), bar.h), c[Tok::Accent], 3.0);
        }
    }
    /// A screen reader gets the whole table as one text.
    fn role(&self) -> Role {
        Role::Text
    }
    fn label(&self) -> String {
        let mut out: String = self.facts.iter().map(|(name, value)| format!("{name}: {value}\n")).collect();
        if !self.methods.is_empty() {
            out += &(words::of(HOW_PACKED).to_string() + "\n");
        }
        out.extend(self.methods.iter().map(|m| format!("{}: {}\n", words::of_any(&m.name), sizes(m))));
        out
    }
}
pub fn info_dialog(model: &ArchiveModel, path: &Path) -> Rc<Dialog> {
    let dialog = Dialog::new(name_of(path), "", 520.0);
    let scroll = dialog.set_body(ScrollView::new());
    scroll.set_bleed(16.0); // the bar lives in the dialog's margin
    scroll.set_content(InfoBody::new(model, path)).set_tag("facts");
    dialog.add_button(t!("Close"), Look::Plain, || {}).set_tag("ok");
    dialog
}

// ---- errors

/// What an error says beyond the one sentence, for whoever wants to know.
pub fn error_details(e: &Error) -> String {
    let kind = match e.code {
        Errc::Cancelled => t!("cancelled"),
        Errc::NotFound => t!("not found"),
        Errc::AccessDenied => t!("access denied"),
        Errc::AlreadyExists => t!("already exists"),
        Errc::DiskFull => t!("disk full"),
        Errc::Io => t!("input/output error"),
        Errc::NotAnArchive => t!("not an archive"),
        Errc::UnsupportedVersion => t!("unsupported version"),
        Errc::Corrupt => t!("damaged data"),
        Errc::PasswordRequired => t!("password required"),
        Errc::WrongPassword => t!("wrong password"),
        Errc::OutOfMemory => t!("out of memory"),
        Errc::InvalidArgument => t!("invalid argument"),
        Errc::Unsupported => t!("not supported"),
    };
    let mut out = String::new();
    if !e.detail.is_empty() {
        out += &(words::of_any(&e.detail) + "\n");
    }
    if !e.path.as_os_str().is_empty() {
        out += &format!("{}\n", e.path.display());
    }
    out += &t!("Type: {}", kind);
    if e.os_code != 0 {
        let words = std::io::Error::from_raw_os_error(e.os_code as i32).to_string();
        let words = words.split(" (os error").next().unwrap_or("").trim_end();
        out += "\n";
        out += &t!("Windows error {}: {}", e.os_code, words);
    }
    out
}
pub fn error_dialog(e: &Error, title: &str) -> Rc<Dialog> {
    let dialog = Dialog::new(title, words::of_error(e), 440.0);
    dialog.set_icon(Icon::Error, Tok::Bad);
    dialog.set_body(Details::new(error_details(e))).set_tag("details");
    dialog.add_button(t!("Close"), Look::Plain, || {}).set_tag("ok");
    dialog
}

/// "Details" that unfolds into a box of small print, with a button to copy it.
pub struct Details {
    base: Base,
    text: String,
    toggle: Rc<Button>,
    copy: Rc<Button>,
    open: Cell<bool>,
    centred: Cell<bool>,
    /// It is opened or closed.
    pub on_size: Handler,
}
impl Details {
    pub fn new(text: String) -> Rc<Self> {
        let details = Rc::new_cyclic(|me: &Weak<Self>| Self {
            base: Base::new(me),
            text,
            toggle: Button::new(t!("Details"), Icon::ChevronDown, Look::Ghost),
            copy: Button::new(t!("Copy"), Icon::Copy, Look::Ghost),
            open: Cell::default(),
            centred: Cell::default(),
            on_size: Handler::default(),
        });
        let me = Rc::downgrade(&details);
        details.add(details.toggle.clone()).set_tag("toggle-details");
        details.toggle.on_click(when(&me, |d: &Self| d.open(!d.open.get())));
        details.add(details.copy.clone()).show(false);
        details.copy.on_click(when(&me, |d: &Self| {
            d.ui().host().set_clipboard(&d.text);
            d.ui().toast(t!("Copied"), Icon::Check);
        }));
        details
    }
    pub fn open(&self, on: bool) {
        self.open.set(on);
        self.toggle.set_icon(if on { Icon::ChevronUp } else { Icon::ChevronDown });
        self.copy.show(on);
        self.relayout();
        self.on_size.call();
    }
    /// The closed link in the middle instead of on the left.
    pub fn set_centred(&self) {
        self.centred.set(true);
    }
}
impl Widget for Details {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        if !self.open.get() {
            return size(max_width, 32.0);
        }
        let text = self.ui().text().measure_in(&self.text, Type::Caption.wrapped(), max_width - 24.0).h;
        size(max_width, 32.0 + 8.0 + text + 20.0)
    }
    fn layout(&self) {
        let mut top = self.rect().cut_top(32.0, 0.0);
        let w = self.toggle.measure(0.0).w;
        let centred = self.centred.get() && !self.open.get();
        self.toggle.place(if centred { top.middle(w, 32.0) } else { top.cut_left(w, 0.0) });
        self.copy.place(top.cut_right(self.copy.measure(0.0).w, 0.0));
    }
    fn paint(&self, c: &Canvas) {
        self.paint_children(c);
        if self.open.get() {
            let mut r = self.rect();
            r.cut_top(40.0, 0.0);
            c.fill(r, c[if c.theme.dark { Tok::Bg } else { Tok::Surface1 }], 6.0);
            c.stroke(r, c[Tok::Line], 6.0);
            c.text_top(r.inset_by(12.0, 10.0), &self.text, Type::Caption.wrapped(), c[Tok::Text2]);
        }
    }
}
