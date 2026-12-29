//! What arrives on the event loop's channel, and the watcher and the pool that
//! send it.

use std::io;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::time::Duration;

use notify::Event;
use rocas_actions::Placing;

use crate::config::Config;
use crate::watch::FsWatcher;
use crate::worker::{Finished, Pool};

pub(super) enum Msg {
    Fs(notify::Result<Event>),
    Done(Finished),
    /// The job for the file `job` is about to put something into `folder`.
    /// Sent before it does, so it arrives before the events that causes.
    Placing {
        job: PathBuf,
        folder: PathBuf,
    },
    /// That step is done: it left `left` in place and goes on with `current`.
    Placed {
        job: PathBuf,
        left: Vec<PathBuf>,
        current: Vec<PathBuf>,
    },
    /// An update is in place; restart this program once the jobs are done.
    Restart(PathBuf),
    /// Start no more rules, or go on with the files that came meanwhile.
    Pause(bool),
    /// The config file was changed by rocas itself.
    Reload,
    Quit,
}

/// Tells a running daemon what to do, from any thread. Does nothing once the
/// daemon has ended.
#[derive(Clone)]
pub struct Control(pub(super) Sender<Msg>);

impl Control {
    /// Ends the daemon in favour of the program at `exe` once it has nothing
    /// left to do.
    pub fn restart(&self, exe: PathBuf) {
        let _ = self.0.send(Msg::Restart(exe));
    }

    /// Starts no more rules until told `false`. Files that arrive meanwhile are
    /// handled then.
    pub fn pause(&self, on: bool) {
        let _ = self.0.send(Msg::Pause(on));
    }

    /// Reads the config file again, also with `misc.reload = false`.
    pub fn reload(&self) {
        let _ = self.0.send(Msg::Reload);
    }

    /// Ends the daemon.
    pub fn quit(&self) {
        let _ = self.0.send(Msg::Quit);
    }
}

pub(super) fn new_fs(config: &Config, tx: &Sender<Msg>) -> notify::Result<FsWatcher> {
    let tx = tx.clone();
    let w = &config.watcher;
    FsWatcher::new(
        w.poll
            .then(|| Duration::from_millis(w.interval_millis)),
        move |res| {
            let _ = tx.send(Msg::Fs(res));
        },
    )
}

pub(super) fn new_pool(workers: usize, tx: &Sender<Msg>) -> io::Result<Pool> {
    let finished = tx.clone();
    let placing = tx.clone();
    Pool::start(
        workers,
        move |done| {
            let _ = finished.send(Msg::Done(done));
        },
        move |job, step| {
            let job = job.to_path_buf();
            let _ = placing.send(match step {
                Placing::Into(folder) => Msg::Placing { job, folder: folder.to_path_buf() },
                Placing::Done { left, current } => Msg::Placed {
                    job,
                    left: left.to_vec(),
                    current: current.to_vec(),
                },
            });
        },
    )
}
