//! The settings: a sheet over whatever is showing.
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use furl_engine::{Level, OFFERS_ULTRA, VERSION};

use super::update_sheet::available_text;
use crate::base::geom::*;
use crate::base::words::{self, Language};
use crate::core::app::{App, BackupOffer};
use crate::core::settings::ThemeChoice;
use crate::gfx::canvas::Canvas;
use crate::gfx::icons::Icon;
use crate::gfx::roll::{Roll, brand_bands};
use crate::gfx::text::Type;
use crate::gfx::theme::Tok;
use crate::shell::explorer::{ExplorerWish, default_apps_page};
use crate::ui::controls::{Button, Look, Segmented, Slider, Switch};
use crate::ui::dialog::Dialog;
use crate::ui::menu::{MenuItem, open_menu_under};
use crate::ui::scroll::ScrollView;
use crate::ui::text_field::TextField;
use crate::ui::widget::*;
use crate::update::Stage;

// Everything has to fit into the window as it opens for the first time, without scrolling.
const ROW: f32 = 38.0;
const TALL_ROW: f32 = 50.0;
const FOLDER: f32 = 44.0;
const ABOUT: f32 = 46.0;
const GAP: f32 = 12.0;
const TITLE: f32 = 22.0;
const INDENT: f32 = 20.0;
const PAD: f32 = 16.0;
const ROLL: f32 = 42.0;
const ROLL_GAP: f32 = 12.0;
const BUTTON_GAP: f32 = 16.0;
const THEME: &str = "Theme";
const COMPACT: &str = "Compact UI";
const ULTRA: &str = "Ultra level (experimental)";
const PROVE: &str = "Test new archives";

/// A sentence in small print.
struct SmallPrint {
    base: Base,
    text: RefCell<String>,
    /// Kept free on the right.
    margin: f32,
}
impl SmallPrint {
    fn new(text: &str, margin: f32) -> Rc<Self> {
        Rc::new_cyclic(|me| Self { base: Base::new(me), text: RefCell::new(text.into()), margin })
    }
    fn set_silently(&self, text: String) {
        if self.text.replace(text.clone()) != text {
            self.repaint();
        }
    }
    fn set(&self, text: String) {
        if self.text.replace(text.clone()) != text {
            if let Some(ui) = self.try_ui() {
                ui.announce(&text);
            }
            self.relayout();
        }
    }
}
impl Widget for SmallPrint {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        let (text, width) = (&*self.text.borrow(), max_width - self.margin);
        let high = || self.ui().text().measure_in(text, Type::Caption.wrapped(), width).h;
        size(width, if text.is_empty() { 0.0 } else { high() })
    }
    fn paint(&self, c: &Canvas) {
        c.text_top(self.rect(), &self.text.borrow(), Type::Caption.wrapped(), c[Tok::Text2]);
    }
    fn role(&self) -> Role {
        if self.text.borrow().is_empty() { Role::None } else { Role::Text }
    }
    fn label(&self) -> String {
        self.text.borrow().clone()
    }
}

/// How long the small window stays; the last one is "never".
const CLOSE_AFTER: [Option<u32>; 5] = [Some(0), Some(1), Some(3), Some(5), None];

#[derive(Clone, Copy, Default)]
struct Places {
    look: Rect,
    packing: Rect,
    explorer: Rect,
    about: Rect,
    roll: Rect,
    version: Rect,
    titles: [Rect; 3],
    /// Of the row about the small window.
    window: Rect,
    /// The name of Furl Backup, and the card that it stands in.
    backup: [Rect; 2],
}
struct SettingsBody {
    base: Base,
    app: Weak<App>,
    cores: i32,
    theme: Rc<Segmented>,
    compact: Rc<Switch>,
    language: Rc<Button>,
    level: Rc<Segmented>,
    ultra: Rc<Switch>,
    prove: Rc<Switch>,
    place: Rc<Segmented>,
    folder: Rc<TextField>,
    browse: Rc<Button>,
    threads: Rc<Slider>,
    open: Rc<Switch>,
    menu: Rc<Switch>,
    others: Rc<Switch>,
    defaults: Rc<Button>,
    close_after: Rc<Segmented>,
    state: Rc<SmallPrint>,
    check: Rc<Button>,
    get: Rc<Button>,
    look_for: Rc<Switch>,
    backup: Rc<Button>,
    backup_state: Rc<SmallPrint>,
    places: Cell<Places>,
}
impl SettingsBody {
    fn new(app: &Rc<App>) -> Rc<Self> {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as i32;
        let note = t!("This won't change your default apps.");
        let body = Rc::new_cyclic(|me: &Weak<Self>| Self {
            base: Base::new(me),
            app: Rc::downgrade(app),
            cores,
            theme: Segmented::new(words::of(THEME), &[t!("System"), t!("Light"), t!("Dark")]),
            compact: Switch::new(words::of(COMPACT), ""),
            language: Button::new("", Icon::Language, Look::Ghost),
            level: Segmented::new(t!("Default compression level"), &[t!("Fast"), t!("Balanced"), t!("Maximum")]),
            ultra: Switch::new(words::of(ULTRA), ""),
            prove: Switch::new(words::of(PROVE), ""),
            place: Segmented::new(t!("Save new archives"), &[t!("Next to the files"), t!("In a folder")]),
            folder: TextField::new(t!("Folder for new archives"), t!("Choose a folder")),
            browse: Button::plain(t!("Browse")),
            threads: Slider::new(t!("Number of CPU threads to use"), 1, cores),
            open: Switch::new(t!("Open .furl files with Furl"), ""),
            menu: Switch::new(t!("Show Furl in the right-click menu"), ""),
            others: Switch::new(t!("Include ZIP, 7z, RAR, TAR and other formats"), note),
            defaults: Button::new(t!("Default apps..."), Icon::None, Look::Ghost),
            close_after: Segmented::new(
                t!("Close the progress window after a successful task"),
                &["0 s", "1 s", "3 s", "5 s", t!("Never")],
            ),
            state: SmallPrint::new("", 0.0),
            check: Button::plain(t!("Check for updates")),
            get: Button::new(t!("Update"), Icon::None, Look::Accent),
            look_for: Switch::new(t!("Look for updates when Furl starts"), ""),
            backup: Button::plain(""),
            backup_state: SmallPrint::new("", 0.0),
            places: Cell::default(),
        });
        body.set_tag("settings-body");
        body.set_up(app, &Rc::downgrade(&body));
        body
    }
    /// Every language under its own name, so that whoever cannot read the others finds it.
    fn open_languages(&self) {
        let app = self.app();
        let now = app.settings.borrow().language;
        let all = [None].into_iter().chain(Language::ALL.map(Some));
        let entries = all.clone().map(|language| {
            let icon = if language == now { Icon::Check } else { Icon::None };
            let name = language.map_or(t!("System"), Language::name);
            MenuItem::new(name, icon, when(&self.app, move |app: &App| app.choose_language(language)))
        });
        let start = all.clone().position(|language| language == now).unwrap_or(0);
        open_menu_under(&self.ui(), self.language.rect(), entries.collect(), start);
    }
    fn set_up(&self, app: &App, me: &Weak<Self>) {
        let s = app.settings.borrow().clone();
        // what a control does with the settings
        let change = |f: Box<dyn Fn(&App)>| {
            when(&self.app, move |app: &App| {
                f(app);
                app.save_settings();
            })
        };

        self.add(self.theme.clone()).set_tag("theme");
        self.theme.select(s.theme as usize);
        self.theme.on_change.set_with(when_told(&self.app, |app: &App, &i: &usize| {
            let compact = app.settings.borrow().compact;
            app.choose_look(ThemeChoice::ALL[i], compact);
        }));

        self.add(self.compact.clone()).set_tag("compact");
        self.compact.set_on(s.compact);
        self.compact.set_tooltip(t!("Reduce spacing to fit more on screen"));
        self.compact.on_change.set_with(when_told(&self.app, |app: &App, &on: &bool| {
            let theme = app.settings.borrow().theme;
            app.choose_look(theme, on);
        }));

        self.add(self.language.clone()).set_tag("language");
        let chosen = s.language.map_or(t!("System"), Language::name);
        self.language.set_label(format!("{}: {chosen}", t!("Language")));
        self.language.set_tooltip(t!("Language"));
        self.language.on_click(when(me, Self::open_languages));

        self.add(self.level.clone()).set_tag("default-level");
        self.level.select((s.level as usize).clamp(1, 3) - 1);
        self.level.on_change.set_with(when_told(&self.app, |app: &App, &i: &usize| {
            app.settings.borrow_mut().level = Level::ALL[i + 1];
            app.save_settings();
        }));

        self.add(self.ultra.clone()).set_tag("offer-ultra");
        self.ultra.set_tooltip(t!("Makes archives smaller still, but they take longer to create and extract"));
        self.ultra.show(OFFERS_ULTRA);
        self.ultra.set_on(s.ultra);
        self.ultra.on_change.set_with(when_told(&self.app, |app: &App, &on: &bool| app.offer_ultra(on)));

        self.add(self.prove.clone()).set_tag("prove");
        self.prove.set_tooltip(t!(
            "Unpacks everything once more. If anything is wrong, the old archive stays. Takes a little longer."
        ));
        self.prove.set_on(s.prove);
        self.prove.on_change.set_with(when_told(&self.app, |app: &App, &on: &bool| {
            app.settings.borrow_mut().prove = on;
            app.save_settings();
        }));

        self.add(self.place.clone()).set_tag("place");
        self.place.select(usize::from(!s.beside));
        self.place.on_change.set_with(when_told(me, |body: &Self, &i: &usize| {
            let app = body.app();
            app.settings.borrow_mut().beside = i == 0;
            app.save_settings();
            body.relayout();
        }));
        self.add(self.folder.clone()).set_tag("default-folder");
        self.folder.set_text(&s.folder.display().to_string());
        self.folder.on_change.set_with(when_told(&self.app, |app: &App, text: &str| {
            app.settings.borrow_mut().folder = text.into();
            app.save_settings();
        }));
        self.add(self.browse.clone());
        self.browse.on_click(when(me, |body: &Self| {
            let app = body.app();
            let start = app.settings.borrow().folder.clone();
            if let Some(picked) = app.host().pick_folder(t!("Put new archives in"), &start) {
                body.folder.set_text(&picked.display().to_string());
                app.settings.borrow_mut().folder = picked;
                app.save_settings();
            }
        }));

        self.add(self.threads.clone()).set_tag("cores");
        self.threads.set(if s.threads != 0 { s.threads as i32 } else { self.cores });
        self.threads.on_change.set_with(when_told(me, |body: &Self, &n: &i32| {
            body.app().settings.borrow_mut().threads = if n >= body.cores { 0 } else { n as u32 };
            body.app().save_settings();
        }));

        for (switch, tag) in
            [(&self.open, "explorer-open"), (&self.menu, "explorer-menu"), (&self.others, "explorer-others")]
        {
            self.add(switch.clone()).set_tag(tag);
            switch.on_change.set_with(when_told(me, |body: &Self, _: &bool| body.explorer_changed()));
        }
        if app.host().explorer_is_shared() {
            self.open.set_tooltip(t!("This affects everyone who uses this PC. Windows will ask for permission."));
            self.menu.set_tooltip(t!("This affects everyone who uses this PC. Windows will ask for permission."));
        }
        self.show_explorer(app, false);
        self.add(self.defaults.clone()).set_tag("default-apps");
        self.defaults.set_tooltip(t!("Choose which app opens ZIP, 7z, RAR and other archives in Windows Settings"));
        self.defaults.on_click(when(&self.app, |app: &App| {
            app.host().open_page(default_apps_page(app.host().explorer_is_shared()))
        }));
        self.defaults.show(app.host().explorer_is_shared());
        self.add(self.close_after.clone()).set_tag("close-after");
        self.close_after.set_tooltip(t!("Applies to successful tasks started from the right-click menu"));
        let after = |s: &Option<u32>| s.map_or(u32::MAX, |s| s);
        let i = CLOSE_AFTER.iter().rposition(|c| after(c) <= after(&s.close_after)).unwrap_or(0);
        self.close_after.select(i);
        self.close_after.on_change.set_with(when_told(&self.app, |app: &App, &i: &usize| {
            app.settings.borrow_mut().close_after = CLOSE_AFTER[i];
            app.save_settings();
        }));

        self.add(self.backup_state.clone()).set_tag("backup-state");
        self.add(self.backup.clone()).set_tag("get-backup");
        self.backup.on_click(when(&self.app, App::take_backup_offer));
        self.add(self.state.clone()).set_tag("update-state");
        self.add(self.check.clone()).set_tag("check-updates");
        self.check.on_click(when(&self.app, |app: &App| app.check_for_updates()));
        self.add(self.get.clone()).set_tag("get-update");
        self.get.on_click(when(&self.app, |app: &App| app.show_update()));
        self.add(self.look_for.clone()).set_tag("look-for-updates");
        self.look_for.set_on(s.look_for_updates);
        let look_for = Rc::downgrade(&self.look_for);
        let look = change(Box::new(move |app| {
            if let Some(switch) = look_for.upgrade() {
                app.settings.borrow_mut().look_for_updates = switch.on();
            }
        }));
        self.look_for.on_change.set_with(move |_| look());
        self.updates_changed();
    }
    fn app(&self) -> Rc<App> {
        self.app.upgrade().expect("the app outlives its views")
    }

    /// Of its first part. What went wrong can take a second line.
    fn about_height(&self, width: f32) -> f32 {
        let buttons = self.get.measure(0.0).w.max(self.check.measure(0.0).w);
        let words = width - 2.0 * PAD - ROLL - ROLL_GAP - BUTTON_GAP - buttons;
        (20.0 + self.state.measure(words).h + 12.0).max(ABOUT)
    }
    /// Of the line about Furl Backup, with what there is to say below it.
    fn backup_height(&self, width: f32) -> f32 {
        if !self.backup.visible() {
            return 0.0;
        }
        let words = width - 2.0 * PAD - BUTTON_GAP - self.backup.measure(0.0).w;
        match self.backup_state.measure(words).h {
            0.0 => ROW + GAP,
            below => 20.0 + below + 16.0 + GAP,
        }
    }
    fn show_backup(&self, app: &App) {
        let offer = app.backup_offer();
        self.backup.show(offer.is_some());
        self.backup_state.show(offer.is_some());
        let Some(BackupOffer { text, button, is_on }) = offer else { return };
        // nobody wants to hear every percent
        let without = |x: &str| x.replace(|c: char| c.is_ascii_digit(), "");
        if without(&self.backup_state.label()) == without(&text) {
            self.backup_state.set_silently(text);
        } else {
            self.backup_state.set(text);
        }
        self.backup.set_text(button);
        self.backup.set_label(format!("{button}: {}", t!("Furl Backup: back up this PC on a schedule")));
        self.backup.set_tooltip(if button == t!("Install") {
            t!("Furl downloads its installer. Windows asks for permission, and Furl closes for a moment and opens again.")
        } else {
            ""
        });
        self.backup.enable(is_on);
    }
    fn folder_height(&self) -> f32 {
        if self.app().settings.borrow().beside { 0.0 } else { FOLDER }
    }
    fn explorer_height(&self) -> f32 {
        3.0 * ROW + TALL_ROW
    }

    fn explorer_changed(&self) {
        let app = self.app();
        let wish = ExplorerWish { open: self.open.on(), menu: self.menu.on(), others: self.others.on() };
        if !app.host().set_explorer(wish) {
            self.ui().toast(t!("Windows did not allow that change."), Icon::Warning);
        }
        self.show_explorer(&app, true);
        // it stays where it was put as long as the other two are off
        if !self.open.on() && !self.menu.on() && wish.others {
            self.others.set_on(true);
        }
    }
    /// The switches say what is in the registry, which other programs can change as well.
    fn show_explorer(&self, app: &App, animate: bool) {
        let now = app.host().explorer();
        for (switch, on) in [(&self.open, now.open), (&self.menu, now.menu), (&self.others, now.others)] {
            if !animate {
                switch.set_on(on);
            } else if switch.on() != on {
                switch.slide_to(on);
            }
        }
        self.others.enable(now.open || now.menu);
        self.others.set_tooltip(if self.others.enabled() {
            ""
        } else {
            t!("Turn on “Open .furl files with Furl” or “Show Furl in the right-click menu” first")
        });
    }
}
impl Widget for SettingsBody {
    fn base(&self) -> &Base {
        &self.base
    }
    fn updates_changed(&self) {
        let app = self.app();
        let (s, there) = (app.update_status(), app.update_offered());
        // One button takes the place of the other, together with the focus.
        let (shown, hidden) = if there { (&self.get, &self.check) } else { (&self.check, &self.get) };
        let ui = self.try_ui();
        let had = ui.as_ref().is_some_and(|ui| ui.has_focus(hidden.id()));
        self.state.set(match s.stage {
            _ if there => available_text(s.latest),
            Stage::Checking => t!("Checking...").into(),
            Stage::Current => t!("Furl is up to date").into(),
            _ => app.update_failure(),
        });
        hidden.show(false);
        shown.show(true);
        self.show_backup(&app);
        self.check.enable(app.has_updates()); // also while checking, or the focus would get lost
        if let Some(ui) = ui.filter(|_| had) {
            ui.focus(Some(&shown.this()), ui.focus_visible());
        }
    }
    fn measure(&self, max_width: f32) -> Size {
        let fixed = 3.0 * TITLE + 3.0 * GAP + 6.0 * ROW + self.explorer_height();
        size(max_width, fixed + self.folder_height() + self.about_height(max_width) + self.backup_height(max_width))
    }
    fn layout(&self) {
        let mut r = self.rect();
        let mut p = Places::default();
        let control = |row: Rect, w: &dyn Widget, width: f32| {
            w.place(row.inset_by(PAD, 0.0).cut_right(width, 0.0).middle(width, 32.0));
        };
        // it may have been chosen in another window
        let app = self.app();
        let (theme, compact) = (app.settings.borrow().theme as usize, app.settings.borrow().compact);
        if self.theme.selected() != theme {
            self.theme.select(theme);
        }
        if self.compact.on() != compact {
            self.compact.set_on(compact);
        }
        // Right under the title of the sheet, which says it all.
        p.look = r.cut_top(ROW, GAP);
        let mut look = p.look.inset_by(PAD, 0.0);
        let name = |text: &str| self.ui().text().measure(text, Type::Body).w;
        self.compact.place(look.cut_right(name(words::of(COMPACT)) + 12.0 + 20.0 + 40.0, 0.0).inset_by(0.0, 4.0));
        look.cut_left(name(words::of(THEME)), 14.0);
        self.theme.place(look.cut_left(self.theme.measure(0.0).w, 10.0).inset_by(0.0, 3.0));
        self.language.place(look.cut_left(32.0, 0.0).inset_by(0.0, 3.0));

        p.titles[0] = r.cut_top(TITLE, 0.0);
        let folder = self.folder_height();
        p.packing = r.cut_top(4.0 * ROW + folder, GAP);
        let mut inner = p.packing;
        control(inner.cut_top(ROW, 0.0), &*self.level, self.level.measure(0.0).w);
        // two switches in one row, or not everything would fit
        let mut row = inner.cut_top(ROW, 0.0).inset_by(PAD, 0.0);
        let prove = row.cut_right(name(words::of(PROVE)) + 12.0 + 20.0 + 40.0, 24.0);
        self.prove.place(prove.middle(prove.w, self.prove.measure(prove.w).h));
        self.ultra.place(row.middle(row.w, self.ultra.measure(row.w).h));
        control(inner.cut_top(ROW, 0.0), &*self.place, self.place.measure(0.0).w);
        self.folder.show(folder > 0.0);
        self.browse.show(folder > 0.0);
        if folder > 0.0 {
            let mut line = inner.cut_top(FOLDER, 0.0).inset_by(PAD, 0.0);
            let w = self.browse.measure(0.0).w;
            self.browse.place(line.cut_right(w, 8.0).middle(w, 32.0));
            self.folder.place(line.middle(line.w, 32.0));
        }
        control(inner, &*self.threads, (inner.w * 0.42).min(220.0));

        p.titles[1] = r.cut_top(TITLE, 0.0);
        if self.defaults.visible() {
            let (line, w) = (p.titles[1], self.defaults.measure(0.0).w);
            self.defaults.place(rect(line.right() - w, line.y - 6.0, w, 28.0));
        }
        p.explorer = r.cut_top(self.explorer_height(), GAP);
        inner = p.explorer;
        self.open.place(inner.cut_top(ROW, 0.0).inset_by(PAD, 4.0));
        self.menu.place(inner.cut_top(ROW, 0.0).inset_by(PAD, 4.0));
        // Set in, because it depends on the two above.
        let mut sub = inner.cut_top(TALL_ROW, 0.0).inset_by(PAD, 0.0);
        sub.cut_left(INDENT, 0.0);
        self.others.place(sub.middle(sub.w, self.others.measure(sub.w).h));
        p.window = inner;
        control(inner, &*self.close_after, self.close_after.measure(0.0).w);

        // A card of its own above the last one: nobody would find it below the edge of the window.
        let backup = self.backup_height(r.w);
        if backup > 0.0 {
            let card = r.cut_top(backup - GAP, GAP);
            let mut line = card.inset_by(PAD, 0.0);
            let w = self.backup.measure(0.0).w;
            self.backup.place(line.cut_right(w, BUTTON_GAP).middle(w, 30.0));
            let below = self.backup_state.measure(line.w).h;
            let mut words = line.middle(line.w, 20.0 + below);
            p.backup = [words.cut_top(20.0, 0.0), card];
            self.backup_state.place(words);
        }

        p.titles[2] = r.cut_top(TITLE, 0.0);
        let height = self.about_height(r.w);
        p.about = r.cut_top(height + ROW, 0.0);
        inner = p.about;
        let mut line = inner.cut_top(height, 0.0).inset_by(PAD, 0.0);
        let w = self.get.measure(0.0).w.max(self.check.measure(0.0).w);
        let place = line.cut_right(w, BUTTON_GAP).middle(w, 32.0);
        let own = self.get.measure(0.0).w.max(88.0);
        self.check.place(place);
        self.get.place(rect(place.right() - own, place.y, own, place.h));
        p.roll = line.cut_left(ROLL, ROLL_GAP);
        let below = self.state.measure(line.w).h;
        let mut words = line.middle(line.w, 20.0 + below);
        p.version = words.cut_top(20.0, 0.0);
        self.state.place(words);
        self.look_for.place(inner.inset_by(PAD, 4.0));
        self.places.set(p);
    }
    fn paint(&self, c: &Canvas) {
        let p = self.places.get();
        for (r, title) in p.titles.iter().zip([t!("New archives"), t!("Explorer"), t!("About")]) {
            c.text_top(*r, title, Type::RowStrong, c[Tok::Text2]);
        }
        let card = |r: Rect| {
            c.fill(r, c[if c.theme.dark { Tok::Surface2 } else { Tok::Surface1 }], 10.0);
            c.stroke(r, c[Tok::Line], 10.0);
        };
        let name = |row: Rect, text: &str| c.text(row.inset_by(PAD, 0.0), text, Type::Body, c[Tok::Text1]);
        let rule = |r: Rect, y: f32| c.hline(r.x + PAD, r.right() - PAD, y, c[Tok::Line]);

        card(p.look);
        name(p.look, words::of(THEME));
        card(p.packing);
        let mut r = p.packing;
        name(r.cut_top(ROW, 0.0), t!("Level"));
        rule(p.packing, r.y);
        r.cut_top(ROW, 0.0);
        rule(p.packing, r.y);
        name(r.cut_top(ROW, 0.0), t!("Save in"));
        r.cut_top(self.folder_height(), 0.0);
        rule(p.packing, r.y);
        let (used, cores) = (self.threads.get(), self.cores);
        let w = name(r, t!("CPU threads"));
        let threads = if used >= cores { t!("all {} threads", cores) } else { t!("{} of {} threads", used, cores) };
        c.text(rect(r.x + PAD + w + 10.0, r.y, 160.0 * c.room(), r.h), &threads, Type::Row.tabular(), c[Tok::Text2]);

        card(p.explorer);
        rule(p.explorer, p.explorer.y + ROW);
        let e = p.explorer;
        c.hline(e.x + PAD + INDENT, e.right() - PAD, e.y + 2.0 * ROW, c[Tok::Line]);
        rule(e, p.window.y);
        name(p.window, t!("Small window closes after"));

        let [backup, line] = p.backup;
        if line.h > 0.0 {
            card(line);
            c.text(backup, t!("Furl Backup: back up this PC on a schedule"), Type::Body, c[Tok::Text1]);
        }
        card(p.about);
        rule(p.about, p.about.bottom() - ROW);
        Roll::fitted(32.0, c.scale).draw_still(c, p.roll, &brand_bands(c.theme), 0.0);
        c.text(p.version, &format!("Furl {VERSION}"), Type::BodyStrong, c[Tok::Text1]);
        self.paint_children(c);
    }
}

pub fn settings_sheet(app: &Rc<App>) -> Rc<Dialog> {
    let sheet = Dialog::new(t!("Settings"), "", 580.0);
    let scroll = sheet.set_body(ScrollView::new());
    scroll.set_bleed(16.0); // the bar lives in the sheet's margin
    scroll.set_content(SettingsBody::new(app));
    sheet.add_button(t!("Done"), Look::Accent, || {}).set_tag("ok");
    let credit = t!("Furl uses 7-Zip to open RAR, 7z and other formats (GNU LGPL, 7-zip.org).");
    sheet.set_corner(SmallPrint::new(credit, 16.0));
    sheet
}
