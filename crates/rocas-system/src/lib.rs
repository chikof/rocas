//! Everything rocas asks of the operating system: moving files, the trash, the
//! console, starting at login, running programs. All unsafe code is in here.

pub mod autostart;
pub mod clock;
pub mod console;
pub mod files;
pub mod lock;
pub mod mover;
pub mod open;
pub mod paths;
pub mod process;
pub mod signals;
pub mod stat;
pub mod trash;
#[cfg(any(windows, target_os = "macos"))]
pub mod tray;
