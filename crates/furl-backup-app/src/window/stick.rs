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
use super::parts::{Line, Stack, Tick, Wide, Words, rights_button};
use super::say;
use super::sheet::{Goes, Sheet, as_sold};
use crate::model::{Answer, Command, StickStep, StickTo, Sticks, UsbDrive, View};

/// What the ISO file is called. The folder is up to people.
const ISO: &str = "Furl Backup stick.iso";

pub struct StickPage {
    base: Base,
    app: Weak<App>,
    sheet: Rc<Sheet>,
    sticks: RefCell<Option<(Sticks, bool)>>,
    /// None: nobody has answered yet.
    drives: RefCell<Option<Vec<UsbDrive>>>,
    chosen: Cell<Option<usize>>,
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
        app.act(Command::FindUsb, move |app, answer| {
            let Some(page) = me.upgrade() else { return };
            *page.drives.borrow_mut() = Some(match answer {
                Answer::Usb(all) => all,
                Answer::No(why) => {
                    app.say(t!("Windows doesn't say which drives there are"), &why);
                    Vec::new()
                }
                _ => Vec::new(),
            });
            let drives = page.drives.borrow();
            let mut usable = (0..).zip(drives.iter().flatten()).filter(|x| x.1.refused.is_none());
            page.chosen.set(usable.next().map(|x| x.0).filter(|_| usable.next().is_none()));
            drop(drives);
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
        if let Some(drive) = self.chosen.get().and_then(|i| drives.as_ref()?.get(i)) {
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
    fn ask_for(&self, drive: &UsbDrive) {
        let (Some(app), me, to) = (self.app.upgrade(), self.me(), drive.clone()) else { return };
        let dialog = Dialog::new(t!("Everything on this drive will be deleted"), "", 480.0);
        let body = Stack::new(12.0);
        let what = volumes(drive);
        let nothing = t!("Nothing that Windows knows");
        body.add(Goes::new(if what.is_empty() { nothing } else { &what }, &name_of(drive)));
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
        for (i, drive) in drives.as_ref().unwrap_or(&nothing).iter().enumerate() {
            let on_it = volumes(drive);
            let about = match &drive.refused {
                Some(why) => words::of_any(why),
                None if on_it.is_empty() => t!("Empty, as far as Windows knows").into(),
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
                None => sheet.add_text(t!("Looking for USB drives...")),
                Some(all) if all.iter().all(|x| x.refused.is_some()) => {
                    sheet.add_text(t!("Plug in a USB drive with at least 2 GB."))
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
