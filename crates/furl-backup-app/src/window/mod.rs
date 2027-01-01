//! The window of Furl Backup. It is made of the toolkit of Furl's own app and knows nothing but `model::Backend`: all that it shows comes from there, and all that people do goes there.
//! `docs/DESIGN.md` says how it looks and behaves.
mod app;
mod backups;
mod connect;
#[cfg(feature = "dev")]
mod dev;
mod edit;
mod letters;
mod others;
mod parts;
#[cfg(any(test, feature = "dev"))]
pub mod pretended;
pub mod rescue;
#[cfg(feature = "dev")]
mod rescue_dev;
mod say;
mod sheet;
mod sign_in;
mod stick;

mod silent;

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;

use furl_app::core::settings::Settings;
use furl_app::shell::window::{Options, WindowOf};

use crate::model::Backend;
use app::App;

pub type Window = WindowOf<App>;

/// For people to correct, without knowing Rust.
const CHINESE: &str = include_str!("../../languages/zh-CN.txt");

thread_local!(static BACKEND: RefCell<Option<Arc<dyn Backend>>> = const { RefCell::new(None) });
/// Still hidden.
fn create(options: Options, backend: Arc<dyn Backend>) -> Option<std::rc::Rc<Window>> {
    BACKEND.set(Some(backend)); // `App::open` takes it from there
    Window::create(options)
}

/// The one of the USB stick.
fn create_rescue(
    options: Options, helper: Arc<dyn crate::rescue::Helper>,
) -> Option<std::rc::Rc<WindowOf<rescue::RescueApp>>> {
    rescue::helped_by(helper);
    WindowOf::create(options)
}

/// "--settings FILE": those of Furl, for trying things out without touching the real ones.
pub const SETTINGS: &str = "--settings";
/// Whether this word is for the window.
#[cfg(feature = "dev")]
pub fn is_known(word: &str) -> bool {
    ["--shot", "--selftest", "--monkey", "--pretend", "--shot-stick", "--pretend-stick"].contains(&word)
}

/// Shows the window until somebody closes it, and ends the process.
pub fn open(backend: Arc<dyn Backend>) -> ! {
    let mut arguments: Vec<String> = std::env::args_os().skip(1).map(|x| x.to_string_lossy().into_owned()).collect();
    furl_app::base::words::also_speaks(CHINESE);
    furl_app::start(say::NAME, move || {
        #[cfg(feature = "dev")]
        if let Some(code) = dev::run(&arguments) {
            return code;
        }
        let at = arguments.iter().position(|x| x == SETTINGS).filter(|i| i + 1 < arguments.len());
        let settings = at.map(|i| PathBuf::from(arguments.remove(i + 1))).or_else(Settings::default_file);
        furl_app::keep_crash_log(say::NAME);
        #[cfg(feature = "dev")]
        let backend = if arguments.iter().any(|x| x == "--pretend") { dev::pretended() } else { backend };
        let Some(window) = create(Options { settings, ..Default::default() }, backend) else {
            return furl_app::could_not_open(say::NAME);
        };
        window.show_as_started();
        window.run();
        window.app().finish();
        0
    })
}

/// The window of the USB stick, over the whole screen: there is nothing else on it. The program ends when somebody has closed it.
pub fn open_rescue(helper: Arc<dyn crate::rescue::Helper>) -> ! {
    furl_app::base::words::also_speaks(CHINESE);
    furl_app::start(say::NAME, move || {
        let Some(window) = create_rescue(Options { software: true, ..Default::default() }, helper) else {
            return furl_app::could_not_open(say::NAME);
        };
        window.show(furl_app::shell::window::SW_SHOWMAXIMIZED);
        window.run();
        0
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use furl_app::base::words::texts_in;

    /// Every text has a translation, and every translation is right in form: two lines for each, and as much to fill in.
    #[test]
    fn translations() {
        let lines =
            |file: &'static str| file.lines().filter(|l| !l.is_empty() && !l.starts_with('#')).collect::<Vec<_>>();
        let (own, app) = (lines(CHINESE), lines(include_str!("../../../furl-app/languages/zh-CN.txt")));
        assert!(own.len().is_multiple_of(2) && own.len() > 300);
        for pair in own.chunks_exact(2) {
            let braces = |s: &str| s.matches('{').count();
            assert_eq!(braces(pair[0]), braces(pair[1]), "{}", pair[0]);
            assert!(!app.iter().step_by(2).any(|x| *x == pair[0]), "{}: the app has it already", pair[0]);
        }
        let known = |text: &String| own.chunks(2).chain(app.chunks(2)).any(|pair| pair[0] == text);
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/window");
        let missing: Vec<String> = texts_in(&folder).into_iter().filter(|text| !known(text)).collect();
        assert!(missing.is_empty(), "no Chinese for {missing:#?}");
    }
}
