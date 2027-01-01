//! The root of the widget tree: routes input, keeps focus, hover and capture, stacks overlays (menus, dialogs), runs timers,
//! and animates the change from one view to the next.
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use super::anim::{Fade, HOVER, MENU, Moves, RISE, VIEW};
use super::host::Host;
use super::widget::*;
use crate::base::geom::*;
use crate::gfx::canvas::{Canvas, translation};
use crate::gfx::icons::Icon;
use crate::gfx::text::{TextEngine, Type};
use crate::gfx::theme::Tok;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OverlayKind {
    Menu,
    Sheet,
}
/// What everything has that lies above the view: a menu, a dialog, a sheet.
pub struct OverlayState {
    kind: OverlayKind,
    fade: Cell<Fade>,
    closing: Cell<bool>,
    focus_before: Link,
    ring_before: Cell<bool>,
}
impl OverlayState {
    pub fn new(kind: OverlayKind) -> Self {
        let (fade, closing, ring_before) = Default::default();
        Self { kind, fade, closing, focus_before: Link::default(), ring_before }
    }
    /// Opening or closing progress, 0 to 1.
    pub fn shown(&self, c: &Canvas) -> f32 {
        c.follow(&self.fade)
    }
    pub fn closing(&self) -> bool {
        self.closing.get()
    }
}
pub trait Overlay: Widget {
    fn overlay(&self) -> &OverlayState;
    /// Escape, or a click outside. False to stay open.
    fn dismiss(&self) -> bool {
        true
    }
    fn first_focus(&self) -> Option<Rc<dyn Widget>> {
        None
    }
    /// It is on its way out.
    fn closed(&self) {}
}

/// The title bar. Its caption buttons stay usable, and undimmed, while a dialog is open.
pub trait Frame: Widget {
    fn paint_caption(&self, c: &Canvas);
    fn caption_hit(&self, p: Point) -> Option<Rc<dyn Widget>>;
}

struct Timer {
    when: f64,
    owner: u32,
    run: Box<dyn FnOnce()>,
}

pub struct Ui {
    me: Weak<Ui>,
    host: Weak<dyn Host>,
    text: Rc<TextEngine>,
    size: Cell<Size>,
    scale: Cell<f32>,
    frame_height: Cell<f32>,
    dirty_layout: Cell<bool>,
    active: Cell<bool>,

    frame: RefCell<Option<Rc<dyn Frame>>>,
    /// News between title bar and view, which moves down for them.
    strip: RefCell<Option<Rc<dyn Widget>>>,
    strip_in: Cell<Fade>,
    /// How much of its room it has in the last picture, 0 to 1.
    strip_room: Cell<f32>,
    view: RefCell<Option<Rc<dyn Widget>>>,
    leaving: RefCell<Option<Rc<dyn Widget>>>,
    view_in: Cell<Fade>,
    view_out: Cell<Fade>,
    overlays: RefCell<Vec<Rc<dyn Overlay>>>,

    hover: Link,
    capture: Link,
    captured: Cell<u32>,
    focus: Link,
    focus_visible: Cell<bool>,
    /// None while the pointer is elsewhere.
    mouse: Cell<Option<Point>>,
    /// When a hand was at the mouse or the keyboard.
    last_input: Cell<f64>,

    timers: RefCell<Vec<Timer>>,
    tooltip_timer: u32,
    toast_timer: u32,
    tooltip_for: Link,
    tooltip_at: Cell<Point>,
    tooltip_in: Cell<Fade>,
    toast: RefCell<(String, Icon)>,
    toast_in: Cell<Fade>,

    /// Drawn above views and below overlays: the outline while files are dragged over the window.
    paint_above_view: RefCell<Option<Rc<dyn Fn(&Canvas)>>>,
    /// Keys no widget wanted.
    accelerator: RefCell<Option<Rc<dyn Fn(&KeyEvent) -> bool>>>,
    // For assistive technology, which listens here when there is any.
    pub on_focus: Handler,
    pub on_structure: Handler,
    pub on_message: Handler<str>,
}

const TOOLTIP_DELAY: f64 = 0.55;
const TOAST_SECONDS: f64 = 4.0;

impl Ui {
    pub fn new(host: &Weak<dyn Host>, text: Rc<TextEngine>) -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            me: me.clone(),
            host: host.clone(),
            text,
            size: Cell::new(size(1080.0, 720.0)),
            scale: Cell::new(1.0),
            frame_height: Cell::default(),
            dirty_layout: Cell::new(true),
            active: Cell::new(true),
            frame: RefCell::default(),
            strip: RefCell::default(),
            strip_in: Cell::default(),
            strip_room: Cell::default(),
            view: RefCell::default(),
            leaving: RefCell::default(),
            view_in: Cell::new(Fade::new(1.0)),
            view_out: Cell::default(),
            overlays: RefCell::default(),
            hover: Link::default(),
            capture: Link::default(),
            captured: Cell::default(),
            focus: Link::default(),
            focus_visible: Cell::default(),
            mouse: Cell::default(),
            last_input: Cell::new(f64::NEG_INFINITY),
            timers: RefCell::default(),
            tooltip_timer: next_id(),
            toast_timer: next_id(),
            tooltip_for: Link::default(),
            tooltip_at: Cell::default(),
            tooltip_in: Cell::default(),
            toast: RefCell::default(),
            toast_in: Cell::default(),
            paint_above_view: RefCell::default(),
            accelerator: RefCell::default(),
            on_focus: Handler::default(),
            on_structure: Handler::default(),
            on_message: Handler::default(),
        })
    }
    /// The window goes last.
    pub fn host(&self) -> Rc<dyn Host> {
        self.host.upgrade().expect("the window is gone")
    }
    fn tell_host(&self, f: impl FnOnce(&dyn Host)) {
        if let Some(host) = self.host.upgrade() {
            f(&*host);
        }
    }
    pub fn text(&self) -> &TextEngine {
        &self.text
    }
    pub fn now(&self) -> f64 {
        self.host.upgrade().map_or(0.0, |h| h.now())
    }

    // ---- tree

    pub fn set_frame(&self, title_bar: Rc<dyn Frame>, height: f32) {
        title_bar.attach(&self.me, None);
        *self.frame.borrow_mut() = Some(title_bar);
        self.frame_height.set(height);
        self.relayout();
    }
    pub fn frame(&self) -> Option<Rc<dyn Frame>> {
        self.frame.borrow().clone()
    }
    pub fn frame_height(&self) -> f32 {
        self.frame_height.get()
    }
    pub fn show_strip(&self, strip: Rc<dyn Widget>) {
        strip.attach(&self.me, None);
        // one that it takes the place of may have the focus, or the mouse over it
        if let Some(old) = self.strip.replace(Some(strip)) {
            self.hidden(&*old);
        }
        self.relayout();
        self.move_strip(1.0);
    }
    pub fn hide_strip(&self) {
        if let Some(strip) = self.strip() {
            self.hidden(&*strip);
            self.move_strip(0.0);
        }
    }
    fn move_strip(&self, to: f32) {
        self.strip_in.go(to, self.now(), VIEW);
        self.invalidate();
        self.on_structure.call();
    }
    /// None as soon as it is on its way out.
    pub fn strip(&self) -> Option<Rc<dyn Widget>> {
        self.strip.borrow().clone().filter(|_| self.strip_in.target() > 0.0)
    }
    /// Cross-fades, the new view rises into place.
    pub fn set_view(&self, view: Rc<dyn Widget>) {
        view.attach(&self.me, None);
        let old = self.view.replace(Some(view));
        if let Some(old) = &old {
            self.hidden(&**old);
            let now = self.now();
            self.view_out.snap(1.0);
            self.view_out.go(0.0, now, HOVER);
            self.view_in.snap(0.0);
            self.view_in.go(1.0, now, VIEW);
        }
        drop(self.leaving.replace(old));
        self.focus_visible.set(false);
        self.relayout();
        self.on_structure.call();
    }
    pub fn view(&self) -> Option<Rc<dyn Widget>> {
        self.view.borrow().clone()
    }
    pub fn open<T: Overlay>(&self, overlay: Rc<T>) -> Rc<T> {
        self.open_overlay(overlay.clone());
        overlay
    }
    fn open_overlay(&self, overlay: Rc<dyn Overlay>) {
        overlay.attach(&self.me, None);
        let (state, now) = (overlay.overlay(), self.now());
        state.focus_before.set(self.focus.get().as_ref());
        state.ring_before.set(self.focus_visible.get());
        state.fade.snap(0.0);
        state.fade.go(1.0, now, if state.kind == OverlayKind::Menu { MENU } else { VIEW });
        if let Some(captured) = self.capture.get() {
            captured.mouse_lost();
            self.release();
        }
        self.overlays.borrow_mut().push(overlay.clone());
        self.set_hover(None);
        self.dirty_layout.set(true);
        self.layout_now();
        self.focus(overlay.first_focus().as_ref(), self.focus_visible.get());
        self.invalidate();
        self.on_structure.call();
    }
    fn overlays(&self) -> Vec<Rc<dyn Overlay>> {
        self.overlays.borrow().clone()
    }
    pub fn close(&self, overlay: &dyn Widget) {
        // Anything opened on top of it goes too.
        let all = self.overlays();
        let Some(first) = all.iter().position(|o| o.is(overlay)) else { return };
        let state = all[first].overlay();
        if state.closing.get() {
            return;
        }
        let back = state.focus_before.get();
        let ring = state.ring_before.get() || self.focus_visible.get();
        for o in &all[first..] {
            o.overlay().closing.set(true);
            o.overlay().fade.go(0.0, self.now(), HOVER);
            self.hidden(&**o);
        }
        // The view may have changed while the overlay was open; only go back to something still on screen.
        let alive = |w: &Rc<dyn Widget>| {
            let within = |root: Option<Rc<dyn Widget>>| root.is_some_and(|root| w.within(&*root));
            let frame = self.frame().map(|f| f as Rc<dyn Widget>);
            w.visible()
                && w.enabled()
                && (within(self.view())
                    || within(self.strip())
                    || within(frame)
                    || all.iter().any(|o| !o.overlay().closing.get() && w.within(&**o)))
        };
        self.focus(back.filter(alive).as_ref(), ring && self.focus_visible.get());
        self.update_hover();
        self.invalidate();
        self.on_structure.call();
        all[first..].iter().for_each(|o| o.closed());
    }
    pub fn close_menus(&self) {
        let is_open = |o: &&Rc<dyn Overlay>| !o.overlay().closing() && o.overlay().kind == OverlayKind::Menu;
        if let Some(menu) = self.overlays().iter().find(is_open) {
            self.close(&**menu);
        }
    }
    /// The topmost overlay that is not closing.
    pub fn top(&self) -> Option<Rc<dyn Overlay>> {
        self.overlays().into_iter().rev().find(|o| !o.overlay().closing())
    }
    pub fn modal(&self) -> bool {
        self.top().is_some()
    }
    /// The topmost comes first, and nothing that is closing.
    fn roots(&self) -> Vec<Rc<dyn Widget>> {
        let open = self.overlays().into_iter().rev().filter(|o| !o.overlay().closing());
        let mut roots: Vec<Rc<dyn Widget>> = open.map(|o| o as Rc<dyn Widget>).collect();
        roots.extend(self.view());
        roots.extend(self.strip());
        roots.extend(self.frame().map(|f| f as Rc<dyn Widget>));
        roots
    }
    pub fn find(&self, tag: &str) -> Option<Rc<dyn Widget>> {
        self.roots().iter().find_map(|root| root.find(tag))
    }
    pub fn by_id(&self, id: u32) -> Option<Rc<dyn Widget>> {
        fn look(w: &Rc<dyn Widget>, id: u32) -> Option<Rc<dyn Widget>> {
            if w.id() == id {
                return Some(w.clone());
            }
            w.children().iter().find_map(|child| look(child, id))
        }
        self.roots().iter().find_map(|root| look(root, id))
    }
    /// Called when a widget is gone.
    pub fn forget(&self, id: u32) {
        if self.captured.get() == id {
            self.captured.set(0);
            self.tell_host(|h| h.capture_mouse(false));
        }
        self.cancel_timers(id);
    }
    /// Called when a widget stops being visible or enabled.
    pub fn hidden(&self, widget: &dyn Widget) {
        let within = |link: &Link| link.get().filter(|w| w.within(widget));
        if within(&self.hover).is_some() {
            self.set_hover(None);
        }
        if let Some(captured) = within(&self.capture) {
            captured.mouse_lost();
            self.release();
        }
        if let Some(had) = within(&self.focus) {
            self.focus.set(None);
            had.focus_changed(false);
        }
        if within(&self.tooltip_for).is_some() {
            self.tooltip_for.set(None);
        }
    }

    // ---- frame

    pub fn resize(&self, size: Size, scale: f32) {
        if (self.size.replace(size), self.scale.replace(scale)) != (size, scale) {
            self.relayout();
        }
    }
    pub fn size(&self) -> Size {
        self.size.get()
    }
    pub fn scale(&self) -> f32 {
        self.scale.get()
    }
    pub fn relayout(&self) {
        self.dirty_layout.set(true);
        self.invalidate();
    }
    pub fn invalidate(&self) {
        self.tell_host(|h| h.invalidate());
    }
    pub fn layout_now(&self) {
        if !self.dirty_layout.get() {
            return;
        }
        // A widget may show or hide others while it is being placed; settle in a few rounds.
        for _ in 0..4 {
            if !self.dirty_layout.replace(false) {
                break;
            }
            let all = rect(0.0, 0.0, self.size().w, self.size().h);
            let mut rest = all;
            let bar = rest.cut_top(self.frame_height.get(), 0.0);
            if let Some(frame) = self.frame() {
                frame.place(bar);
            }
            let strip = self.strip.borrow().clone();
            if let Some(strip) = strip {
                // it comes out from under the title bar
                let high = strip.measure(rest.w).h;
                let room = rest.cut_top(high * self.strip_room.get(), 0.0);
                strip.place(rect(room.x, room.bottom() - high, room.w, high));
            }
            let leaving = self.leaving.borrow().clone();
            for view in self.view().iter().chain(&leaving) {
                view.place(rest);
            }
            self.overlays().iter().for_each(|o| o.place(all));
        }
        self.dirty_layout.set(false);
        self.update_hover();
    }
    pub fn set_paint_above_view(&self, f: impl Fn(&Canvas) + 'static) {
        *self.paint_above_view.borrow_mut() = Some(Rc::new(f));
    }
    pub fn paint(&self, c: &Canvas) {
        let strip = c.follow(&self.strip_in);
        if self.strip_room.replace(strip) != strip {
            self.dirty_layout.set(true);
        }
        self.layout_now();
        let all = rect(0.0, 0.0, self.size().w, self.size().h);

        let leaving = self.leaving.borrow().clone();
        if let Some(leaving) = leaving {
            let out = c.follow(&self.view_out);
            if out > 0.0 {
                let _fading = c.layer(out, all);
                leaving.paint(c);
            } else {
                drop(self.leaving.take());
            }
        }
        if let Some(view) = self.view() {
            let shown = c.follow(&self.view_in);
            if shown < 1.0 {
                let _rising = c.transform(translation(0.0, (1.0 - shown) * RISE));
                let _fading = c.layer(shown, all.inset(-20.0));
                view.paint(c);
            } else {
                view.paint(c);
            }
        }
        if strip > 0.0 {
            let shown = self.strip.borrow().clone();
            let _below = c.clip(rect(0.0, self.frame_height.get(), all.w, all.h));
            let _fading = (strip < 1.0).then(|| c.layer(strip, all));
            shown.iter().for_each(|w| w.paint(c));
        } else if self.strip_in.target() == 0.0 {
            drop(self.strip.take());
        }
        let above = self.paint_above_view.borrow().clone();
        if let Some(above) = above {
            above(c);
        }
        let frame = self.frame();
        if let Some(frame) = &frame {
            frame.paint(c);
        }

        let (open, gone): (Vec<_>, Vec<_>) =
            self.overlays().into_iter().partition(|o| !o.overlay().closing() || o.overlay().fade.moving(c.now));
        if !gone.is_empty() {
            self.overlays.borrow_mut().retain(|o| !gone.iter().any(|g| g.is(&**o)));
        }
        drop(gone);
        open.iter().for_each(|o| o.paint(c));
        if let Some(frame) = frame.filter(|_| !open.is_empty()) {
            frame.paint_caption(c);
        }
        self.paint_toast(c);
        self.paint_tooltip(c);
        self.text.end_frame();
    }

    // ---- mouse

    fn hit(&self, p: Point) -> Option<Rc<dyn Widget>> {
        let frame = self.frame();
        if let Some(overlay) = self.top() {
            return frame.and_then(|f| f.caption_hit(p)).or_else(|| overlay.hit(p));
        }
        frame.and_then(|f| f.hit(p)).or_else(|| self.strip()?.hit(p)).or_else(|| self.view()?.hit(p))
    }
    fn set_hover(&self, w: Option<&Rc<dyn Widget>>) {
        let same = match (self.hover.get(), w) {
            (None, None) => true,
            (Some(a), Some(b)) => a.is(&**b),
            _ => false,
        };
        if same {
            return;
        }
        if let Some(old) = self.hover.replace(w) {
            old.mouse_leave();
        }
        if let Some(w) = w {
            w.mouse_enter();
        }
        self.arm_tooltip();
    }
    fn update_hover(&self) {
        if self.capture.get().is_none() {
            self.set_hover(self.mouse.get().and_then(|p| self.hit(p)).as_ref());
        }
    }
    /// Whether nobody has touched mouse and keyboard for so many seconds. Until then nothing may move by itself under the pointer.
    pub fn hands_rest(&self, seconds: f64) -> bool {
        self.capture.get().is_none() && self.now() - self.last_input.get() >= seconds
    }
    fn hands_move(&self) {
        self.last_input.set(self.now());
    }
    pub fn mouse_move(&self, e: &MouseEvent) {
        self.layout_now();
        if self.mouse.replace(Some(e.at)) != Some(e.at) {
            self.hands_move(); // Windows also says so when only the window has changed
        }
        if let Some(captured) = self.capture.get() {
            return captured.mouse_move(e);
        }
        self.update_hover();
        if let Some(hover) = self.hover.get() {
            hover.mouse_move(e);
        }
    }
    pub fn mouse_leave(&self) {
        self.mouse.set(None);
        if self.capture.get().is_none() {
            self.set_hover(None);
        }
    }
    pub fn mouse_down(&self, e: &MouseEvent) {
        self.hands_move();
        self.layout_now();
        self.mouse.set(Some(e.at));
        self.update_hover();
        self.tooltip_for.set(None);
        self.tooltip_in.snap(0.0);
        self.cancel_timers(self.tooltip_timer);
        if self.focus_visible.replace(false)
            && let Some(focus) = self.focus.get()
        {
            focus.focus_changed(true); // the ring goes away once the mouse is used
        }
        self.offer(self.capture.get().or_else(|| self.hit(e.at)), |w| w.mouse_down(e));
    }
    /// To a widget and those around it, until somebody takes it.
    fn offer(&self, mut to: Option<Rc<dyn Widget>>, take: impl Fn(&dyn Widget) -> bool) -> bool {
        while let Some(w) = to {
            if take(&*w) {
                return true;
            }
            to = w.parent();
        }
        false
    }
    pub fn mouse_up(&self, e: &MouseEvent) {
        self.hands_move();
        self.mouse.set(Some(e.at));
        if let Some(target) = self.capture.get().or_else(|| self.hit(e.at)) {
            target.mouse_up(e);
        }
        if e.right && self.capture.get().is_none() {
            self.offer(self.hit(e.at), |w| w.context_menu(Some(e.at)));
        }
        self.update_hover();
    }
    pub fn mouse_capture_lost(&self) {
        self.captured.set(0);
        if let Some(had) = self.capture.replace(None) {
            had.mouse_lost();
        }
        self.update_hover();
    }
    pub fn wheel(&self, e: &WheelEvent) {
        self.hands_move();
        self.layout_now();
        let mut e = *e;
        // Windows can be set to send the wheel to the active window wherever the pointer is; then the focus decides.
        if !rect(0.0, 0.0, self.size().w, self.size().h).contains(e.at)
            && let Some(focus) = self.focus.get()
        {
            e.at = focus.rect().centre();
        }
        if self.offer(self.hit(e.at), |w| w.wheel(&e)) {
            return;
        }
        // Nothing under the pointer takes the mouse there, but its container may still scroll.
        fn look(w: &dyn Widget, e: &WheelEvent) -> bool {
            w.visible() && w.rect().contains(e.at) && (w.children().iter().any(|child| look(&**child, e)) || w.wheel(e))
        }
        if let Some(root) = self.scope() {
            look(&*root, &e);
        }
    }
    pub fn cursor(&self) -> Cursor {
        let w = self.capture.get().or_else(|| self.hover.get()).filter(|w| w.enabled());
        w.map_or(Cursor::Arrow, |w| w.cursor(self.mouse.get().unwrap_or(point(-1.0, -1.0))))
    }
    pub fn capture(&self, w: &Rc<dyn Widget>) {
        if self.captured.replace(w.id()) != w.id() {
            self.capture.set(Some(w));
            self.tell_host(|h| h.capture_mouse(true));
        }
    }
    pub fn release(&self) {
        self.capture.set(None);
        if self.captured.replace(0) != 0 {
            self.tell_host(|h| h.capture_mouse(false));
        }
    }
    pub fn has_capture(&self, id: u32) -> bool {
        self.captured.get() == id
    }

    // ---- keyboard

    /// Where keyboard focus may go right now.
    fn scope(&self) -> Option<Rc<dyn Widget>> {
        self.top().map(|o| o as Rc<dyn Widget>).or_else(|| self.view())
    }
    pub fn focus(&self, w: Option<&Rc<dyn Widget>>, from_keyboard: bool) {
        let ring_changed = self.focus_visible.replace(from_keyboard) != from_keyboard;
        let old = self.focus.get();
        match (&old, w) {
            (None, None) => return,
            (Some(a), Some(b)) if a.is(&**b) => {
                if ring_changed {
                    b.focus_changed(true);
                }
                return;
            }
            _ => {}
        }
        self.focus.set(w);
        if let Some(old) = old {
            old.focus_changed(false);
        }
        if let Some(w) = w {
            w.focus_changed(true);
            if from_keyboard {
                w.reveal(w.rect());
            }
        }
        self.invalidate();
        self.focus_item_changed();
    }
    pub fn focused(&self) -> Option<Rc<dyn Widget>> {
        self.focus.get()
    }
    pub fn has_focus(&self, id: u32) -> bool {
        self.focus.get().is_some_and(|w| w.id() == id)
    }
    pub fn focus_visible(&self) -> bool {
        self.focus_visible.get()
    }
    pub fn focus_item_changed(&self) {
        self.on_focus.call();
    }
    pub fn announce(&self, text: &str) {
        self.on_message.tell(text);
    }
    pub fn tab_order(&self) -> Vec<Rc<dyn Widget>> {
        fn collect(w: &Rc<dyn Widget>, order: &mut Vec<Rc<dyn Widget>>) {
            if !w.visible() || !w.enabled() {
                return;
            }
            if w.focusable() && !w.rect().is_empty() {
                order.push(w.clone());
            }
            w.children().iter().for_each(|child| collect(child, order));
        }
        let mut order = Vec::new();
        if let Some(overlay) = self.top() {
            collect(&(overlay as Rc<dyn Widget>), &mut order);
        } else {
            self.view().iter().chain(&self.strip()).for_each(|root| collect(root, &mut order));
            self.frame().into_iter().for_each(|frame| collect(&(frame as Rc<dyn Widget>), &mut order));
        }
        order
    }
    fn move_focus(&self, backwards: bool) {
        self.layout_now();
        let order = self.tab_order();
        let n = order.len();
        if n == 0 {
            return;
        }
        let next = match order.iter().position(|w| self.focus.is(&**w)) {
            Some(i) if backwards => (i + n - 1) % n,
            Some(i) => (i + 1) % n,
            None if backwards => n - 1,
            None => 0,
        };
        self.focus(Some(&order[next]), true);
    }
    pub fn set_accelerator(&self, f: impl Fn(&KeyEvent) -> bool + 'static) {
        *self.accelerator.borrow_mut() = Some(Rc::new(f));
    }
    pub fn key_down(&self, e: &KeyEvent) -> bool {
        self.hands_move();
        self.layout_now();
        let moves = matches!(
            e.vk,
            key::UP | key::DOWN | key::LEFT | key::RIGHT | key::HOME | key::END | key::PAGE_UP | key::PAGE_DOWN
        );
        if moves
            && !e.mods.alt
            && !self.focus_visible.get()
            && let Some(focus) = self.focus.get()
        {
            self.focus_visible.set(true);
            focus.focus_changed(true);
        }
        let (root, focus, top) = (self.scope(), self.focus.get(), self.top());
        // with an overlay only what is in it
        let usable = |w: &Rc<dyn Widget>| top.is_none() || root.as_ref().is_some_and(|root| w.within(&**root));
        if self.offer(focus.filter(usable).or(root), |w| w.key_down(e)) {
            return true;
        }
        if e.vk == key::TAB && !e.mods.ctrl && !e.mods.alt {
            self.move_focus(e.mods.shift);
            return true;
        }
        if let Some(overlay) = top {
            if e.vk == key::ESCAPE && overlay.dismiss() {
                self.close(&*overlay);
            }
            return e.vk == key::ESCAPE;
        }
        let menu = e.vk == key::MENU || (e.vk == key::F10 && e.mods.shift);
        if menu && self.offer(self.focus.get(), |w| w.context_menu(None)) {
            return true;
        }
        let accelerator = self.accelerator.borrow().clone();
        accelerator.is_some_and(|f| f(e))
    }
    pub fn character(&self, c: char) {
        self.hands_move();
        self.offer(self.focus.get().or_else(|| self.scope()), |w| w.character(c));
    }
    pub fn window_active(&self, on: bool) {
        if self.active.replace(on) == on {
            return;
        }
        if !on {
            self.close_menus();
        }
        if let Some(focus) = self.focus.get() {
            focus.focus_changed(on);
        }
        self.invalidate();
    }
    pub fn active(&self) -> bool {
        self.active.get()
    }

    // ---- timers

    /// A timer goes away with its owner (see `next_id()`), for example a widget.
    pub fn after(&self, seconds: f64, owner: u32, run: impl FnOnce() + 'static) {
        self.timers.borrow_mut().push(Timer { when: self.now() + seconds, owner, run: Box::new(run) });
        self.schedule();
    }
    pub fn cancel_timers(&self, owner: u32) {
        let (kept, gone): (Vec<_>, Vec<_>) = self.timers.take().into_iter().partition(|t| t.owner != owner);
        self.timers.borrow_mut().extend(kept);
        if !gone.is_empty() {
            self.schedule();
        }
    }
    fn schedule(&self) {
        let first = self.timers.borrow().iter().fold(f64::INFINITY, |first, t| first.min(t.when));
        self.tell_host(|h| h.wake_at(first));
    }
    pub fn on_wake(&self) {
        let at = self.now() + 0.001;
        let (due, later): (Vec<_>, Vec<_>) = self.timers.take().into_iter().partition(|t| t.when <= at);
        self.timers.borrow_mut().extend(later);
        /// What is left comes soon if there is a mistake in one of them, or it would never come.
        struct Rest<'a>(&'a Ui, std::vec::IntoIter<Timer>);
        impl Drop for Rest<'_> {
            fn drop(&mut self) {
                self.0.timers.borrow_mut().extend(&mut self.1);
                self.0.schedule();
            }
        }
        let mut rest = Rest(self, due.into_iter());
        for t in rest.1.by_ref() {
            (t.run)();
        }
    }

    // ---- tooltip and toast

    /// The pointer is over something else in the same widget, which has a tooltip of its own.
    pub fn tooltip_again(&self) {
        self.arm_tooltip();
    }
    fn arm_tooltip(&self) {
        self.cancel_timers(self.tooltip_timer);
        if self.tooltip_for.replace(None).is_some() {
            self.tooltip_in.go(0.0, self.now(), HOVER);
            self.invalidate();
        }
        if self.hover.get().is_none_or(|w| w.tooltip().is_empty()) {
            return;
        }
        let show = |ui: &Ui| {
            let hover = ui.hover.get();
            if hover.is_none() || ui.capture.get().is_some() {
                return;
            }
            ui.tooltip_for.set(hover.as_ref());
            ui.tooltip_at.set(ui.mouse.get().unwrap_or_default());
            ui.tooltip_in.snap(0.0);
            ui.tooltip_in.go(1.0, ui.now(), MENU);
            ui.invalidate();
        };
        self.after(TOOLTIP_DELAY, self.tooltip_timer, when(&self.me, show));
    }
    fn paint_tooltip(&self, c: &Canvas) {
        let Some(w) = self.tooltip_for.get() else { return };
        let (shown, text) = (c.follow(&self.tooltip_in), w.tooltip());
        if shown <= 0.0 || text.is_empty() {
            return;
        }
        let style = Type::Caption.wrapped();
        let size = c.measure_in(&text, style, 320.0 * c.room());
        let (over, at, all) = (w.rect(), self.tooltip_at.get(), self.size());
        // Small controls get it centred below; big ones (rows) next to the pointer.
        let small = over.w <= 260.0 && over.h <= 60.0;
        let x = if small { over.centre().x - size.w / 2.0 - 9.0 } else { at.x + 10.0 };
        let y = if small { over.bottom() + 6.0 } else { at.y + 20.0 };
        let mut card = rect(x, y, size.w + 18.0, size.h + 11.0);
        if card.bottom() > all.h - 6.0 {
            card.y = (if small { over.y } else { at.y }) - card.h - 6.0;
        }
        card.x = card.x.clamp(6.0, (all.w - card.w - 6.0).max(6.0));
        let _fading = c.layer(shown, card.inset(-24.0));
        c.shadow(card, 6.0, 14.0, 3.0, if c.theme.dark { 0.5 } else { 0.16 });
        c.fill(card, c[if c.theme.dark { Tok::Surface3 } else { Tok::Surface1 }], 6.0);
        c.stroke(card, c[Tok::LineStrong], 6.0);
        c.text(card.inset_by(9.0, 0.0), &text, style, c[Tok::Text1]);
    }
    /// A short message at the bottom of the window that goes away by itself.
    pub fn toast(&self, text: impl Into<String>, icon: Icon) {
        let text = text.into();
        self.announce(&text);
        *self.toast.borrow_mut() = (text, icon);
        if self.toast_in.target() < 1.0 {
            self.toast_in.go(1.0, self.now(), VIEW);
        }
        self.cancel_timers(self.toast_timer);
        let hide = |ui: &Ui| {
            ui.toast_in.go(0.0, ui.now(), VIEW);
            ui.invalidate();
        };
        self.after(TOAST_SECONDS, self.toast_timer, when(&self.me, hide));
        self.invalidate();
    }
    fn paint_toast(&self, c: &Canvas) {
        let shown = c.follow(&self.toast_in);
        let (text, icon) = &*self.toast.borrow();
        if shown <= 0.0 || text.is_empty() {
            return;
        }
        let all = self.size();
        let icon_width = if icon.is_some() { 26.0 } else { 0.0 };
        let width = (c.measure(text, Type::Row).w + icon_width + 32.0).min(all.w - 48.0);
        let card = rect((all.w - width) / 2.0, all.h - 60.0 + (1.0 - shown) * RISE, width, 38.0);
        let _fading = c.layer(shown, card.inset(-30.0));
        c.shadow(card, 10.0, 20.0, 5.0, if c.theme.dark { 0.5 } else { 0.18 });
        c.fill(card, c[if c.theme.dark { Tok::Surface3 } else { Tok::Surface1 }], 10.0);
        c.stroke(card, c[Tok::LineStrong], 10.0);
        let mut inner = card.inset_by(16.0, 0.0);
        let tint = match *icon {
            Icon::Check => Tok::Good,
            Icon::Warning => Tok::Warn,
            _ => Tok::Text2,
        };
        if icon.is_some() {
            c.icon(inner.cut_left(16.0, 10.0), *icon, c[tint]);
        }
        c.text(inner, text, Type::Row, c[Tok::Text1]);
    }
}
