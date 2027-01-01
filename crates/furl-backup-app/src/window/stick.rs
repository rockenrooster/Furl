//! The page that makes a USB stick. With that, a PC that doesn't start any more gets its backup back.
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::{Rc, Weak};

use furl_app::base::words;
use furl_app::gfx::canvas::Canvas;
use furl_app::gfx::icons::Icon;
use furl_app::t;
use furl_app::ui::controls::{Button, Look};
use furl_app::ui::dialog::Dialog;
use furl_app::ui::widget::*;

use super::app::{App, Page};
use super::parts::{Line, Problem, Stack, Tick, Wide, Words, rights_button};
use super::say;
use super::sheet::{Goes, Sheet, as_sold};
use crate::model::{Answer, Command, Seen, StickStep, StickTo, Sticks, UsbDrive, View};

/// What the ISO file is called. The folder is up to people.
const ISO: &str = "Furl Backup stick.iso";

pub struct StickPage {
    base: Base,
    app: Weak<App>,
    sheet: Rc<Sheet>,
    sticks: RefCell<Option<(Sticks, bool)>>,
    /// None: nobody has answered yet. An error is in words for people.
    drives: RefCell<Option<Result<Vec<Seen>, String>>>,
    chosen: Cell<Option<usize>>,
    /// So often somebody has asked which drives there are. Only the last answer counts.
    asked: Cell<u32>,
    /// Somebody has read that it's done, and wants another one.
    is_read: Cell<bool>,
}
impl StickPage {
    pub fn new(app: &Weak<App>) -> Rc<Self> {
        let page = Rc::new_cyclic(|me| Self {
            base: Base::new(me),
            app: app.clone(),
            sheet: Sheet::new(),
            sticks: RefCell::default(),
            drives: RefCell::default(),
            chosen: Cell::default(),
            asked: Cell::default(),
            // what was before this page isn't news
            is_read: Cell::new(true),
        });
        page.add(page.sheet.clone());
        let me = page.me();
        page.sheet.back.on_click(when(&me, Self::other_button));
        page.sheet.next.iter().for_each(|next| next.on_click(when(&me, Self::main_button)));
        page
    }
    fn me(&self) -> Weak<Self> {
        let this: Rc<dyn std::any::Any> = self.this();
        this.downcast().map(|x| Rc::downgrade(&x)).unwrap_or_default()
    }
    pub fn look_for_drives(&self) {
        let (Some(app), me) = (self.app.upgrade(), self.me()) else { return };
        self.drives.take();
        self.chosen.set(None);
        let number = self.asked.get() + 1;
        self.asked.set(number);
        app.act(Command::FindUsb, move |_, answer| {
            let Some(page) = me.upgrade().filter(|page| page.asked.get() == number) else { return };
            let found = match answer {
                Answer::Usb(all) => Ok(all),
                Answer::No(why) => Err(why),
                _ => Ok(Vec::new()),
            };
            // One with backups on it, or of which nobody knows whether there are any, has to be chosen by somebody.
            let mut usable = (0..).zip(found.iter().flatten()).filter(|x| x.1.drive.refused.is_none());
            let only =
                usable.next().filter(|x| usable.next().is_none() && x.1.backups.is_empty() && x.1.unsure.is_none());
            page.chosen.set(only.map(|x| x.0));
            *page.drives.borrow_mut() = Some(found);
            page.show();
        });
    }
    fn main_button(&self) {
        let Some((sticks, may_change)) = self.sticks.borrow().clone() else { return };
        if !may_change {
            return;
        }
        if sticks.making.is_some() {
            return self.tell(Command::StopStick, "That didn't work");
        }
        if !self.is_read.get() && sticks.last.is_some() {
            self.is_read.set(true);
            self.look_for_drives();
            return self.show();
        }
        let drives = self.drives.borrow();
        if let Some(drive) = self.chosen.get().and_then(|i| drives.as_ref()?.as_ref().ok()?.get(i)) {
            self.ask_for(drive);
        }
    }
    fn other_button(&self) {
        let Some(app) = self.app.upgrade() else { return };
        if let Some(folder) = app.host().pick_folder(t!("Choose a folder for the ISO file"), Path::new("")) {
            self.make(StickTo::Iso(folder.join(ISO).to_string_lossy().into_owned()));
        }
    }
    /// The last time that anybody sees what is on it.
    fn ask_for(&self, seen: &Seen) {
        let (Some(app), me, to) = (self.app.upgrade(), self.me(), seen.clone()) else { return };
        let drive = &seen.drive;
        let dialog = Dialog::new(t!("Everything on this drive will be deleted"), "", 480.0);
        let body = Stack::new(12.0);
        let what = volumes(drive);
        let what = match &what[..] {
            "" if drive.is_blank => t!("Nothing, it's empty"),
            "" => t!("Something that Windows can't show"),
            what => what,
        };
        body.add(Goes::new(what, &name_of(drive)));
        if !seen.backups.is_empty() {
            let problem = body.add(Problem::inside());
            problem.set(Some(&t!("The backups of {} on this drive will be deleted as well.", seen.backups.join(", "))));
        }
        if let Some(why) = &seen.unsure {
            body.add(Problem::inside()).set(Some(why));
        }
        dialog.set_body(body);
        let make = move || {
            if let Some(page) = me.upgrade() {
                page.make(StickTo::Usb(to.clone()));
            }
        };
        dialog.add_button(t!("Delete everything and make the stick"), Look::Danger, make).set_tag("yes");
        dialog.add_button(t!("Cancel"), Look::Plain, || {}).set_tag("cancel");
        app.ui().open(dialog);
    }
    fn make(&self, to: StickTo) {
        self.is_read.set(false);
        self.tell(Command::MakeStick { to }, "The USB stick couldn't be made");
    }
    fn tell(&self, command: Command, failed: &'static str) {
        if let Some(app) = self.app.upgrade() {
            app.tell_service(0, command, failed);
        }
    }

    fn show(&self) {
        let Some((sticks, may_change)) = self.sticks.borrow().clone() else { return };
        let sheet = &self.sheet;
        sheet.clear();
        match (&sticks.making, &sticks.last) {
            (Some((step, share)), _) => show_step(sheet, *step, *share),
            (None, Some(Ok(()))) if !self.is_read.get() => {
                sheet.head(
                    t!("Your USB stick is ready"),
                    t!(
                        "Keep it in a safe place. If this PC doesn't start any more, or gets a new drive, plug it in, turn on the PC and press the key for the boot menu, often F12, F11, F8 or Esc."
                    ),
                );
                sheet.buttons("", t!("Done"), Look::Accent, true);
            }
            (None, Some(Err(why))) if !self.is_read.get() => {
                sheet.head(t!("The USB stick couldn't be made"), &words::of_any(why));
                sheet.buttons("", t!("Try again"), Look::Accent, true);
            }
            _ => self.show_drives(&sticks, may_change),
        }
        sheet.relayout();
    }
    fn show_drives(&self, sticks: &Sticks, may_change: bool) {
        let (sheet, drives) = (&self.sheet, self.drives.borrow());
        sheet.head(
            t!("USB stick for emergencies"),
            t!("If this PC doesn't start any more, or gets a new drive, start it from this stick. It finds your backup of the whole PC and restores it."),
        );
        if sticks.is_too_old {
            sheet.add_warning(t!(
                "A stick that you have made is too old for new backups. Make a new one, and remove the old one from the list."
            ));
        }
        let nothing = Vec::new();
        for (i, seen) in drives.as_ref().and_then(|x| x.as_ref().ok()).unwrap_or(&nothing).iter().enumerate() {
            let drive = &seen.drive;
            let on_it = volumes(drive);
            let about = match &drive.refused {
                Some(why) => words::of_any(why),
                None if drive.is_blank => t!("Empty").into(),
                None if on_it.is_empty() => t!("Windows can't show what's on it").into(),
                None if !seen.backups.is_empty() => {
                    t!("On it now: {}. There are backups on it: {}", on_it, seen.backups.join(", "))
                }
                None => t!("On it now: {}", on_it),
            };
            let tick = sheet.add_line(Tick::new(true, Icon::Usb, name_of(drive), about), "usb");
            tick.set_on(self.chosen.get() == Some(i));
            tick.enable(drive.refused.is_none());
            tick.on_click.set(when(&self.me(), move |page: &Self| {
                page.chosen.set(Some(i));
                page.show();
            }));
        }
        if !may_change {
            sheet.add_text(t!("To make one, you need administrator rights."));
            sheet.more.add(rights_button(&self.app));
        } else {
            match &*drives {
                None => sheet.add_text(t!("Searching your USB drives for backups...")),
                Some(Err(why)) => sheet.add_problem(&words::of_any(why)),
                Some(Ok(all)) if all.iter().all(|x| x.drive.refused.is_some()) => {
                    sheet.add_text(t!("Plug in a USB drive with at least 2 GB."));
                }
                _ => {}
            }
            let again = sheet.more.add(Button::plain(t!("Look again")));
            again.set_tag("again");
            again.on_click(when(&self.me(), |page: &Self| {
                page.look_for_drives();
                page.show();
            }));
        }
        for stick in &sticks.made {
            let when_made = t!("Stick from {}", say::from(stick.made));
            let gone = Button::new(t!("Remove from the list"), Icon::None, Look::Ghost);
            gone.set_tag("forget");
            gone.enable(may_change);
            let made = stick.made;
            gone.on_click(when(&self.me(), move |page: &Self| {
                page.tell(Command::ForgetStick { made }, "That couldn't be changed");
            }));
            let about = Words::with_icon(when_made, Icon::Check);
            sheet.list.add(Line::new(16.0, &[(Wide::Rest, about as _), (Wide::Own, gone as _)]));
        }
        let iso = if may_change { t!("Save as an ISO file...") } else { "" };
        sheet.buttons(iso, t!("Make USB stick"), Look::Accent, may_change && self.chosen.get().is_some());
    }
}
fn show_step(sheet: &Sheet, step: StickStep, share: f64) {
    // about as long as each of them takes
    let (number, text, from, to) = match step {
        StickStep::Preparing => (1, t!("Putting everything together from this PC"), 0.0, 0.5),
        StickStep::Writing => (2, t!("Writing"), 0.5, 0.85),
        StickStep::Comparing => (3, t!("Checking what was written"), 0.85, 1.0),
    };
    sheet.head(
        &t!("Step {} of 3: {}", number, text),
        t!("This takes a few minutes. You can close this window, and Furl Backup goes on."),
    );
    sheet.bar.set(from + (to - from) * share.clamp(0.0, 1.0));
    sheet.bar.show(true);
    sheet.buttons("", t!("Stop"), Look::Plain, true);
}
fn name_of(d: &UsbDrive) -> String {
    let model = if d.model.is_empty() { t!("Unknown drive") } else { &d.model };
    format!("{model}, {}", as_sold(d.size))
}
/// "E: (Photos), F:"
fn volumes(d: &UsbDrive) -> String {
    let named: Vec<&str> = d.volumes.iter().map(|x| &x[..]).filter(|x| !x.is_empty()).collect();
    let nameless = d.volumes.len() - named.len();
    let mut all = named.join(", ");
    if nameless != 0 {
        let more = say::nameless(nameless);
        all = if all.is_empty() { more } else { format!("{all}, {more}") };
    }
    all
}
impl Page for StickPage {
    fn news(&self, view: Option<&View>) {
        let Some(view) = view else { return };
        let now = (view.sticks.clone(), view.may_change);
        let is_first = self.sticks.borrow().is_none();
        if self.sticks.borrow().as_ref() == Some(&now) {
            return;
        }
        // one that goes on since before this page was opened is somebody's as well
        if now.0.making.is_some() {
            self.is_read.set(false);
        }
        *self.sticks.borrow_mut() = Some(now);
        if is_first && view.may_change {
            self.look_for_drives();
        }
        self.show();
    }
}
impl Widget for StickPage {
    fn base(&self) -> &Base {
        &self.base
    }
    fn layout(&self) {
        self.sheet.place(self.rect());
    }
    fn paint(&self, c: &Canvas) {
        self.paint_children(c);
    }
    fn role(&self) -> Role {
        Role::Group
    }
    fn label(&self) -> String {
        t!("USB stick for emergencies").into()
    }
}
