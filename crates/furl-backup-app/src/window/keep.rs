//! Asks for a rule for old versions if none of those in the menu fits. It can keep exactly what the command line tool can with `--keep`.
use std::rc::{Rc, Weak};

use furl_app::base::geom::*;
use furl_app::base::{format, words};
use furl_app::gfx::canvas::Canvas;
use furl_app::gfx::text::Type;
use furl_app::gfx::theme::Tok;
use furl_app::t;
use furl_app::ui::controls::{Button, Look};
use furl_app::ui::dialog::Dialog;
use furl_app::ui::text_field::TextField;
use furl_app::ui::widget::*;
use furl_engine::Keep;

use super::app::App;
use super::parts::{Line, Stack, Wide, Words};
use crate::profile::{CHOOSE_A_RULE, goes_by_date};

/// More than that is a slip of the finger.
const MOST: u32 = 9999;
const NOT_A_NUMBER: &str = "Only type whole numbers up to 9999.";

/// What is in the fields: days, weeks, months, years and the newest versions. An empty one wants nothing. Or what is wrong.
fn rule(fields: &[String; 5]) -> Result<Keep, &'static str> {
    let number = |text: &String| match text.trim() {
        "" => Ok(0),
        text if text.bytes().all(|c| c.is_ascii_digit()) => {
            text.parse().ok().filter(|n| *n <= MOST).ok_or(NOT_A_NUMBER)
        }
        _ => Err(NOT_A_NUMBER),
    };
    let [days, weeks, months, years, last] = fields.each_ref().map(number);
    let keep = Keep { last: last?, days: days?, weeks: weeks?, months: months?, years: years? };
    if goes_by_date(&keep) { Ok(keep) } else { Err(CHOOSE_A_RULE) }
}

struct Body {
    base: Base,
    all: Rc<Stack>,
    fields: [Rc<TextField>; 5],
    /// How much that is, or what is wrong.
    sum: Rc<Words>,
}
impl Body {
    fn new(now: &Keep) -> Rc<Self> {
        let all = Stack::new(8.0);
        let fields = [
            ("keep-days", t!("days"), now.days),
            ("keep-weeks", t!("weeks"), now.weeks),
            ("keep-months", t!("months"), now.months),
            ("keep-years", t!("years"), now.years),
            ("keep-last", t!("newest versions, even if they're from the same day"), now.last),
        ]
        .map(|(tag, unit, n)| {
            let field = TextField::new(unit, "");
            if n != 0 {
                field.set_text(&n.to_string());
            }
            field.set_tag(tag);
            let unit = Words::new(unit, Type::Row, Tok::Text1);
            all.add(Line::new(12.0, &[(Wide::Fixed(84.0), field.clone() as _), (Wide::Rest, unit as _)]));
            field
        });
        let sum = Words::new("", Type::Row.wrapped(), Tok::Text2);
        all.put(14.0, &sum);
        let body = Rc::new_cyclic(|me| Self { base: Base::new(me), all, fields, sum });
        body.add(body.all.clone());
        body
    }
    fn rule(&self) -> Result<Keep, &'static str> {
        rule(&self.fields.each_ref().map(|x| x.text()))
    }
    fn changed(&self, ok: &Button) {
        let (rule, mut why) = (self.rule(), "");
        match rule {
            Ok(k) => {
                let most = [k.last, k.days, k.weeks, k.months, k.years].into_iter().map(u64::from).sum();
                self.sum.set(t!("Keeps up to {}.", format::plural(most, "version", "versions")), Tok::Text2);
            }
            Err(e) => {
                why = words::of(e);
                self.sum.set(why, Tok::Bad);
            }
        }
        ok.enable(why.is_empty());
        ok.set_tooltip(why);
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

/// `now`: what the fields begin with. `is_for_all`: it goes for the backups of all PCs. `then` only hears of a rule that somebody has chosen.
pub fn ask(app: &App, now: Keep, is_for_all: bool, then: impl Fn(Keep) + 'static) {
    let text = if is_for_all {
        t!(
            "This goes for the backups of all your PCs. This PC keeps everything from the last 24 hours, and the last version of each of these days, weeks, months and years. It deletes the other old versions. Leave a field empty if you don't need it."
        )
    } else {
        t!(
            "Furl Backup keeps everything from the last 24 hours, and the last version of each of these days, weeks, months and years. It deletes the other old versions. Leave a field empty if you don't need it."
        )
    };
    let (dialog, body) = (Dialog::new(t!("How many old versions?"), text, Dialog::WIDTH), Body::new(&now));
    dialog.set_body(body.clone());
    let weak: Weak<Body> = Rc::downgrade(&body);
    let its = weak.clone();
    let ok = dialog.add_button(t!("Use this rule"), Look::Accent, move || {
        if let Some(Ok(keep)) = its.upgrade().map(|body| body.rule()) {
            then(keep);
        }
    });
    ok.set_tag("use-rule");
    dialog.add_button(t!("Cancel"), Look::Plain, || {}).set_tag("cancel");
    for field in &body.fields {
        let (weak, ok) = (weak.clone(), Rc::downgrade(&ok));
        field.on_change.set_with(move |_: &str| {
            if let Some((body, ok)) = weak.upgrade().zip(ok.upgrade()) {
                body.changed(&ok);
            }
        });
    }
    dialog.set_first_focus(&*body.fields[0]);
    app.ui().open(dialog);
    body.changed(&ok);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_in_the_fields() {
        let of = |all: [&str; 5]| rule(&all.map(String::from));
        let all = Keep { last: 24, days: 14, weeks: 8, months: 6, years: 3 };
        assert_eq!(of(["14", " 8 ", "6", "3", "24"]), Ok(all));
        assert_eq!(of(["", "", "", "1", ""]), Ok(Keep { years: 1, ..Default::default() }));
        assert_eq!(of(["9999", "", "0", "", ""]), Ok(Keep { days: 9999, ..Default::default() }));
        // nothing, or only a number of versions: everybody who can press "Back up now" could push out the good ones
        for none in [["", "", "", "", ""], ["0", "0", "0", "0", "0"], ["", "", "", "", "5"]] {
            assert_eq!(of(none), Err(CHOOSE_A_RULE));
        }
        for wrong in ["10000", "-1", "1.5", "seven", "7 d", "+7", "99999999999999999999", "٧"] {
            assert_eq!(of([wrong, "4", "", "", ""]), Err(NOT_A_NUMBER), "{wrong}");
        }
    }
}
