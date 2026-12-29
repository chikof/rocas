//! `rocas settings`: the window to change the rules in. It is a page that
//! rocas serves to this computer only, shown by the browser that is there.
//! The process ends with its window.

mod api;
mod http;
pub mod store;

use std::io::{self, Write as _};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use rocas_engine::error::AppError;
use rocas_system::{open, paths, process};

use self::http::{Response, Server};

/// The page calls this often at least, even in the background, where browsers
/// let it run once a minute.
const SILENCE: Duration = Duration::from_mins(4);
/// How long a closed page has to come back, as it does when reloaded.
const GRACE: Duration = Duration::from_secs(3);

/// Opens the window and serves it until it is closed.
pub fn run() -> Result<(), AppError> {
    process::refresh_path();
    let server = Arc::new(Server::start(open::secret()?)?);
    let url = server.url();
    // For when no window appears: the user can open it himself.
    let _ = writeln!(io::stdout(), "Settings: {url}\nThis ends when you close the window.");
    if std::env::var_os("ROCAS_NO_BROWSER").is_none()
        // Not a hidden folder: a browser from a snap could not read it.
        && let Err(error) = open::window(&url, &paths::downloads_dir())
    {
        log::debug!("cannot open a browser: {error}");
    }

    let watch = Arc::new(Watch::new());
    let guard = Arc::clone(&watch);
    thread::spawn(move || guard.wait());
    for stream in server.listener.incoming() {
        // Out of file handles, for one: the connections that hold them time
        // out.
        let Ok(stream) = stream else {
            thread::sleep(Duration::from_millis(100));
            continue;
        };
        let (server, watch) = (Arc::clone(&server), Arc::clone(&watch));
        thread::spawn(move || {
            server.answer(&stream, |request| {
                if request.trusted {
                    watch.seen(if request.path == "/bye" { GRACE } else { SILENCE });
                }
                match (request.method.as_str(), request.path.as_str()) {
                    ("GET", "/") => Response {
                        status: 200,
                        kind: "text/html; charset=utf-8",
                        body: include_bytes!("page.html").to_vec(),
                    },
                    _ if !request.trusted => {
                        Response::error(403, "Open the settings from rocas again.")
                    },
                    _ => api::handle(request),
                }
            });
        });
    }
    Ok(())
}

/// Ends the process once nobody looks any more.
struct Watch {
    started: Instant,
    /// Milliseconds after `started`.
    until: AtomicU64,
}

impl Watch {
    fn new() -> Self {
        let watch = Self {
            started: Instant::now(),
            until: AtomicU64::new(0),
        };
        watch.seen(SILENCE);
        watch
    }

    fn seen(&self, more: Duration) {
        let until = self.started.elapsed() + more;
        self.until
            .store(u64::try_from(until.as_millis()).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    fn wait(&self) {
        loop {
            let until = Duration::from_millis(self.until.load(Ordering::Relaxed));
            match until.checked_sub(self.started.elapsed()) {
                Some(left) => thread::sleep(left.min(Duration::from_secs(1))),
                None => std::process::exit(0),
            }
        }
    }
}
