//! The commands that run once and exit: `get`, `apply` and `check`.

mod apply;
mod check;
mod get;

use std::io;

use rocas_system::process::Cancel;
use rocas_system::signals;

pub use self::apply::apply;
pub use self::check::check;
pub use self::get::get;

/// A [`Cancel`] that Ctrl+C sets, so that running programs are stopped and
/// work folders removed.
fn cancel_on_quit() -> io::Result<Cancel> {
    let cancel = Cancel::default();
    let handle = cancel.clone();
    signals::on_quit(move || handle.cancel())?;
    Ok(cancel)
}
