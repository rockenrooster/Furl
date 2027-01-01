//! What Furl itself has to do with its window: files that are dropped on it, Explorer, updates, and other windows of Furl.
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::rc::{Rc, Weak};
use std::time::Duration;

use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Ole::RegisterDragDrop;
use windows::core::{PCWSTR, w};

use super::drag_drop::{DropCalls, drop_target};
use super::explorer;
use super::old_copy;
use super::platform;
use super::window::{Program, Window};
use crate::EXTRACTOR;
use crate::base::geom::Size;
use crate::base::words::Language;
use crate::core::app::App;
use crate::core::job::wait_for_all;
use crate::core::settings::{Settings, ThemeChoice, WindowPlace};
use crate::core::worker::Inbox;
use crate::gfx::theme::Theme;
use crate::ui::host::Host;
use crate::ui::title_bar::TitleBar;
use crate::ui::ui::Ui;
use crate::ui::widget::{KeyEvent, Mods, key, when};
use crate::update::installer::{ENTRY, is_installed_copy};

pub const CLASS: PCWSTR = if EXTRACTOR { w!("FurlExtractorWindow") } else { w!("FurlWindow") };

impl Window {
    fn told<T: 'static>(&self, f: impl Fn(&App, T) + 'static) -> impl Fn(T) + 'static {
        self.with_app((), move |app, value| f(app, value))
    }
    fn with_app<T: 'static, R: Copy + 'static>(
        &self, otherwise: R, f: impl Fn(&Rc<App>, T) -> R + 'static,
    ) -> impl Fn(T) -> R + 'static {
        let me = self.me.clone();
        move |value| match me.upgrade().and_then(|w| w.app_if_there()) {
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
                    if let Some((window, app)) = me.upgrade().and_then(|w| Some((w.clone(), w.app_if_there()?))) {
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
        _ = unsafe { RegisterDragDrop(self.handle(), &drop_target(self.handle(), calls)) };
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
}

impl Program for App {
    const CLASS: PCWSTR = CLASS;
    const NAME: PCWSTR = w!("Furl");

    fn open(window: &Window) -> Rc<Self> {
        let o = &window.options;
        let host: Weak<dyn Host> = window.me.clone();
        let mut settings = if EXTRACTOR { Settings::default() } else { Settings::load(o.settings.as_deref()) };
        if o.test {
            settings.language = Some(Language::English); // whatever this Windows speaks
        }
        // or the entries in Explorer would lead to another program
        let is_furl = !o.test && !EXTRACTOR && !o.is_of_another;
        let old = settings.old_records.iter().any(|r| !r.is_empty());
        if is_furl && old && explorer::are_free(&settings.old_records, &platform::own_path()) {
            window.renew_explorer(&mut settings);
        }
        // For everybody the installer does that.
        if is_furl && !is_installed_copy() && explorer::renew(&mut window.software(false), &platform::own_path()) {
            explorer::notify();
        }
        if is_furl && is_installed_copy() {
            old_copy::leave_quietly(ENTRY);
        }
        App::new(&host, window.text().clone(), settings, o.settings.clone())
    }
    fn opened(self: &Rc<Self>, window: &Window) {
        if let Some(make) = window.options.updates {
            let inbox = Inbox::new(window.told(|app, ()| app.updates_changed()));
            let news = inbox.sender(window);
            _ = window.news.set(inbox);
            self.set_updates(Some(make(Box::new(move || news.send(())))));
        }
        if !EXTRACTOR {
            window.take_drops();
        }
    }
    fn ui(&self) -> &Rc<Ui> {
        &self.ui
    }
    fn title_bar(&self) -> &TitleBar {
        self.title_bar()
    }
    fn theme(&self) -> Rc<Theme> {
        self.theme()
    }
    fn system_theme(&self, dark: bool, contrast: bool) {
        self.system_theme(dark, contrast);
    }
    fn scale_on(&self, monitor: f32) -> f32 {
        self.scale_on(monitor)
    }
    fn use_look(&self, theme: ThemeChoice, compact: bool) {
        self.use_look(theme, compact);
    }

    fn place(&self) -> WindowPlace {
        self.settings.borrow().window
    }
    fn remember(&self, place: Option<WindowPlace>) {
        if let Some(place) = place {
            self.settings.borrow_mut().window = place;
        }
        self.flush_settings();
    }
    fn fixed_size(&self) -> Option<Size> {
        self.is_small().then(|| self.small_size())
    }
    fn is_opening(&self) -> bool {
        self.is_opening()
    }

    fn back(&self) {
        if !self.ui.modal()
            && let Some(view) = self.view()
            && !view.shortcut(&KeyEvent::with(key::LEFT, Mods::ALT))
        {
            self.go_back();
        }
    }
    fn forward(&self) {
        self.go_forward();
    }
    /// Another instance, started by Explorer for the next file of the same selection.
    fn take(&self, data: &COPYDATASTRUCT) -> bool {
        if EXTRACTOR || data.dwData != 1 || data.lpData.is_null() || data.cbData > 1 << 20 {
            return false;
        }
        let text = unsafe { std::slice::from_raw_parts(data.lpData.cast::<u16>(), data.cbData as usize / 2) };
        let paths = text.split(|&c| c == u16::from(b'\n')).filter(|path| !path.is_empty());
        // if it is too late for them, whoever has brought them opens a window of their own
        self.add_paths_late(paths.map(|path| OsString::from_wide(path).into()).collect())
    }
    fn working(&self) -> bool {
        self.working()
    }
    fn may_close(&self) -> bool {
        self.may_close()
    }
    /// A job must not leave behind what it has begun.
    fn end(&self) {
        self.cancel_job();
        wait_for_all(Duration::from_secs(4)); // Windows itself waits for five
    }
}
