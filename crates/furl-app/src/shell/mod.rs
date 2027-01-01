//! Windows around the app: its window, Explorer, drag and drop, screen readers.
pub(crate) mod accessibility;
pub(crate) mod drag_drop;
pub(crate) mod explorer;
pub(crate) mod furl_window;
pub mod notice;
pub(crate) mod old_copy;
pub(crate) mod package;
pub mod platform;
pub mod processes;
pub(crate) mod selection;
pub mod window;

/// Without a console of its own the test program would have Windows open a window for every console program that a test starts. Only the app itself has none, see `main.rs`.
#[test]
fn tests_have_a_console() {
    assert_ne!(unsafe { windows::Win32::System::Console::GetConsoleCP() }, 0);
}

/// For tests that ask Windows for something by way of COM, each in a thread of its own. When the last of them comes to its end, Windows shuts COM down. Whoever asks for something at that
/// moment is refused, and the shell ends the whole program then. So the first one keeps it until the end. The app itself has it for as long as it runs.
#[cfg(test)]
fn keep_com() {
    static KEPT: std::sync::Once = std::sync::Once::new();
    KEPT.call_once(|| _ = unsafe { windows::Win32::System::Com::CoIncrementMTAUsage() }.unwrap());
}
