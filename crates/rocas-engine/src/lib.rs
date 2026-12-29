//! What decides which file is handled, when and by which rule, and the daemon
//! that does so until it is stopped. Knows no single action and prints nothing.

#![forbid(unsafe_code)]

pub mod config;
pub mod daemon;
pub mod error;
mod history;
mod pattern;
pub mod plan;
pub mod rule;
pub mod tracker;
mod watch;
mod worker;
