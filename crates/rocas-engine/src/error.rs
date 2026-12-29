//! The errors that end the program.

use std::{fmt, io};

/// An error `main` prints before it exits.
#[derive(Debug)]
pub enum AppError {
    Io(io::Error),
    Watcher(notify::Error),
    /// Already worded for the user.
    Message(String),
    /// Another daemon holds the lock. Worded for the user.
    AlreadyRunning(String),
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Watcher(error) => write!(f, "cannot watch for changes: {error}"),
            Self::Message(text) | Self::AlreadyRunning(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for AppError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Watcher(error) => Some(error),
            Self::Message(_) | Self::AlreadyRunning(_) => None,
        }
    }
}

impl From<io::Error> for AppError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<notify::Error> for AppError {
    fn from(error: notify::Error) -> Self {
        Self::Watcher(error)
    }
}

impl From<String> for AppError {
    fn from(text: String) -> Self {
        Self::Message(text)
    }
}
