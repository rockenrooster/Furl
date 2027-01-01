//! The dialog that connects this PC to a server: one that was found on the network, or an address, and the code that the server shows.
use std::cell::{Cell, RefCell};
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
use furl_app::ui::scroll::ScrollView;
use furl_app::ui::text_field::TextField;
use furl_app::ui::widget::*;

use super::app::App;
use super::parts::{Stack, Tick, Words, draw_panel};
use crate::model::{Answer, Command, Server};

struct Body {
    me: Weak<Body>,
    base: Base,
    app: Weak<App>,
    label: Rc<Words>,
    scroll: Rc<ScrollView>,
    list: Rc<Stack>,
    found: RefCell<Vec<(String, Rc<Tick>)>>,
    address: Rc<TextField>,
    code: Rc<TextField>,
    code_label: Rc<Words>,
    wrong: Rc<Words>,
    ok: RefCell<Option<Rc<Button>>>,
    is_busy: Cell<bool>,
    /// Somebody has closed the dialog.
    is_gone: Cell<bool>,
    panel: Cell<Rect>,
}
impl Body {
    fn new(app: &Weak<App>) -> Rc<Self> {
        let body = Rc::new_cyclic(|me| Self {
            me: me.clone(),
            base: Base::new(me),
            app: app.clone(),
            label: Words::new(t!("Looking for servers on your network..."), Type::Row.wrapped(), Tok::Text2),
            scroll: ScrollView::new(),
            list: Stack::new(0.0),
            found: RefCell::default(),
            address: TextField::new(t!("Address"), t!("Name or address of the server, such as 192.168.1.20")),
            code: TextField::new(t!("Code"), t!("Such as K7QF-2MXR")),
            code_label: Words::new(
                t!("On the server, open Furl Backup and choose \"Backups of other PCs\". Type the code you see there:"),
                Type::Row.wrapped(),
                Tok::Text2,
            ),
            wrong: Words::new("", Type::Row.wrapped(), Tok::Bad),
            ok: RefCell::default(),
            is_busy: Cell::default(),
            is_gone: Cell::default(),
            panel: Cell::default(),
        });
        let changed = || {
            when_told(&body.me, |body: &Self, _: &str| {
                body.wrong.set("", Tok::Bad);
                body.changed();
            })
        };
        body.add(body.label.clone());
        body.add(body.scroll.clone()).set_content(body.list.clone());
        body.add(body.address.clone()).set_tag("address");
        body.address.on_change.set_with(changed());
        body.add(body.code_label.clone());
        body.add(body.code.clone()).set_tag("code");
        body.code.on_change.set_with(changed());
        body.add(body.wrong.clone());
        body
    }
    fn show_found(&self, all: Vec<(String, String)>) {
        self.label.set(
            if all.is_empty() {
                t!("No servers were found on your network. Type the address of one:")
            } else {
                t!("Choose a server, or type the address of another one:")
            },
            Tok::Text2,
        );
        for (name, address) in all {
            let tick = self.list.add(Tick::new(true, Icon::Server, name, address.clone()));
            let to = address.clone();
            tick.on_click.set(when(&self.me, move |body: &Self| {
                body.address.set_text(&to);
                body.wrong.set("", Tok::Bad);
                body.changed();
                let (ui, code) = (body.ui(), body.code.this());
                ui.focus(Some(&code), ui.focus_visible());
            }));
            self.found.borrow_mut().push((address, tick));
        }
        // the only one is meant, unless somebody has begun to type
        if let [(address, _)] = &self.found.borrow()[..]
            && self.address.is_empty()
        {
            self.address.set_text(address);
        }
        self.changed();
    }
    fn changed(&self) {
        let address = self.address.text();
        self.found.borrow().iter().for_each(|(at, tick)| tick.set_on(*at == address.trim()));
        let why = match () {
            _ if self.is_busy.get() => t!("Connecting..."),
            _ if address.trim().is_empty() => t!("Choose a server first."),
            _ if self.code.text().trim().is_empty() => t!("Type the code that the server shows."),
            _ => "",
        };
        if let Some(ok) = &*self.ok.borrow() {
            ok.enable(why.is_empty());
            ok.set_tooltip(why);
            ok.set_text(if self.is_busy.get() { t!("Connecting...") } else { t!("Connect") });
        }
        self.relayout();
    }
    fn places(&self, mut r: Rect) -> f32 {
        let top = r.y;
        self.label.cut_top(&mut r, 8.0);
        let list = self.list.measure(r.w - 28.0).h;
        let shown = list.min(4.5 * 40.0 * self.ui().text().room());
        self.scroll.show(list > 0.0);
        if list > 0.0 {
            let panel = r.cut_top(shown + 12.0, 10.0);
            self.panel.set(panel);
            self.scroll.place(panel.inset_by(14.0, 6.0));
        } else {
            self.panel.set(Rect::default());
        }
        self.address.place(r.cut_top(32.0, 16.0));
        self.code_label.cut_top(&mut r, 8.0);
        self.code.place(r.cut_top(32.0, 0.0));
        if self.wrong.measure(r.w).h > 0.0 {
            r.cut_top(8.0, 0.0);
            self.wrong.cut_top(&mut r, 0.0);
        }
        r.y - top
    }
}
impl Widget for Body {
    fn base(&self) -> &Base {
        &self.base
    }
    fn measure(&self, max_width: f32) -> Size {
        size(max_width, self.places(rect(0.0, 0.0, max_width, 1e5)))
    }
    fn layout(&self) {
        self.places(rect(self.rect().x, self.rect().y, self.rect().w, 1e5));
    }
    fn paint(&self, c: &Canvas) {
        if self.scroll.visible() {
            draw_panel(c, self.panel.get());
        }
        self.paint_children(c);
    }
}

/// `then` gets the server as soon as this PC is connected to it.
pub fn open(app: &Rc<App>, then: impl Fn(&Server) + 'static) {
    let me = Rc::downgrade(app);
    let body = Body::new(&me);
    let dialog = Dialog::new(t!("Connect to a backup server"), "", 480.0);
    dialog.set_body(body.clone());
    let (weak, shown, then) = (Rc::downgrade(&body), Rc::downgrade(&dialog), Rc::new(then));
    let go = move || {
        let Some((body, app)) = weak.upgrade().and_then(|body| Some((body.clone(), body.app.upgrade()?))) else {
            return;
        };
        let known: Vec<String> = app.view().iter().flat_map(|v| &v.servers).map(|s| s.fingerprint.clone()).collect();
        body.is_busy.set(true);
        body.changed();
        let (shown, weak, then) = (shown.clone(), weak.clone(), then.clone());
        let (address, code) = (body.address.text().trim().to_string(), body.code.text().trim().to_string());
        app.act(Command::Connect { address, code }, move |app, answer| {
            let Some((dialog, body)) = shown.upgrade().zip(weak.upgrade()).filter(|x| !x.1.is_gone.get()) else {
                return;
            };
            match answer {
                Answer::No(why) => {
                    body.is_busy.set(false);
                    let why = words::of_any(&why);
                    body.wrong.set(&why, Tok::Bad);
                    body.ui().announce(&why);
                    body.changed();
                }
                _ => {
                    // its name and its rule come with the next news
                    let chosen = then.clone();
                    app.when_news(move |view| {
                        if body.is_gone.get() {
                            return;
                        }
                        dialog.close();
                        let is_new = |s: &&Server| !known.contains(&s.fingerprint);
                        if let Some(server) = view.and_then(|v| v.servers.iter().find(is_new)) {
                            chosen(server);
                        }
                    });
                }
            }
        });
    };
    let ok = dialog.add_staying_button(t!("Connect"), Look::Accent, go);
    ok.set_tag("connect");
    ok.may_say([t!("Connect"), t!("Connecting...")]);
    *body.ok.borrow_mut() = Some(ok);
    dialog.add_button(t!("Cancel"), Look::Plain, || {}).set_tag("cancel");
    dialog.set_first_focus(&*body.address);
    dialog.on_closed.set(when(&Rc::downgrade(&body), |body: &Body| body.is_gone.set(true)));
    app.ui().open(dialog);
    body.changed();
    let body = Rc::downgrade(&body);
    app.act(Command::FindServers, move |_, answer| {
        if let Some(body) = body.upgrade() {
            body.show_found(if let Answer::Found(all) = answer { all } else { Vec::new() });
        }
    });
}
