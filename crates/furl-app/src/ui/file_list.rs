//! Files, and something about each of them.
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use super::list::{List, ListState, RowLook};
use super::widget::*;
use crate::base::geom::*;
use crate::gfx::canvas::Canvas;
use crate::gfx::text::Type;
use crate::gfx::theme::Tok;

/// Why files were skipped, or what links lead to.
pub struct FileList {
    base: Base,
    list: ListState,
    label: &'static str,
    /// What is said about them ends with a path, of which the end matters as well.
    has_paths: bool,
    rows: RefCell<Vec<(String, String)>>,
    /// Width of the widest name in the normal look, so that what is said about them lines up.
    names: Cell<Option<f32>>,
}
impl FileList {
    pub const ROW: f32 = 32.0;

    pub fn new(label: &'static str, has_paths: bool, rows: Vec<(String, String)>) -> Rc<Self> {
        let list = Rc::new_cyclic(|me: &Weak<Self>| Self {
            base: Base::new(me),
            list: ListState::new(Self::ROW, false, false),
            label,
            has_paths,
            rows: RefCell::new(rows),
            names: Cell::default(),
        });
        let me: Weak<dyn List> = Rc::downgrade(&list) as _;
        list.set_up(me);
        list
    }
    pub fn set(&self, rows: Vec<(String, String)>) {
        *self.rows.borrow_mut() = rows;
        self.names.take();
        self.rows_changed(false);
    }
    fn names_width(&self, c: &Canvas) -> f32 {
        let widest = self.names.get().unwrap_or_else(|| {
            // Measuring a few hundred is plenty; longer names are cut in the middle anyway.
            let rows = self.rows.borrow();
            let widest = rows.iter().take(300).fold(0f32, |w, row| w.max(c.measure(&row.0, Type::Row).w));
            widest / c.room()
        });
        self.names.set(Some(widest));
        widest * c.room()
    }
}
impl List for FileList {
    fn list(&self) -> &ListState {
        &self.list
    }
    fn count(&self) -> usize {
        self.rows.borrow().len()
    }
    fn paint_row(&self, c: &Canvas, row: usize, r: Rect, look: RowLook) {
        let card = r.inset_by(4.0, 1.0);
        if look.hot || look.selected {
            c.fill(card, c[if look.selected { Tok::Surface3 } else { Tok::Surface2 }], 6.0);
        }
        if look.ring {
            c.stroke_wide(card, c[Tok::Focus], 6.0, 2.0);
        }
        let (name, reason) = &self.rows.borrow()[row];
        let mut line = r.inset_by(14.0, 0.0);
        let left = line.cut_left((line.w * 0.36).min(self.names_width(c) + 4.0), 20.0);
        c.text(left, &c.text_engine.fit_middle(name, Type::Row, left.w), Type::Row, c[Tok::Text1]);
        let cut = self.has_paths.then(|| c.text_engine.fit_middle(reason, Type::Row, line.w));
        c.text(line, cut.as_deref().unwrap_or(reason), Type::Row, c[Tok::Text2]);
    }
    fn row_label(&self, row: usize) -> String {
        let (name, reason) = &self.rows.borrow()[row];
        format!("{name}. {reason}")
    }
}
impl Widget for FileList {
    fn base(&self) -> &Base {
        &self.base
    }
    fn behaviour(&self) -> Behaviour<'_> {
        Behaviour::List(self)
    }
    fn label(&self) -> String {
        self.label.into()
    }
}
