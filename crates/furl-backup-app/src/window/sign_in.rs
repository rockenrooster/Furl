//! Saves a backup. If it goes to a folder that another PC shares, and that PC doesn't let the service in, this asks for a user name and a password first. They go to the service and nowhere else.
use std::cell::Cell;
use std::rc::{Rc, Weak};

use furl_app::base::geom::*;
use furl_app::base::words;
use furl_app::gfx::canvas::Canvas;
use furl_app::gfx::icons::Icon;
use furl_app::gfx::text::Type;
use furl_app::gfx::theme::Tok;
use furl_app::t;
use furl_app::ui::controls::{Button, Look};
use furl_app::ui::dialog::Dialog;
use furl_app::ui::text_field::TextField;
use furl_app::ui::widget::*;

use super::app::App;
use super::parts::{Stack, Words};
use crate::model::{Answer, Command};
use crate::profile::{Profile, Target};

/// `then` hears what came of it, or None if somebody has closed the question.
pub fn save(app: &App, profile: Profile, then: impl Fn(&Rc<App>, Option<Answer>) + 'static) {
    act(app, Command::Set(Box::new(profile)), then);
}
/// The same for anything that is about a folder.
pub fn act(app: &App, command: Command, then: impl Fn(&Rc<App>, Option<Answer>) + 'static) {
    act_and_tell(app, command, Rc::new(then));
}
type Then = Rc<dyn Fn(&Rc<App>, Option<Answer>)>;
fn act_and_tell(app: &App, command: Command, then: Then) {
    app.act(command.clone(), move |app, answer| match answer {
        Answer::SignIn { pc } => ask(app, &pc, command, then),
        answer => then(app, Some(answer)),
    });
}

struct Body {
    base: Base,
    all: Rc<Stack>,
    user: Rc<TextField>,
    password: Rc<TextField>,
    wrong: Rc<Words>,
    is_busy: Cell<bool>,
}
impl Body {
    fn new() -> Rc<Self> {
        let body = Rc::new_cyclic(|me| Self {
            base: Base::new(me),
            all: Stack::new(8.0),
            user: TextField::new(t!("User name"), t!("User name")),
            password: TextField::new(t!("Password"), t!("Password")),
            wrong: Words::new("", Type::Row.wrapped(), Tok::Bad),
            is_busy: Cell::default(),
        });
        body.add(body.all.clone());
        body.all.add(body.user.clone()).set_tag("user");
        body.all.add(body.password.clone()).set_tag("password");
        body.password.set_password();
        body.all.add(body.wrong.clone());
        body
    }
    fn changed(&self, ok: &Button) {
        let why = match () {
            _ if self.is_busy.get() => t!("Signing in..."),
            _ if self.user.text().trim().is_empty() => t!("Type a user name."),
            _ => "",
        };
        ok.enable(why.is_empty());
        ok.set_tooltip(why);
        ok.set_text(if self.is_busy.get() { t!("Signing in...") } else { t!("Sign in") });
    }
}
impl Widget for Body {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        self.all.measure(max_width)
    }
    fn layout(&self) {
        self.all.place(self.rect());
    }
    fn paint(&self, c: &Canvas) {
        self.paint_children(c);
    }
}

fn ask(app: &Rc<App>, pc: &str, command: Command, then: Then) {
    let target = match &command {
        Command::Set(profile) | Command::Continue { profile, .. } => &profile.target,
        Command::FindExisting { at } => at,
        _ => return then(app, None),
    };
    let Target::Folder(folder) = target else { return then(app, None) };
    let folder = folder.display().to_string();
    let body = Body::new();
    let text = t!(
        "{} doesn't let Furl Backup into its shared folder yet. Use an account that can save files there. Windows keeps the password, Furl Backup doesn't.",
        pc
    );
    let dialog = Dialog::new(t!("Sign in to {}", pc), text, Dialog::WIDTH);
    dialog.set_icon(Icon::Lock, Tok::Accent);
    dialog.set_body(body.clone());
    let (me, weak, shown): (Weak<App>, _, _) = (Rc::downgrade(app), Rc::downgrade(&body), Rc::downgrade(&dialog));
    // closed by somebody, and not because it is done
    let is_over = Rc::new(Cell::new(false));
    let (over, other, closed) = (is_over.clone(), then.clone(), me.clone());
    dialog.on_closed.set(move || {
        if let Some(app) = closed.upgrade().filter(|_| !over.replace(true)) {
            other(&app, None);
        }
    });
    let button: Rc<std::cell::RefCell<Weak<Button>>> = Rc::default();
    let own = button.clone();
    let go = move || {
        let Some(((body, app), ok)) = weak.upgrade().zip(me.upgrade()).zip(own.borrow().upgrade()) else { return };
        body.is_busy.set(true);
        body.changed(&ok);
        let (user, password) = (body.user.text().trim().to_string(), body.password.text());
        let (is_over, shown, weak, then, command) =
            (is_over.clone(), shown.clone(), weak.clone(), then.clone(), command.clone());
        app.act(Command::SignIn { folder: folder.clone(), user, password }, move |app, answer| {
            if is_over.get() {
                return; // somebody has closed it meanwhile
            }
            if let Answer::No(why) = answer {
                let Some(body) = weak.upgrade() else { return };
                let why = words::of_any(&why);
                body.is_busy.set(false);
                body.password.set_text("");
                body.wrong.set(&why, Tok::Bad);
                body.changed(&ok);
                let ui = body.ui();
                ui.announce(&why);
                ui.focus(Some(&body.password.this()), ui.focus_visible());
                return;
            }
            is_over.set(true);
            if let Some(dialog) = shown.upgrade() {
                dialog.close();
            }
            act_and_tell(app, command, then);
        });
    };
    let ok = dialog.add_staying_button(t!("Sign in"), Look::Accent, go);
    ok.set_tag("sign-in");
    ok.may_say([t!("Sign in"), t!("Signing in...")]);
    *button.borrow_mut() = Rc::downgrade(&ok);
    dialog.add_button(t!("Cancel"), Look::Plain, || {}).set_tag("cancel");
    for field in [&body.user, &body.password] {
        let (weak, ok) = (Rc::downgrade(&body), Rc::downgrade(&ok));
        field.on_change.set_with(move |_: &str| {
            if let Some((body, ok)) = weak.upgrade().zip(ok.upgrade()) {
                body.wrong.set("", Tok::Bad);
                body.changed(&ok);
            }
        });
    }
    dialog.set_first_focus(&*body.user);
    app.ui().open(dialog);
    body.changed(&ok);
}
