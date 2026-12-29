//! The steps a rule can take, and running them.
//!
//! Every action implements [`Action`]; [`run()`] works through a rule's actions
//! and knows none of them. `registry.rs` is the one place that names them all,
//! so that is where a new action is added.

#![forbid(unsafe_code)]

mod action;
mod chain;
pub mod convert;
pub mod download;
pub mod extract;
pub mod files;
pub mod kind;
pub mod options;
mod registry;
pub mod run;
pub mod settings;
pub mod size;
pub mod template;
mod work;

pub use self::action::{Action, Context, Done, Failure, Item, Placing};
pub use self::chain::{Outcome, Steps, run};
pub use self::registry::{ActionConfig, example};
pub use self::work::Work;
