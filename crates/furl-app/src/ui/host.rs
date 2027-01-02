//! Everything the app needs from the outside: a clock, frames, timers, and Windows itself. The real window implements all of
//! it; screenshots and tests implement what they need and inherit harmless defaults.
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::base::geom::Rect;
use crate::core::settings::ThemeChoice;
use crate::shell::explorer::ExplorerWish;
use crate::shell::selection::Selection;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TaskbarState {
    #[default]
    None,
    Busy,
    Normal,
    Paused,
    Error,
}

/// A drag of archive entries out of the window. Paths exist only after `extract` ran, at the moment of the drop.
pub struct DragOut {
    /// What to hand over, relative to that folder.
    pub names: Vec<String>,
    /// Returns the folder that now holds them.
    pub extract: Box<dyn FnOnce() -> Option<PathBuf>>,
}

/// What the caption buttons do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
    Minimize,
    MaximizeOrRestore,
    Close,
}

/// What this program takes of the PC.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Load {
    /// Seconds that all processors together have worked for it so far.
    pub worked: f64,
    pub processors: u32,
    /// Bytes that it has for itself.
    pub memory: u64,
    /// Bytes that the PC has.
    pub memory_total: u64,
}

/// Runs something in the thread of the window; can be called from any other.
pub type Post = Arc<dyn Fn(Box<dyn FnOnce() + Send>) + Send + Sync>;
/// For another thread, as nobody knows how long that takes.
pub type AskExplorer = Box<dyn FnOnce() -> Option<Selection> + Send>;

pub trait Host {
    // ---- frames and time

    /// Seconds, monotonic.
    fn now(&self) -> f64;
    /// Draw a frame soon.
    fn invalidate(&self);
    /// Call `Ui::on_wake()` then; infinity cancels.
    fn wake_at(&self, when: f64);
    fn post(&self) -> Post;

    // ---- input

    fn capture_mouse(&self, _on: bool) {}
    /// Where an input method should show its window.
    fn caret_at(&self, _: Rect) {}
    fn blink_seconds(&self) -> f64 {
        0.53
    }
    fn clipboard(&self) -> String {
        String::new()
    }
    /// False if another program is in the way.
    fn set_clipboard(&self, _: &str) -> bool {
        true
    }

    // ---- window

    fn set_title(&self, _: &str) {}
    fn theme_changed(&self, _dark: bool) {}
    /// `App::scale_on` says something else now.
    fn scale_changed(&self) {}
    /// What somebody has chosen in this window is meant for all of them.
    fn tell_look(&self, _: ThemeChoice, _compact: bool) {}
    fn window_command(&self, _: Command) {}
    /// No questions asked.
    fn close_window(&self) {}
    /// Flash until the window comes forward.
    fn attention(&self) {}
    fn in_foreground(&self) -> bool {
        true
    }
    /// As long as something goes on there the PC stays awake.
    fn taskbar(&self, _: TaskbarState, _progress: f64) {}
    fn load(&self) -> Load {
        Load::default()
    }

    // ---- pickers. Nothing when cancelled.

    fn pick_files(&self) -> Vec<PathBuf> {
        Vec::new()
    }
    fn pick_folders(&self) -> Vec<PathBuf> {
        Vec::new()
    }
    /// Any single one, `start`: where to look first.
    fn pick_file(&self, _title: &str, _start: &Path) -> Option<PathBuf> {
        None
    }
    fn pick_folder(&self, _title: &str, _start: &Path) -> Option<PathBuf> {
        None
    }
    fn pick_archive(&self) -> Option<PathBuf> {
        None
    }

    // ---- the disk, and Explorer

    /// With those that it lies in.
    fn make_folder(&self, _: &Path) -> std::io::Result<()>;
    fn reveal(&self, _: &Path) {}
    /// For the taskbar's jump list.
    fn document_opened(&self, _: &Path) {}
    fn open_file(&self, _: &Path) -> bool {
        false
    }
    /// The same from a window with administrator rights, which the other program doesn't get.
    fn open_file_without_rights(&self, file: &Path) -> bool {
        self.open_file(file)
    }
    /// The program of Furl Backup, if it's installed on this PC.
    fn backup_program(&self) -> Option<PathBuf> {
        None
    }
    /// In the browser.
    fn open_page(&self, _: &str) {}
    /// Everything that goes on in this program lets others go first, as long as they need the processor or the disk.
    fn run_in_background(&self, _: bool) {}
    /// Several windows of Furl know nothing of each other, except whether one is in the middle of a job.
    fn set_busy(&self, _: bool) {}
    fn others_busy(&self) -> bool {
        false
    }
    fn drag_out(&self, _: DragOut) {}
    /// Keeps the window alive and painting until `done()` says so. Only for callers that must not return earlier.
    fn run_until(&self, _done: &dyn Fn() -> bool) {}
    /// What is selected in the window of Explorer that somebody has just worked with. Only before this window is there.
    fn selection(&self) -> AskExplorer {
        Box::new(|| None)
    }
    /// What is switched on there.
    fn explorer(&self) -> ExplorerWish {
        ExplorerWish::default()
    }
    /// False when Windows or the person has refused.
    fn set_explorer(&self, _: ExplorerWish) -> bool {
        false
    }
    /// Opens this program once more with other rights, which Windows asks for. False if somebody has said no.
    fn open_as_administrator(&self, _arguments: &str) -> bool {
        false
    }
    /// Opens this program once more with the rights that its user usually has, also if this window has more.
    fn start_without_rights(&self, _arguments: &str) -> bool {
        false
    }
    /// That is for everybody who uses this PC, so Windows asks for permission.
    fn explorer_is_shared(&self) -> bool {
        false
    }
}
