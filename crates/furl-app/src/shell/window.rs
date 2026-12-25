//! The one real window: custom frame, input, frames on demand, and everything `Host` promises.
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{RegisterDragDrop, RevokeDragDrop};
use windows::Win32::UI::Accessibility::UiaRootObjectId;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::Ime::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::Touch::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

use super::accessibility::Accessibility;
use super::drag_drop::{DropCalls, drop_target, run_drag};
use super::explorer::{self, ExplorerWish, Software};
use super::old_copy;
use super::platform;
use crate::EXTRACTOR;
use crate::base::geom::*;
use crate::core::app::App;
use crate::core::settings::Settings;
use crate::core::worker::Inbox;
use crate::gfx::canvas::Canvas;
use crate::gfx::device::{Gfx, WindowSurface, render_offscreen};
use crate::gfx::text::{TextEngine, Type};
use crate::gfx::theme::Tok;
use crate::ui::anim::enable_motion;
use crate::ui::controls::{DRAG_LABEL_HEIGHT, DRAG_LABEL_ROOM, draw_drag_label};
use crate::ui::host::{Command, DragOut, Host, Post, TaskbarState};
use crate::ui::widget::{Cursor, KeyEvent, Mods, MouseEvent, Role, WheelEvent, key, when, when_told};
use crate::update::Updates;
use crate::update::installer::{ENTRY, is_installed_copy};
use crate::update::updates::Changed;
use crate::views::title_bar::CaptionPart;

const POSTED: u32 = WM_APP + 1;
/// The small window may need another size.
const FIT: u32 = WM_APP + 2;
const WAKE_TIMER: usize = 1;
const LEAST: Size = Size { w: 760.0, h: 520.0 };
const DEFAULT: Size = Size { w: 1080.0, h: 720.0 };
/// Along the top edge, where the client area reaches the border.
const RESIZE_BAND: f32 = 6.0;
/// Where tests put their windows.
const AWAY: i32 = -20000;
pub const CLASS: PCWSTR = if EXTRACTOR { w!("FurlExtractorWindow") } else { w!("FurlWindow") };

fn border(dpi: u32) -> i32 {
    unsafe { GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) }
}
fn current_mods() -> Mods {
    let down = |vk: VIRTUAL_KEY| unsafe { GetKeyState(vk.0.into()) } < 0;
    Mods { ctrl: down(VK_CONTROL), shift: down(VK_SHIFT), alt: down(VK_MENU) }
}
fn monitor_info(monitor: HMONITOR) -> MONITORINFO {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    _ = unsafe { GetMonitorInfoW(monitor, &mut info) };
    info
}
fn width(r: &RECT) -> i32 {
    r.right - r.left
}
fn height(r: &RECT) -> i32 {
    r.bottom - r.top
}
fn low(l: LPARAM) -> i32 {
    i32::from(l.0 as i16)
}
fn high(l: LPARAM) -> i32 {
    i32::from((l.0 >> 16) as i16)
}
/// All windows of Furl on this desktop, but for one.
fn others(but: HWND) -> impl Iterator<Item = HWND> {
    let next = |after: Option<HWND>| unsafe { FindWindowExW(None, after, CLASS, None) }.ok();
    std::iter::successors(next(None), move |&w| next(Some(w))).filter(move |&w| w != but)
}

/// Makes what looks for new versions of Furl.
pub type MakeUpdates = fn(Changed) -> Rc<dyn Updates>;
#[derive(Clone, Default)]
pub struct Options {
    /// Draw with WARP.
    pub software: bool,
    /// Off screen, never activated, no taskbar button.
    pub test: bool,
    /// Tests: even when transparency effects are off.
    pub force_mica: bool,
    pub settings: Option<PathBuf>,
    /// Another key of the registry than "Software", for trying things out.
    pub below: Option<String>,
    /// Without it nobody looks for new versions: tests stay off the network.
    pub updates: Option<MakeUpdates>,
}

type Work = Box<dyn FnOnce() + Send>;
/// Where other threads leave what they want to have done here.
#[derive(Default)]
struct Mailbox {
    window: AtomicIsize,
    work: Mutex<VecDeque<Work>>,
}
impl Mailbox {
    fn queue(&self) -> std::sync::MutexGuard<'_, VecDeque<Work>> {
        self.work.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn post(&self, work: Work) {
        self.queue().push_back(work);
        let window = self.window.load(Ordering::Acquire);
        if window != 0 {
            _ = unsafe { PostMessageW(Some(HWND(window as _)), POSTED, WPARAM(0), LPARAM(0)) };
        }
    }
}

/// What the last clicks were, to tell double clicks.
#[derive(Clone, Copy, Default)]
struct Clicks {
    count: u32,
    time: u32,
    at: (i32, i32),
}

pub struct Window {
    me: Weak<Window>,
    options: Options,
    hwnd: Cell<HWND>,
    gfx: Gfx,
    text: Rc<TextEngine>,
    surface: RefCell<WindowSurface>,
    app: OnceCell<Rc<App>>,
    started: Instant,
    scale: Cell<f32>,
    refresh_rate: Cell<u32>,
    mica: Cell<bool>,
    painting: Cell<bool>,
    sizing: Cell<bool>,
    /// The mouse, inside and on the frame.
    tracking: Cell<bool>,
    tracking_frame: Cell<bool>,
    clicks: Cell<Clicks>,
    failures: Cell<u32>,
    wake: Cell<Option<f64>>,
    caret: Cell<Rect>,
    pan: Cell<POINT>,
    /// The first half of a character that comes in two.
    half: Cell<u16>,
    /// Of a small window, in pixels.
    fixed: Cell<Option<SIZE>>,
    mailbox: Arc<Mailbox>,
    taskbar: RefCell<Option<ITaskbarList3>>,
    accessibility: RefCell<Option<Rc<Accessibility>>>,
    news: OnceCell<Inbox<()>>,
    // to look at
    files_arrived: Cell<u32>,
    frames: Cell<u64>,
    last_frame: Cell<f64>,
}

impl Window {
    /// Still hidden: give the app something to show first. None when Windows does not play along.
    pub fn create(options: Options) -> Option<Rc<Self>> {
        let (gfx, text) = (Gfx::new(options.software).ok()?, Rc::new(TextEngine::new().ok()?));
        let window = Rc::new_cyclic(|me| Self {
            me: me.clone(),
            options,
            hwnd: Cell::default(),
            gfx,
            text,
            surface: RefCell::default(),
            app: OnceCell::new(),
            started: Instant::now(),
            scale: Cell::new(1.0),
            refresh_rate: Cell::new(60),
            mica: Cell::default(),
            painting: Cell::default(),
            sizing: Cell::default(),
            tracking: Cell::default(),
            tracking_frame: Cell::default(),
            clicks: Cell::default(),
            failures: Cell::default(),
            wake: Cell::default(),
            caret: Cell::default(),
            pan: Cell::default(),
            half: Cell::default(),
            fixed: Cell::default(),
            mailbox: Arc::default(),
            taskbar: RefCell::default(),
            accessibility: RefCell::default(),
            news: OnceCell::new(),
            files_arrived: Cell::default(),
            frames: Cell::default(),
            last_frame: Cell::default(),
        });
        window.open_hidden().then_some(window)
    }
    fn open_hidden(&self) -> bool {
        let o = &self.options;
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
            let icon = |size| LoadIconMetric(Some(instance), PCWSTR(1 as _), size).unwrap_or_default();
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(procedure),
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: CLASS,
                hIcon: icon(LIM_LARGE),
                hIconSm: icon(LIM_SMALL),
                ..Default::default()
            };
            RegisterClassExW(&class);
            let mut extra = WS_EX_NOREDIRECTIONBITMAP;
            if o.test {
                extra |= WS_EX_NOACTIVATE | if o.force_mica { WINDOW_EX_STYLE(0) } else { WS_EX_TOOLWINDOW };
            }
            let (x, y) = if o.test { (AWAY, AWAY) } else { (CW_USEDEFAULT, 0) };
            let me = Some((self as *const Self).cast());
            let made = CreateWindowExW(
                extra,
                CLASS,
                w!("Furl"),
                WS_OVERLAPPEDWINDOW,
                x,
                y,
                DEFAULT.w as i32,
                DEFAULT.h as i32,
                None,
                None,
                Some(instance),
                me,
            );
            if made.is_err() {
                return false;
            }
        }
        self.read_scale();
        let host: Weak<dyn Host> = self.me.clone();
        let mut settings = if EXTRACTOR { Settings::default() } else { Settings::load(o.settings.as_deref()) };
        let old = settings.old_records.iter().any(|r| !r.is_empty());
        if !o.test && !EXTRACTOR && old && explorer::are_free(&settings.old_records, &platform::own_path()) {
            self.renew_explorer(&mut settings);
        }
        // For everybody the installer does that.
        if !o.test
            && !EXTRACTOR
            && !is_installed_copy()
            && explorer::renew(&mut self.software(false), &platform::own_path())
        {
            explorer::notify();
        }
        if !o.test && !EXTRACTOR && is_installed_copy() {
            old_copy::leave_quietly(ENTRY);
        }
        let app = App::new(&host, self.text.clone(), settings, o.settings.clone());
        _ = self.app.set(app.clone());
        self.read_system_settings();
        self.apply_backdrop();
        if let Some(make) = o.updates {
            let inbox = Inbox::new(self.told(|app, ()| app.updates_changed()));
            let news = inbox.sender(self);
            _ = self.news.set(inbox);
            app.set_updates(Some(make(Box::new(move || news.send(())))));
        }

        if !EXTRACTOR {
            self.take_drops();
        }

        app.ui.on_structure.set(when(&self.me, |w: &Self| {
            if w.fixed.get().is_some() {
                _ = unsafe { PostMessageW(Some(w.hwnd.get()), FIT, WPARAM(0), LPARAM(0)) };
            }
            w.listener(|a| a.view_changed());
        }));
        app.ui.on_focus.set(when(&self.me, |w: &Self| w.listener(|a| a.focus_moved())));
        app.ui.on_message.set_with(when_told(&self.me, |w: &Self, text: &str| w.listener(|a| a.announce(text))));
        true
    }
    fn told<T: 'static>(&self, f: impl Fn(&App, T) + 'static) -> impl Fn(T) + 'static {
        self.with_app((), move |app, value| f(app, value))
    }
    fn with_app<T: 'static, R: Copy + 'static>(
        &self, otherwise: R, f: impl Fn(&Rc<App>, T) -> R + 'static,
    ) -> impl Fn(T) -> R + 'static {
        let me = self.me.clone();
        move |value| match me.upgrade().and_then(|w| w.app.get().cloned()) {
            Some(app) => f(&app, value),
            None => otherwise,
        }
    }
    fn take_drops(&self) {
        let calls = DropCalls {
            enter: Box::new(self.with_app(true, |app, files| app.drag_over(files))),
            over: {
                let me = self.me.clone();
                Box::new(move |at| {
                    if let Some((window, app)) = me.upgrade().and_then(|w| Some((w.clone(), w.app.get()?.clone()))) {
                        app.drag_move(window.screen_to_dips(at));
                    }
                })
            },
            leave: Box::new(when(&self.me, |w: &Self| w.app().drag_leave())),
            // The source waits until the drop returns; do the work after that.
            drop: Box::new(self.with_app((), move |app, files| {
                let me = Rc::downgrade(app);
                app.ui.after(0.0, app.drop_timer(), move || {
                    if let Some(app) = me.upgrade() {
                        app.drop_files(files);
                    }
                });
            })),
        };
        _ = unsafe { RegisterDragDrop(self.hwnd.get(), &drop_target(self.hwnd.get(), calls)) };
    }
    /// Whoever reads the screen, if there is somebody.
    fn listener(&self, f: impl FnOnce(&Accessibility)) {
        let listener = self.accessibility.borrow().clone();
        if let Some(listener) = listener {
            f(&listener);
        }
    }
    fn software(&self, of_everybody: bool) -> Software {
        let all = if of_everybody { Software::of_everybody() } else { Software::of_user() };
        all.below(self.options.below.as_deref())
    }
    /// Versions up to 1.1 have written to the registry in another way, and only for the user.
    fn renew_explorer(&self, settings: &mut Settings) {
        let mut store = self.software(false);
        let wish = explorer::take_over(&mut store, &mut settings.old_records);
        // For everybody the installer has done that.
        if !is_installed_copy() {
            explorer::apply(&mut store, wish, &platform::own_path());
        }
        explorer::notify();
        if let Some(file) = &self.options.settings {
            settings.save(file);
        }
    }

    pub fn app(&self) -> &Rc<App> {
        self.app.get().expect("the app is there as long as the window")
    }
    pub fn handle(&self) -> HWND {
        self.hwnd.get()
    }
    pub fn gfx(&self) -> &Gfx {
        &self.gfx
    }
    /// Messages from other instances.
    pub fn files_arrived(&self) -> u32 {
        self.files_arrived.get()
    }
    pub fn frames(&self) -> u64 {
        self.frames.get()
    }
    /// Seconds.
    pub fn last_frame(&self) -> f64 {
        self.last_frame.get()
    }
    /// As if the driver had crashed.
    pub fn lose_device(&self) {
        self.forget_device();
        self.invalidate();
    }
    fn forget_device(&self) {
        self.surface.borrow_mut().reset();
        self.gfx.drop_device();
    }

    // ---- the loop

    pub fn run(&self) {
        self.run_until(&|| false);
    }
    /// Handles what is queued, without waiting.
    pub fn pump(&self) {
        let mut m = MSG::default();
        // A running animation always has the next frame waiting, so do not hope for an empty queue.
        for _ in 0..50 {
            unsafe {
                if !PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    return;
                }
                if m.message == WM_QUIT {
                    return PostQuitMessage(m.wParam.0 as i32);
                }
                _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }

    // ---- place on screen

    fn read_scale(&self) {
        self.scale.set(unsafe { GetDpiForWindow(self.hwnd.get()) } as f32 / 96.0);
    }
    fn px(&self, dips: f32) -> i32 {
        (dips * self.scale.get()).round() as i32
    }
    /// Of the window around that much content.
    fn outer(&self, inner: Size) -> SIZE {
        let border = border(unsafe { GetDpiForWindow(self.hwnd.get()) });
        SIZE { cx: self.px(inner.w) + 2 * border, cy: self.px(inner.h) + border }
    }
    fn move_to(&self, r: &RECT) {
        let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED;
        _ = unsafe { SetWindowPos(self.hwnd.get(), None, r.left, r.top, width(r), height(r), flags) };
    }
    /// Where it was last time, or in the middle.
    pub fn show(&self, mut how: SHOW_WINDOW_CMD) {
        let (hwnd, app) = (self.hwnd.get(), self.app());
        let saved = app.settings.borrow().window;
        let small = app.is_small();
        if small {
            unsafe {
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE) & !(WS_MAXIMIZEBOX.0 as isize);
                SetWindowLongPtrW(hwnd, GWL_STYLE, style);
            }
            self.fixed.set(Some(self.outer(app.small_size())));
        }
        let centred = |monitor: HMONITOR, size: SIZE| {
            let work = monitor_info(monitor).rcWork;
            let (w, h) = (size.cx.min(width(&work)), size.cy.min(height(&work)));
            let (left, top) = (work.left + (width(&work) - w) / 2, work.top + (height(&work) - h) / 2);
            RECT { left, top, right: left + w, bottom: top + h }
        };
        let mut want = if self.options.test {
            RECT {
                left: AWAY,
                top: AWAY,
                right: AWAY + self.fixed.get().map_or(self.px(DEFAULT.w), |s| s.cx),
                bottom: AWAY + self.fixed.get().map_or(self.px(DEFAULT.h), |s| s.cy),
            }
        } else if let Some(size) = self.fixed.get() {
            // Where the mouse is, which has just started this from a menu.
            let mut mouse = POINT::default();
            _ = unsafe { GetCursorPos(&mut mouse) };
            centred(unsafe { MonitorFromPoint(mouse, MONITOR_DEFAULTTONEAREST) }, size)
        } else if saved.w > 0 {
            RECT { left: saved.x, top: saved.y, right: saved.x + saved.w, bottom: saved.y + saved.h }
        } else {
            // Centred on the monitor Windows picked for us.
            centred(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }, self.outer(DEFAULT))
        };
        if !self.options.test {
            // The monitor may be gone or smaller by now: keep the title bar where a mouse can reach it.
            let work = monitor_info(unsafe { MonitorFromRect(&want, MONITOR_DEFAULTTONEAREST) }).rcWork;
            let (w, h) = (width(&want), height(&want));
            let grip = self.px(200.0);
            let mut left = want.left.max(work.left - w + grip).min(work.right - grip);
            let mut top = want.top.min(work.bottom - self.px(120.0)).max(work.top);
            // Not exactly on top of another window of ours.
            for other in others(hwnd) {
                let mut r = RECT::default();
                let there = unsafe { IsWindowVisible(other).as_bool() && GetWindowRect(other, &mut r).is_ok() };
                if there && (r.left - left).abs() < 8 && (r.top - top).abs() < 8 {
                    left += self.px(28.0);
                    top += self.px(28.0);
                }
            }
            want = RECT { left, top, right: left + w, bottom: top + h };
        }
        // Twice: when the first move crosses to a monitor with another scale, Windows resizes the window on the way.
        for _ in 0..2 {
            self.move_to(&want);
        }
        self.read_scale();
        if small {
            self.fit();
        }
        app.ui.resize(self.client_dips(), self.scale.get());
        self.read_refresh_rate();
        if self.options.test {
            how = SW_SHOWNOACTIVATE;
        } else {
            if !small && saved.maximized && matches!(how, SW_SHOWNORMAL | SW_SHOWDEFAULT) {
                how = SW_SHOWMAXIMIZED;
            }
            // Have a first frame ready before the window appears.
            if how != SW_SHOWMAXIMIZED {
                self.render();
            }
        }
        _ = unsafe { ShowWindow(hwnd, how) };
    }
    /// Makes a small window as large as it has to be, around the same middle.
    fn fit(&self) {
        let (Some(now), Some(app)) = (self.fixed.get(), self.app.get()) else { return };
        let size = self.outer(app.small_size());
        if size == now {
            return;
        }
        self.fixed.set(Some(size));
        let (mut r, hwnd) = (RECT::default(), self.hwnd.get());
        if unsafe { GetWindowRect(hwnd, &mut r) }.is_err() {
            return;
        }
        let mut left = r.left + (width(&r) - size.cx) / 2;
        let mut top = r.top + (height(&r) - size.cy) / 2;
        if !self.options.test {
            let work = monitor_info(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }).rcWork;
            left = left.min(work.right - size.cx).max(work.left);
            top = top.min(work.bottom - size.cy).max(work.top);
        }
        self.move_to(&RECT { left, top, right: left + size.cx, bottom: top + size.cy });
    }
    fn save_place(&self) {
        let (hwnd, app) = (self.hwnd.get(), self.app());
        let mut place = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        if self.options.test {
            return;
        }
        if self.fixed.get().is_none() && unsafe { GetWindowPlacement(hwnd, &mut place) }.is_ok() {
            // rcNormalPosition is relative to the work area; the difference matters with a taskbar on the left or top.
            let monitor = monitor_info(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) });
            let r = &place.rcNormalPosition;
            let mut settings = app.settings.borrow_mut();
            settings.window.x = r.left + monitor.rcWork.left - monitor.rcMonitor.left;
            settings.window.y = r.top + monitor.rcWork.top - monitor.rcMonitor.top;
            settings.window.w = width(r);
            settings.window.h = height(r);
            settings.window.maximized = unsafe { IsZoomed(hwnd) }.as_bool();
        }
        app.flush_settings();
    }

    // ---- frames

    fn client(&self) -> (u32, u32) {
        let mut r = RECT::default();
        _ = unsafe { GetClientRect(self.hwnd.get(), &mut r) };
        (r.right.max(0) as u32, r.bottom.max(0) as u32)
    }
    fn client_dips(&self) -> Size {
        let ((w, h), scale) = (self.client(), self.scale.get());
        size(w as f32 / scale, h as f32 / scale)
    }
    fn render(&self) {
        let (hwnd, client) = (self.hwnd.get(), self.client());
        let hidden = client.0 == 0 || client.1 == 0 || unsafe { IsIconic(hwnd) }.as_bool();
        if self.painting.get() || hidden || self.app.get().is_none() {
            return;
        }
        /// Also after a mistake somewhere in a widget: or nothing would ever be drawn again.
        struct Painted<'a>(&'a Cell<bool>);
        impl Drop for Painted<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        self.painting.set(true);
        let painted = Painted(&self.painting);
        let drawn = self.draw(client);
        drop(painted);
        if drawn.is_ok() {
            self.failures.set(0);
            return;
        }
        // Usually the device is gone (driver update, crash, another graphics card). Start over; if that keeps failing, wait
        // for the next reason to draw instead of spinning.
        self.forget_device();
        self.failures.set(self.failures.get() + 1);
        if self.failures.get() < 5 {
            self.invalidate();
        }
    }
    fn draw(&self, client: (u32, u32)) -> Result<()> {
        let (app, scale) = (self.app(), self.scale.get());
        let target = self.surface.borrow_mut().prepare(&self.gfx, self.hwnd.get(), client.0, client.1)?;
        if !self.sizing.get() {
            self.surface.borrow().wait();
        }
        let (started, theme) = (self.now(), app.theme());
        let canvas = Canvas::new(&self.gfx, &self.text, &theme, scale, started)?;
        let dc = canvas.dc();
        let drawn = unsafe {
            dc.SetTarget(&target);
            dc.SetDpi(96.0 * scale, 96.0 * scale);
            dc.BeginDraw();
            dc.SetTransform(&crate::gfx::canvas::translation(0.0, 0.0));
            // Over Mica the background colour is only a tint.
            dc.Clear(Some(&canvas[Tok::Bg].alpha(if self.mica.get() { 0.78 } else { 1.0 }).d2d()));
            app.ui.paint(&canvas);
            dc.EndDraw(None, None)
        };
        self.last_frame.set(self.now() - started);
        // While a job runs every core is wanted elsewhere: half the rate of a fast monitor is smooth enough.
        let interval = match () {
            _ if self.sizing.get() => 0,
            _ if app.working() && self.refresh_rate.get() >= 110 => 2,
            _ => 1,
        };
        let shown = self.surface.borrow().present(&self.gfx, interval);
        self.frames.set(self.frames.get() + 1);
        if canvas.frame_wanted() {
            self.invalidate();
        }
        drawn.and(shown)
    }
    fn attribute<T>(&self, which: DWMWINDOWATTRIBUTE, value: &T) -> Result<()> {
        unsafe { DwmSetWindowAttribute(self.hwnd.get(), which, (value as *const T).cast(), size_of::<T>() as u32) }
    }
    fn apply_backdrop(&self) {
        self.theme_changed(self.app().theme().dark);
        // Mica needs Windows 11 22H2, transparency effects, and no high contrast theme. Otherwise the plain colour.
        let possible = platform::uses_transparency() && !platform::uses_high_contrast();
        let wanted = self.options.force_mica || possible;
        let kind = if wanted { DWMSBT_MAINWINDOW } else { DWMSBT_NONE };
        self.mica.set(self.attribute(DWMWA_SYSTEMBACKDROP_TYPE, &kind).is_ok() && wanted);
        // One pixel keeps the shadow and the border line. Extending the frame further is not needed for Mica, which lies
        // behind the whole window anyway, and would bring up Windows' own caption buttons under ours.
        let margins = MARGINS { cyTopHeight: 1, ..Default::default() };
        _ = unsafe { DwmExtendFrameIntoClientArea(self.hwnd.get(), &margins) };
        self.invalidate();
    }
    fn read_refresh_rate(&self) {
        let size = size_of::<MONITORINFOEXW>() as u32;
        let mut monitor = MONITORINFOEXW::default();
        monitor.monitorInfo.cbSize = size;
        let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
        unsafe {
            let of_window = MonitorFromWindow(self.hwnd.get(), MONITOR_DEFAULTTONEAREST);
            let known = GetMonitorInfoW(of_window, (&raw mut monitor).cast()).as_bool()
                && EnumDisplaySettingsW(PCWSTR(monitor.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode).as_bool();
            if known {
                self.refresh_rate.set(mode.dmDisplayFrequency.max(30));
            }
        }
    }
    fn read_system_settings(&self) {
        enable_motion(platform::uses_animations());
        self.app().system_theme(platform::uses_dark(), platform::uses_high_contrast());
    }

    // ---- messages

    /// None: Windows does what it always does.
    fn message(&self, message: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        const DONE: Option<LRESULT> = Some(LRESULT(0));
        const YES: Option<LRESULT> = Some(LRESULT(1));
        let hwnd = self.hwnd.get();
        let app = self.app.get();
        if let Some(done) = self.frame_message(message, w, l).or_else(|| self.input_message(message, w, l)) {
            return Some(done);
        }
        match message {
            WM_PAINT => {
                _ = unsafe { ValidateRect(Some(hwnd), None) };
                self.render();
                // While something moves there is always one more frame to draw, and Windows only hands out timers when there
                // is nothing else to do.
                if self.wake.get().is_some_and(|at| at <= self.now()) {
                    self.wake_up();
                }
                DONE
            }
            WM_ERASEBKGND => YES,
            WM_SIZE => {
                if let Some(app) = app.filter(|_| w.0 as u32 != SIZE_MINIMIZED) {
                    app.title_bar().set_maximized(w.0 as u32 == SIZE_MAXIMIZED);
                    app.ui.resize(self.client_dips(), self.scale.get());
                    self.render(); // in step with the frame, not a message later
                }
                DONE
            }
            WM_ENTERSIZEMOVE => {
                self.sizing.set(true);
                DONE
            }
            WM_EXITSIZEMOVE => {
                self.sizing.set(false);
                self.read_refresh_rate();
                self.invalidate();
                DONE
            }
            WM_DPICHANGED => {
                self.scale.set((w.0 & 0xFFFF) as f32 / 96.0);
                let mut r = unsafe { *(l.0 as *const RECT) };
                if let Some(app) = app {
                    if self.fixed.get().is_some() {
                        let size = self.outer(app.small_size());
                        self.fixed.set(Some(size));
                        r.right = r.left + size.cx;
                        r.bottom = r.top + size.cy;
                    }
                    self.move_to(&r);
                    app.ui.resize(self.client_dips(), self.scale.get());
                }
                self.invalidate();
                DONE
            }
            WM_ACTIVATE => {
                if let Some(app) = app {
                    app.ui.window_active((w.0 & 0xFFFF) as u32 != WA_INACTIVE);
                }
                None // Windows gives us the keyboard in its default handling
            }
            WM_SETTINGCHANGE | WM_THEMECHANGED | WM_SYSCOLORCHANGE => {
                if app.is_some() {
                    self.read_system_settings();
                    self.apply_backdrop();
                }
                DONE
            }
            WM_DISPLAYCHANGE => {
                self.read_refresh_rate();
                self.invalidate();
                DONE
            }
            WM_TIMER if w.0 == WAKE_TIMER => {
                self.wake_up();
                DONE
            }
            POSTED => {
                // Only what is there now: work posted by this work comes with a message of its own.
                let work = std::mem::take(&mut *self.mailbox.queue());
                work.into_iter().for_each(|f| f());
                DONE
            }
            FIT => {
                self.fit();
                DONE
            }
            WM_COPYDATA => {
                // Another instance, started by Explorer for the next file of the same selection.
                if EXTRACTOR || l.0 == 0 {
                    return DONE;
                }
                let collecting = unsafe {
                    !GetPropW(hwnd, w!("FurlCollecting")).is_invalid()
                        || !GetPropW(hwnd, w!("FurlCollectingHere")).is_invalid()
                };
                if !collecting {
                    return DONE;
                }
                let data = unsafe { (l.0 as *const COPYDATASTRUCT).read_unaligned() };
                if data.dwData != 1
                    || data.lpData.is_null()
                    || data.cbData > 1 << 20
                    || data.cbData % 2 != 0
                {
                    return DONE;
                }
                let count = data.cbData as usize / 2;
                let mut text = vec![0u16; count];
                unsafe {
                    std::ptr::copy_nonoverlapping(data.lpData.cast::<u8>(), text.as_mut_ptr().cast::<u8>(), data.cbData as usize);
                }
                let paths = text.split(|&c| c == u16::from(b'\n')).filter(|path| !path.is_empty());
                if !app?.add_paths_late(paths.map(|path| OsString::from_wide(path).into()).collect()) {
                    return DONE; // whoever has brought them opens a window of their own
                }
                self.files_arrived.set(self.files_arrived.get() + 1);
                YES
            }
            WM_GETOBJECT if l.0 as i32 == UiaRootObjectId => {
                let ui = &app?.ui;
                // Somebody is listening: from now on they are told what happens.
                let made = || Accessibility::new(hwnd, ui);
                let listener = self.accessibility.borrow_mut().get_or_insert_with(made).clone();
                Some(listener.root(w, l))
            }
            WM_CLOSE => {
                if app.is_none_or(|app| app.may_close()) {
                    self.close_window();
                }
                DONE
            }
            // Windows itself may end. An installer that wants to replace the program has to wait for the job.
            WM_QUERYENDSESSION => {
                let wait = l.0 as u32 & ENDSESSION_CLOSEAPP != 0 && app.is_some_and(|app| app.working());
                Some(LRESULT((!wait).into()))
            }
            WM_ENDSESSION => {
                match app {
                    Some(_) if w.0 == 0 => {}
                    Some(_) if l.0 as u32 & ENDSESSION_CLOSEAPP != 0 => self.close_window(), // saves as well
                    Some(_) => self.save_place(),
                    None => {}
                }
                DONE
            }
            WM_DESTROY => {
                _ = unsafe { RevokeDragDrop(hwnd) };
                let listener = self.accessibility.take();
                if let Some(listener) = listener {
                    listener.disconnect();
                }
                self.surface.borrow_mut().reset();
                self.mailbox.window.store(0, Ordering::Release);
                unsafe { PostQuitMessage(0) };
                DONE
            }
            WM_NCDESTROY => {
                // The very last message.
                self.hwnd.set(HWND::default());
                unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
                Some(unsafe { DefWindowProcW(hwnd, message, w, l) })
            }
            _ => None,
        }
    }

    fn wake_up(&self) {
        _ = unsafe { KillTimer(Some(self.hwnd.get()), WAKE_TIMER) };
        self.wake.set(None);
        if let Some(app) = self.app.get() {
            app.ui.on_wake();
        }
    }

    // ---- the frame: our own title bar, everything else the way Windows does it

    fn hit_test(&self, l: LPARAM) -> LRESULT {
        // The invisible borders left, right and below are still Windows' own.
        let hwnd = self.hwnd.get();
        let standard = unsafe { DefWindowProcW(hwnd, WM_NCHITTEST, WPARAM(0), l) };
        let hit = |code: u32| LRESULT(code as isize);
        let is_fixed = self.fixed.get().is_some();
        if standard != hit(HTCLIENT) {
            let edge = standard.0 as u32;
            return if is_fixed && (HTLEFT..=HTBOTTOMRIGHT).contains(&edge) { hit(HTBORDER) } else { standard };
        }
        let (p, size) = (self.screen_to_dips(POINT { x: low(l), y: high(l) }), self.client_dips());
        if !is_fixed && p.y < RESIZE_BAND && !unsafe { IsZoomed(hwnd) }.as_bool() {
            return hit(if p.x < 12.0 {
                HTTOPLEFT
            } else if p.x > size.w - 12.0 {
                HTTOPRIGHT
            } else {
                HTTOP
            });
        }
        hit(match self.app.get().map_or(CaptionPart::None, |app| app.title_bar().part_at(p)) {
            CaptionPart::Caption => HTCAPTION,
            CaptionPart::Icon => HTSYSMENU,
            CaptionPart::Minimize => HTMINBUTTON,
            CaptionPart::Maximize => HTMAXBUTTON, // this is what brings up the snap layouts
            CaptionPart::Close => HTCLOSE,
            CaptionPart::None => HTCLIENT,
        })
    }
    fn system_menu(&self, at: POINT) {
        let hwnd = self.hwnd.get();
        unsafe {
            let menu = GetSystemMenu(hwnd, false);
            if menu.is_invalid() {
                return;
            }
            let zoomed = IsZoomed(hwnd).as_bool();
            let free = !zoomed && self.fixed.get().is_none();
            for (id, on) in
                [(SC_RESTORE, zoomed), (SC_MOVE, !zoomed), (SC_SIZE, free), (SC_MAXIMIZE, free), (SC_MINIMIZE, true)]
            {
                _ = EnableMenuItem(menu, id, MF_BYCOMMAND | if on { MF_ENABLED } else { MF_GRAYED });
            }
            _ = SetMenuDefaultItem(menu, if zoomed { SC_RESTORE } else { SC_MAXIMIZE }, 0);
            let how = TPM_RETURNCMD | TPM_RIGHTBUTTON;
            let command = TrackPopupMenu(menu, how, at.x, at.y, None, hwnd, None).0;
            if command != 0 {
                _ = PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(command as usize), LPARAM(0));
            }
        }
    }
    fn frame_message(&self, message: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        const DONE: Option<LRESULT> = Some(LRESULT(0));
        let (hwnd, part) = (self.hwnd.get(), w.0 as u32);
        let on_button = matches!(part, HTMINBUTTON | HTMAXBUTTON | HTCLOSE);
        let mouse = || MouseEvent {
            at: self.screen_to_dips(POINT { x: low(l), y: high(l) }),
            mods: current_mods(),
            ..Default::default()
        };
        match message {
            WM_NCCALCSIZE if w.0 != 0 => {
                let r = unsafe { &mut (*(l.0 as *mut NCCALCSIZE_PARAMS)).rgrc[0] };
                let top = r.top;
                let result = unsafe { DefWindowProcW(hwnd, message, w, l) };
                if result.0 != 0 {
                    return Some(result);
                }
                r.top = top;
                if unsafe { IsZoomed(hwnd) }.as_bool() {
                    // A maximised window hangs over the screen by its border.
                    r.top += border(unsafe { GetDpiForWindow(hwnd) });
                    // Leave one pixel so that an auto-hiding taskbar can still be called up.
                    let screen = monitor_info(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }).rcMonitor;
                    let hides = |edge| {
                        let size = size_of::<APPBARDATA>() as u32;
                        let mut bar = APPBARDATA { cbSize: size, uEdge: edge, rc: screen, ..Default::default() };
                        unsafe { SHAppBarMessage(ABM_GETAUTOHIDEBAREX, &mut bar) != 0 }
                    };
                    r.bottom -= i32::from(hides(ABE_BOTTOM));
                    r.top += i32::from(hides(ABE_TOP));
                    r.left += i32::from(hides(ABE_LEFT));
                    r.right -= i32::from(hides(ABE_RIGHT));
                }
                DONE
            }
            WM_NCHITTEST => Some(self.hit_test(l)),
            WM_GETMINMAXINFO => {
                let info = unsafe { &mut *(l.0 as *mut MINMAXINFO) };
                if let Some(SIZE { cx, cy }) = self.fixed.get() {
                    info.ptMinTrackSize = POINT { x: cx, y: cy };
                    info.ptMaxTrackSize = info.ptMinTrackSize;
                } else {
                    let dpi = if hwnd.is_invalid() { 96 } else { unsafe { GetDpiForWindow(hwnd) } };
                    let px = |v: f32| (v * dpi as f32 / 96.0).round() as i32;
                    info.ptMinTrackSize = POINT { x: px(LEAST.w) + 2 * border(dpi), y: px(LEAST.h) + border(dpi) };
                }
                DONE
            }
            WM_NCMOUSEMOVE => {
                let ui = &self.app.get()?.ui;
                if !self.tracking_frame.get() {
                    self.tracking_frame.set(self.track(TME_LEAVE | TME_NONCLIENT));
                }
                ui.mouse_move(&mouse());
                None
            }
            WM_NCMOUSELEAVE => {
                self.tracking_frame.set(false);
                if let Some(app) = self.app.get().filter(|_| !self.tracking.get()) {
                    app.ui.mouse_leave();
                }
                None
            }
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK => {
                let ui = &self.app.get()?.ui;
                if on_button {
                    ui.mouse_down(&mouse());
                    return DONE;
                }
                ui.close_menus();
                None
            }
            WM_NCLBUTTONUP if on_button => DONE,
            WM_NCRBUTTONUP if matches!(part, HTCAPTION | HTSYSMENU) => {
                self.system_menu(POINT { x: low(l), y: high(l) });
                DONE
            }
            // Tapping Alt would put the window into menu mode, with no menu to show for it.
            WM_SYSCOMMAND if w.0 as u32 & 0xFFF0 == SC_KEYMENU && l.0 == 0 => DONE,
            _ => None,
        }
    }
    fn track(&self, what: TRACKMOUSEEVENT_FLAGS) -> bool {
        let size = size_of::<TRACKMOUSEEVENT>() as u32;
        let mut track = TRACKMOUSEEVENT { cbSize: size, dwFlags: what, hwndTrack: self.hwnd.get(), dwHoverTime: 0 };
        unsafe { TrackMouseEvent(&mut track) }.is_ok()
    }

    // ---- input

    fn screen_to_dips(&self, mut p: POINT) -> Point {
        _ = unsafe { ScreenToClient(self.hwnd.get(), &mut p) };
        point(p.x as f32 / self.scale.get(), p.y as f32 / self.scale.get())
    }
    fn input_message(&self, message: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        const DONE: Option<LRESULT> = Some(LRESULT(0));
        let app = self.app.get()?;
        let (ui, hwnd) = (&app.ui, self.hwnd.get());
        let mouse = |right| MouseEvent {
            at: point(low(l) as f32 / self.scale.get(), high(l) as f32 / self.scale.get()),
            mods: current_mods(),
            clicks: 1,
            right,
        };
        match message {
            WM_MOUSEMOVE => {
                if !self.tracking.get() {
                    self.tracking.set(self.track(TME_LEAVE));
                }
                ui.mouse_move(&mouse(false));
                DONE
            }
            WM_MOUSELEAVE => {
                self.tracking.set(false);
                ui.mouse_leave();
                DONE
            }
            WM_LBUTTONDOWN => {
                let (before, time, at) = (self.clicks.get(), unsafe { GetMessageTime() } as u32, (low(l), high(l)));
                let near = |a: i32, b: i32, size| (a - b).abs() <= unsafe { GetSystemMetrics(size) } / 2;
                let again = time.wrapping_sub(before.time) <= unsafe { GetDoubleClickTime() }
                    && near(at.0, before.at.0, SM_CXDOUBLECLK)
                    && near(at.1, before.at.1, SM_CYDOUBLECLK);
                let count = if again { before.count + 1 } else { 1 };
                self.clicks.set(Clicks { count, time, at });
                ui.mouse_down(&MouseEvent { clicks: count, ..mouse(false) });
                DONE
            }
            WM_LBUTTONUP => {
                ui.mouse_up(&mouse(false));
                DONE
            }
            WM_RBUTTONDOWN => {
                ui.mouse_down(&mouse(true));
                DONE
            }
            WM_RBUTTONUP => {
                ui.mouse_up(&mouse(true));
                DONE
            }
            WM_XBUTTONUP => {
                if (w.0 >> 16) as u16 != XBUTTON1 {
                    app.go_forward();
                } else if !ui.modal()
                    && let Some(view) = app.view()
                    && !view.shortcut(&KeyEvent::with(key::LEFT, Mods::ALT))
                {
                    app.go_back();
                }
                Some(LRESULT(1))
            }
            WM_CAPTURECHANGED => {
                if l.0 != hwnd.0 as isize {
                    ui.mouse_capture_lost();
                }
                DONE
            }
            WM_MOUSEWHEEL => {
                let delta = i32::from((w.0 >> 16) as i16);
                let mut lines = 3u32;
                let to = Some((&raw mut lines).cast());
                _ = unsafe { SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, to, Default::default()) };
                let step = if lines == u32::MAX { ui.size().h * 0.8 } else { lines as f32 * 32.0 };
                ui.wheel(&WheelEvent {
                    at: self.screen_to_dips(POINT { x: low(l), y: high(l) }),
                    dy: -delta as f32 / WHEEL_DELTA as f32 * step,
                    precise: delta % WHEEL_DELTA as i32 != 0,
                });
                DONE
            }
            WM_GESTURE => {
                let handle = HGESTUREINFO(l.0 as _);
                let mut info = GESTUREINFO { cbSize: size_of::<GESTUREINFO>() as u32, ..Default::default() };
                if unsafe { GetGestureInfo(handle, &mut info) }.is_err() || info.dwID != GID_PAN.0 {
                    return None;
                }
                let at = POINT { x: info.ptsLocation.x.into(), y: info.ptsLocation.y.into() };
                let before = self.pan.replace(at);
                if info.dwFlags & GF_BEGIN == 0 {
                    let dy = (before.y - at.y) as f32 / self.scale.get();
                    ui.wheel(&WheelEvent { at: self.screen_to_dips(at), dy, precise: true });
                }
                _ = unsafe { CloseGestureInfoHandle(handle) };
                DONE
            }
            WM_SETCURSOR if l.0 as u32 & 0xFFFF == HTCLIENT => {
                let shape = match ui.cursor() {
                    Cursor::Hand => IDC_HAND,
                    Cursor::Text => IDC_IBEAM,
                    Cursor::SizeWe => IDC_SIZEWE,
                    Cursor::Arrow => IDC_ARROW,
                };
                unsafe { SetCursor(LoadCursorW(None, shape).ok()) };
                Some(LRESULT(1))
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if w.0 as u16 == VK_PROCESSKEY.0 {
                    return None;
                }
                let typing = ui.focused().is_some_and(|w| w.role() == Role::Edit);
                let e = KeyEvent { vk: w.0 as u16, mods: current_mods(), repeat: l.0 & (1 << 30) != 0 };
                let used = ui.key_down(&e);
                if used && !typing {
                    // The key did something already; the character it also produces must not end up in a text field that has
                    // just received the focus.
                    let mut character = MSG::default();
                    _ = unsafe { PeekMessageW(&mut character, Some(hwnd), WM_CHAR, WM_CHAR, PM_REMOVE) };
                }
                if used || message == WM_KEYDOWN { DONE } else { None }
            }
            WM_CHAR => {
                let unit = w.0 as u16;
                let half = self.half.replace(if (0xD800..0xDC00).contains(&unit) { unit } else { 0 });
                let units = if half != 0 { &[half, unit][..] } else { &[unit] };
                if let Some(Ok(c)) = char::decode_utf16(units.iter().copied()).next() {
                    ui.character(c);
                }
                DONE
            }
            // no beep for Alt+arrow
            WM_SYSCHAR => (w.0 as u16 != VK_SPACE.0).then_some(LRESULT(0)),
            WM_IME_STARTCOMPOSITION => {
                unsafe {
                    let context = ImmGetContext(hwnd);
                    if !context.is_invalid() {
                        let caret = self.caret.get();
                        let at = POINT { x: self.px(caret.x), y: self.px(caret.y) };
                        let form = COMPOSITIONFORM { dwStyle: CFS_POINT, ptCurrentPos: at, ..Default::default() };
                        _ = ImmSetCompositionWindow(context, &form);
                        let mut font = LOGFONTW { lfHeight: -self.px(13.0), ..Default::default() };
                        font.lfFaceName.iter_mut().zip("Segoe UI".encode_utf16()).for_each(|(to, c)| *to = c);
                        _ = ImmSetCompositionFontW(context, &font);
                        _ = ImmReleaseContext(hwnd, context);
                    }
                }
                None
            }
            _ => None,
        }
    }

    // ---- other windows of Furl

    /// Tests have a mark of their own, so that the user's windows do not matter to them.
    fn busy_mark(&self) -> PCWSTR {
        if self.options.test { w!("FurlTestIsBusy") } else { w!("FurlIsBusy") }
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let otherwise = || unsafe { DefWindowProcW(hwnd, message, w, l) };
    let window = unsafe {
        if message == WM_NCCREATE {
            let window = (*(l.0 as *const CREATESTRUCTW)).lpCreateParams.cast::<Window>();
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, window as isize);
            let window = &*window;
            window.hwnd.set(hwnd);
            window.mailbox.window.store(hwnd.0 as isize, Ordering::Release);
        }
        (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Window).as_ref()
    };
    // stays alive until the message is dealt with
    let Some(window) = window.and_then(|w| w.me.upgrade()) else { return otherwise() };
    // Something went wrong in the middle of it: drop this message rather than the program.
    let answer = catch_unwind(AssertUnwindSafe(|| window.message(message, w, l)));
    answer.unwrap_or(None).unwrap_or_else(otherwise)
}
impl Drop for Window {
    fn drop(&mut self) {
        let hwnd = self.hwnd.take();
        if !hwnd.is_invalid() {
            unsafe {
                _ = RevokeDragDrop(hwnd);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                _ = DestroyWindow(hwnd);
            }
        }
    }
}

impl Host for Window {
    fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }
    fn invalidate(&self) {
        let hwnd = self.hwnd.get();
        if !hwnd.is_invalid() {
            _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
        }
    }
    fn wake_at(&self, at: f64) {
        let hwnd = self.hwnd.get();
        let at = Some(at).filter(|at| at.is_finite());
        if hwnd.is_invalid() || self.wake.replace(at) == at {
            return;
        }
        unsafe {
            if let Some(at) = at {
                let ms = ((at - self.now()) * 1000.0 + 1.0).clamp(10.0, 1e8);
                SetTimer(Some(hwnd), WAKE_TIMER, ms as u32, None);
            } else {
                _ = KillTimer(Some(hwnd), WAKE_TIMER);
            }
        }
    }
    fn post(&self) -> Post {
        let mailbox = self.mailbox.clone();
        Arc::new(move |work| mailbox.post(work))
    }

    fn capture_mouse(&self, on: bool) {
        unsafe {
            if on {
                SetCapture(self.hwnd.get());
            } else if GetCapture() == self.hwnd.get() {
                _ = ReleaseCapture();
            }
        }
    }
    fn caret_at(&self, r: Rect) {
        self.caret.set(r);
    }
    fn blink_seconds(&self) -> f64 {
        let ms = unsafe { GetCaretBlinkTime() };
        if ms == u32::MAX || ms == 0 { 1e6 } else { f64::from(ms) / 1000.0 }
    }
    fn clipboard(&self) -> String {
        platform::clipboard_text(self.hwnd.get())
    }
    fn set_clipboard(&self, text: &str) {
        platform::set_clipboard_text(self.hwnd.get(), text);
    }

    fn set_title(&self, title: &str) {
        _ = unsafe { SetWindowTextW(self.hwnd.get(), &HSTRING::from(title)) };
    }
    fn theme_changed(&self, dark: bool) {
        _ = self.attribute(DWMWA_USE_IMMERSIVE_DARK_MODE, &BOOL::from(dark));
    }
    fn window_command(&self, command: Command) {
        // The way the system menu does it, so that sounds, animations and hooks all work as usual.
        let hwnd = self.hwnd.get();
        let code = match command {
            Command::Close => SC_CLOSE,
            Command::Minimize => SC_MINIMIZE,
            Command::MaximizeOrRestore if unsafe { IsZoomed(hwnd) }.as_bool() => SC_RESTORE,
            Command::MaximizeOrRestore => SC_MAXIMIZE,
        };
        _ = unsafe { PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(code as usize), LPARAM(0)) };
    }
    fn close_window(&self) {
        let hwnd = self.hwnd.get();
        if !hwnd.is_invalid() {
            self.save_place();
            _ = unsafe { DestroyWindow(hwnd) };
        }
    }
    fn attention(&self) {
        let info = FLASHWINFO {
            cbSize: size_of::<FLASHWINFO>() as u32,
            hwnd: self.hwnd.get(),
            dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
            uCount: 3,
            dwTimeout: 0,
        };
        _ = unsafe { FlashWindowEx(&info) };
    }
    fn in_foreground(&self) -> bool {
        unsafe { GetForegroundWindow() == self.hwnd.get() }
    }
    fn taskbar(&self, state: TaskbarState, value: f64) {
        let mut taskbar = self.taskbar.borrow_mut();
        if self.options.test || (taskbar.is_none() && state == TaskbarState::None) {
            return;
        }
        unsafe {
            if taskbar.is_none() {
                let made: Result<ITaskbarList3> = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER);
                *taskbar = made.and_then(|t| t.HrInit().map(|()| t)).ok();
            }
            let Some(taskbar) = &*taskbar else { return };
            let flags = match state {
                TaskbarState::None => TBPF_NOPROGRESS,
                TaskbarState::Busy => TBPF_INDETERMINATE,
                TaskbarState::Normal => TBPF_NORMAL,
                TaskbarState::Paused => TBPF_PAUSED,
                TaskbarState::Error => TBPF_ERROR,
            };
            _ = taskbar.SetProgressState(self.hwnd.get(), flags);
            if !matches!(state, TaskbarState::None | TaskbarState::Busy) {
                _ = taskbar.SetProgressValue(self.hwnd.get(), (value.clamp(0.0, 1.0) * 1000.0) as u64, 1000);
            }
        }
    }

    fn pick_files(&self) -> Vec<PathBuf> {
        if EXTRACTOR { Vec::new() } else { platform::pick_files(self.hwnd.get()) }
    }
    fn pick_folders(&self) -> Vec<PathBuf> {
        if EXTRACTOR { Vec::new() } else { platform::pick_folders(self.hwnd.get()) }
    }
    fn pick_file(&self, title: &str, start: &Path) -> Option<PathBuf> {
        if EXTRACTOR { None } else { platform::pick_file(self.hwnd.get(), title, start) }
    }
    fn pick_folder(&self, title: &str, start: &Path) -> Option<PathBuf> {
        platform::pick_folder(self.hwnd.get(), title, start)
    }
    fn pick_archive(&self) -> Option<PathBuf> {
        if EXTRACTOR { None } else { platform::pick_archive(self.hwnd.get()) }
    }

    fn make_folder(&self, folder: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(folder)
    }
    fn reveal(&self, path: &Path) {
        platform::reveal_in_explorer(self.hwnd.get(), path);
    }
    fn document_opened(&self, path: &Path) {
        if !self.options.test && !EXTRACTOR && path.exists() {
            let name = HSTRING::from(path);
            unsafe { SHAddToRecentDocs(SHARD_PATHW.0 as u32, Some(name.as_ptr().cast())) };
        }
    }
    fn open_file(&self, path: &Path) -> bool {
        platform::open_with_windows(self.hwnd.get(), path)
    }
    fn open_page(&self, page: &str) {
        if !self.options.test && !EXTRACTOR {
            platform::open_page(self.hwnd.get(), page);
        }
    }
    /// A mark on the window, which is gone when the program is, whatever ends it.
    fn set_busy(&self, on: bool) {
        let (hwnd, mark) = (self.hwnd.get(), self.busy_mark());
        unsafe {
            if on {
                _ = SetPropW(hwnd, mark, Some(HANDLE(1 as _)));
            } else {
                _ = RemovePropW(hwnd, mark);
            }
        }
    }
    fn others_busy(&self) -> bool {
        others(self.hwnd.get()).any(|other| !unsafe { GetPropW(other, self.busy_mark()) }.0.is_null())
    }
    fn drag_out(&self, drag: DragOut) {
        if EXTRACTOR {
            return;
        }
        // A small label under the pointer: what is being dragged.
        let text = match &drag.names[..] {
            [name] => name.rsplit('/').next().unwrap_or(name).to_string(),
            names => format!("{} items", names.len()),
        };
        let wide = self.text.measure(&text, Type::RowStrong).w.min(260.0) + DRAG_LABEL_ROOM;
        let (w, h, scale) = (self.px(wide) as u32, self.px(DRAG_LABEL_HEIGHT) as u32, self.scale.get());
        let theme = self.app().theme();
        let picture = render_offscreen(&self.gfx, w, h, 96.0 * scale, || {
            if let Ok(c) = Canvas::new(&self.gfx, &self.text, &theme, scale, self.now()) {
                unsafe { c.dc().Clear(Some(&Default::default())) };
                draw_drag_label(&c, rect(0.0, 0.0, wide, DRAG_LABEL_HEIGHT), &text);
            }
        });
        run_drag(drag, picture.ok().as_ref(), POINT { x: self.px(14.0), y: self.px(18.0) });
        self.app().ui.mouse_capture_lost();
    }
    fn run_until(&self, done: &dyn Fn() -> bool) {
        let mut m = MSG::default();
        while !self.hwnd.get().is_invalid() && !done() {
            unsafe {
                if GetMessageW(&mut m, None, 0, 0).0 <= 0 {
                    return PostQuitMessage(m.wParam.0 as i32);
                }
                _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }

    fn explorer(&self) -> ExplorerWish {
        if self.options.test || EXTRACTOR {
            return ExplorerWish::default();
        }
        explorer::state(&self.software(self.explorer_is_shared()), &platform::own_path())
    }
    fn set_explorer(&self, wish: ExplorerWish) -> bool {
        if self.options.test || EXTRACTOR {
            return false;
        }
        if self.explorer_is_shared() {
            let mut args = format!("--register {}", quote_arg(&wish.text()));
            if let Some(key) = &self.options.below {
                args.push_str(" --below ");
                args.push_str(&quote_arg(key));
            }
            return platform::run_as_administrator(self.hwnd.get(), &args);
        }
        let done = explorer::apply(&mut self.software(false), wish, &platform::own_path());
        explorer::notify();
        done
    }
    fn explorer_is_shared(&self) -> bool {
        !self.options.test && is_installed_copy()
    }
}

/// Escapes a single argument according to Windows `CommandLineToArgvW` rules.
fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| matches!(c, ' ' | '\t' | '\n' | '\u{0b}' | '"')) {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..backslashes * 2 + 1 {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    for _ in 0..backslashes * 2 {
        out.push('\\');
    }
    out.push('"');
    out
}

#[cfg(test)]
mod quote_arg_tests {
    use super::quote_arg;

    #[test]
    fn escapes_spaces_quotes_and_trailing_backslashes() {
        assert_eq!(quote_arg("plain"), "plain");
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg("a b"), "\"a b\"");
        assert_eq!(quote_arg(r#"a\"b\"#), r#""a\\\"b\\""#);
    }
}
