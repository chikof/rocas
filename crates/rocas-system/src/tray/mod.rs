//! The icon next to the clock and its menu, on Windows and macOS.

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod os;
#[cfg(windows)]
#[path = "windows.rs"]
mod os;

pub use self::os::*;

/// One line of the menu.
pub enum Item {
    /// Only text.
    Label(String),
    /// The first one is what a click on the icon does, on Windows.
    Button {
        id: u16,
        text: String,
    },
    Check {
        id: u16,
        text: String,
        on: bool,
    },
    Menu {
        text: String,
        items: Vec<Self>,
    },
    Line,
}

/// What the icon shows and does. Everything is called on the icon's thread.
pub trait Tray: Send {
    /// Shown when the mouse rests on the icon.
    fn tip(&self) -> String;
    /// Whether to show that rocas does nothing for now.
    fn paused(&self) -> bool;
    /// The menu, asked for each time it opens.
    fn menu(&mut self) -> Vec<Item>;
    /// A line was chosen. The error is shown to the user.
    fn click(&mut self, id: u16) -> Result<(), String>;
    /// The user, another rocas or the end of the session wants rocas to stop.
    fn quit(&mut self);
}
