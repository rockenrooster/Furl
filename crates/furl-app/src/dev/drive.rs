//! Drives a real window with messages, as Windows does it for people, and looks at it as a screen reader does.
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::*;
use windows::Win32::System::SystemServices::MK_LBUTTON;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::selftest::Report;
use crate::base::geom::*;
use crate::shell::window::{Program, WindowOf};
use crate::ui::widget::{KeyEvent, Mods, Widget, WidgetExt};

pub fn at_pixel(p: POINT) -> LPARAM {
    LPARAM(((p.y & 0xFFFF) << 16 | (p.x & 0xFFFF)) as isize)
}
pub fn rect_of_window(window: HWND) -> RECT {
    let mut r = RECT::default();
    _ = unsafe { GetWindowRect(window, &mut r) };
    r
}
pub fn cpu_seconds() -> f64 {
    let (mut created, mut ended, mut kernel, mut user) = Default::default();
    _ = unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut ended, &mut kernel, &mut user) };
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)) as f64;
    (ticks(kernel) + ticks(user)) / 1e7
}
/// For tests of a program that does not know Windows itself.
pub mod messages {
    pub use windows::Win32::Foundation::LPARAM;
    pub use windows::Win32::UI::WindowsAndMessaging::{
        SIZE_MINIMIZED, SIZE_RESTORED, WM_CLOSE, WM_SETTINGCHANGE, WM_SIZE,
    };
}
pub use windows::Win32::UI::Accessibility as kinds;

/// Posted after input, to see when that has been handled.
const MARK: u32 = WM_APP + 77;
pub struct Drive<'a, A: Program> {
    pub r: &'a Report,
    window: Rc<WindowOf<A>>,
    /// The longest time that the window was deaf, in seconds, and to which message.
    pub longest: Cell<(f64, u32)>,
    marks_sent: Cell<usize>,
    marks_seen: Cell<usize>,
    /// Windows was told that the program is over.
    pub ended: Cell<bool>,
}
impl<'a, A: Program> Drive<'a, A> {
    pub fn new(r: &'a Report, window: Rc<WindowOf<A>>) -> Self {
        let (longest, marks_sent, marks_seen, ended) = Default::default();
        Self { r, window, longest, marks_sent, marks_seen, ended }
    }
    pub fn window(&self) -> &Rc<WindowOf<A>> {
        &self.window
    }
    pub fn app(&self) -> &Rc<A> {
        self.window().app()
    }
    pub fn hwnd(&self) -> HWND {
        self.window().handle()
    }
    pub fn modal(&self) -> bool {
        self.app().ui().modal()
    }
    pub fn find(&self, tag: &str) -> Rc<dyn Widget> {
        self.app().ui().layout_now();
        self.app().ui().find(tag).unwrap_or_else(|| panic!("no widget is called {tag}"))
    }
    pub fn has(&self, tag: &str) -> bool {
        self.app().ui().find(tag).is_some()
    }
    pub fn post(&self, message: u32, w: usize, l: LPARAM) {
        _ = unsafe { PostMessageW(Some(self.hwnd()), message, WPARAM(w), l) };
    }
    pub fn send(&self, message: u32, w: usize, l: LPARAM) -> isize {
        unsafe { SendMessageW(self.hwnd(), message, Some(WPARAM(w)), Some(l)) }.0
    }
    /// Handles messages for a while, noting the longest time the window was deaf.
    pub fn pause(&self, seconds: f64) {
        self.until(seconds, || false);
    }
    pub fn until(&self, at_most: f64, done: impl Fn() -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs_f64(at_most);
        while !done() {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            let wait = (left.as_millis() as u32 + 1).min(50);
            unsafe { MsgWaitForMultipleObjectsEx(None, wait, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
            let mut m = MSG::default();
            while unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() {
                let before = Instant::now();
                unsafe {
                    _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
                let took = before.elapsed().as_secs_f64();
                if took > self.longest.get().0 {
                    self.longest.set((took, m.message));
                }
                match m.message {
                    MARK => self.marks_seen.set(m.wParam.0),
                    WM_QUIT => self.ended.set(true),
                    _ => {}
                }
                if done() {
                    return true;
                }
                if Instant::now() >= end {
                    return false; // an animation keeps the queue from ever being empty
                }
            }
        }
        true
    }
    /// Returns once everything posted so far has been handled, however busy the machine is.
    pub fn settle(&self) {
        let want = self.marks_sent.get() + 1;
        self.marks_sent.set(want);
        self.post(MARK, want, LPARAM(0));
        self.until(10.0, || self.marks_seen.get() >= want);
    }
    pub fn to_pixels(&self, p: Point) -> POINT {
        let s = self.app().ui().scale();
        POINT { x: (p.x * s).round() as i32, y: (p.y * s).round() as i32 }
    }
    pub fn pixels(&self, p: Point) -> LPARAM {
        at_pixel(self.to_pixels(p))
    }
    pub fn on_screen(&self, p: Point) -> LPARAM {
        let mut at = self.to_pixels(p);
        _ = unsafe { ClientToScreen(self.hwnd(), &mut at) };
        at_pixel(at)
    }
    pub fn click_times(&self, p: Point, times: u32) {
        let at = self.pixels(p);
        self.post(WM_MOUSEMOVE, 0, at);
        for _ in 0..times {
            self.post(WM_LBUTTONDOWN, MK_LBUTTON.0 as usize, at);
            self.post(WM_LBUTTONUP, 0, at);
        }
        self.settle();
        if times > 1 {
            // or the next click would count on
            std::thread::sleep(Duration::from_millis(unsafe { GetDoubleClickTime() }.into()));
        }
    }
    pub fn click_at(&self, p: Point) {
        self.click_times(p, 1);
    }
    pub fn click(&self, tag: &str) -> bool {
        self.app().ui().layout_now();
        match self.app().ui().find(tag).filter(|w| w.visible() && w.enabled()) {
            Some(w) => self.click_at(w.rect().centre()),
            None => return self.r.check(false, format!("there is a {tag} to click")),
        }
        true
    }
    /// Without Ctrl, Shift and Alt, whatever somebody holds at this moment who works on this PC: a new program begins with that.
    pub fn key(&self, vk: u16) {
        _ = unsafe { SetKeyboardState(&[0; 256]) };
        self.post(WM_KEYDOWN, vk.into(), LPARAM(1));
        self.post(WM_KEYUP, vk.into(), LPARAM(0xC000_0001));
        self.settle();
    }
    /// Posted messages carry no Ctrl or Alt state, so combinations go to the tree directly.
    pub fn chord(&self, vk: u16, mods: Mods) {
        self.app().ui().key_down(&KeyEvent::with(vk, mods));
        self.settle();
    }
    pub fn type_in(&self, text: &str) {
        text.encode_utf16().for_each(|c| self.post(WM_CHAR, c.into(), LPARAM(1)));
        self.settle();
    }
    /// Presses a caption button the way the mouse does: down outside the client area, up with the mouse captured.
    pub fn press_caption(&self, tag: &str, code: u32) {
        let p = self.find(tag).rect().centre();
        self.post(WM_NCMOUSEMOVE, code as usize, self.on_screen(p));
        self.post(WM_NCLBUTTONDOWN, code as usize, self.on_screen(p));
        self.post(WM_LBUTTONUP, 0, self.pixels(p));
        self.settle();
    }
    /// As if the window had come to another monitor.
    pub fn change_scale(&self, dpi: i32) {
        let at = rect_of_window(self.hwnd());
        // Windows makes no window wider than all screens together
        let wide = (1096 * dpi / 96).min(unsafe { GetSystemMetrics(SM_CXMAXTRACK) });
        let want = RECT { left: at.left, top: at.top, right: at.left + wide, bottom: at.top + 728 * dpi / 96 };
        self.send(WM_DPICHANGED, (dpi << 16 | dpi) as usize, LPARAM(&raw const want as isize));
    }
    pub fn set_size(&self, w: i32, h: i32) {
        let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
        _ = unsafe { SetWindowPos(self.hwnd(), None, 0, 0, w, h, flags) };
    }
    pub fn look(&self, with: impl FnOnce(&IUIAutomation, &IUIAutomationElement) + Send + 'static) -> bool {
        let window = self.hwnd().0 as isize;
        let client = std::thread::spawn(move || unsafe {
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                return;
            }
            let automation: windows::core::Result<IUIAutomation> =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER);
            if let Ok(automation) = automation
                && let Ok(element) = automation.ElementFromHandle(HWND(window as _))
            {
                with(&automation, &element);
            }
            CoUninitialize();
        });
        self.until(30.0, || client.is_finished())
    }
    pub fn everything(&self) -> Vec<Seen> {
        let all: std::sync::Arc<std::sync::Mutex<Vec<Seen>>> = Default::default();
        let out = all.clone();
        self.look(move |automation, element| unsafe {
            let read = || -> windows::core::Result<Vec<Seen>> {
                let found = element.FindAll(TreeScope_Descendants, &automation.CreateTrueCondition()?)?;
                (0..found.Length()?)
                    .map(|i| {
                        let e = found.GetElement(i)?;
                        Ok(Seen {
                            name: String::from_utf16_lossy(&e.CurrentName()?),
                            help: String::from_utf16_lossy(&e.CurrentHelpText()?),
                            kind: e.CurrentControlType()?,
                            enabled: e.CurrentIsEnabled()?.as_bool(),
                            focused: e.CurrentHasKeyboardFocus()?.as_bool(),
                            rect: e.CurrentBoundingRectangle()?,
                        })
                    })
                    .collect()
            };
            *out.lock().unwrap() = read().unwrap_or_default();
        });
        std::mem::take(&mut *all.lock().unwrap())
    }
    /// Finds an element and does something with it. Whether that worked.
    pub fn with_element(
        &self, property: UIA_PROPERTY_ID, value: &str,
        act: impl FnOnce(&IUIAutomationElement) -> windows::core::Result<()> + Send + 'static,
    ) -> bool {
        let (done, value) = (std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)), value.to_string());
        let tell = done.clone();
        self.look(move |automation, element| unsafe {
            let try_it = || -> windows::core::Result<()> {
                let condition = automation.CreatePropertyCondition(property, &VARIANT::from(value.as_str()))?;
                act(&element.FindFirst(TreeScope_Descendants, &condition)?)
            };
            let done = try_it();
            if let Err(e) = &done {
                super::say(&format!("        {value}: {e}"));
            }
            tell.store(done.is_ok(), std::sync::atomic::Ordering::Release);
        });
        done.load(std::sync::atomic::Ordering::Acquire)
    }
}

#[derive(Clone, Debug)]
pub struct Seen {
    pub name: String,
    pub help: String,
    pub kind: UIA_CONTROLTYPE_ID,
    pub enabled: bool,
    pub focused: bool,
    pub rect: RECT,
}
