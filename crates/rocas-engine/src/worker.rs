//! Runs rules off the event loop.
//!
//! Two lanes: one thread for quick rules (move, copy, rename, trash) and
//! `misc.workers` threads for slow ones, so a long conversion never holds up a
//! move.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::{io, iter};

use rocas_actions::settings::{DownloadConfig, ToolsConfig};
use rocas_actions::{Context, Outcome, Placing};
use rocas_system::process::Cancel;
use rocas_system::stat::Stat;

use crate::rule::Rule;

/// A settled file and the rule that takes it.
#[derive(Debug)]
pub struct Job {
    pub path: PathBuf,
    /// The state it settled in; `None` if it was still changing.
    pub seen: Option<Stat>,
    pub rule: Arc<Rule>,
    /// The settings at the time the file settled; a reload does not change a
    /// job that is already queued.
    pub settings: Arc<Settings>,
}

/// The parts of the config that actions read.
#[derive(Debug, PartialEq)]
pub struct Settings {
    pub tools: ToolsConfig,
    pub download: DownloadConfig,
}

/// A job that ran.
#[derive(Debug)]
pub struct Finished {
    pub path: PathBuf,
    /// As in [`Job::seen`].
    pub seen: Option<Stat>,
    pub rule: Arc<Rule>,
    pub outcome: Outcome,
}

#[derive(Debug)]
pub struct Pool {
    quick: Sender<Job>,
    slow: Sender<Job>,
    threads: Vec<JoinHandle<()>>,
    cancel: Cancel,
}

impl Pool {
    /// Starts the threads. `done` is called on a worker thread after each job,
    /// `placing` with a job's path and what it reports about placing files.
    pub fn start(
        workers: usize,
        done: impl Fn(Finished) + Clone + Send + 'static,
        placing: impl Fn(&Path, Placing<'_>) + Clone + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let cancel = Cancel::default();
        let (quick, quick_jobs) = mpsc::channel();
        let (slow, slow_jobs) = mpsc::channel();
        let quick_jobs = Arc::new(Mutex::new(quick_jobs));
        let slow_jobs = Arc::new(Mutex::new(slow_jobs));
        let threads = iter::once(("quick", &quick_jobs))
            .chain(iter::repeat_n(("slow", &slow_jobs), workers.max(1)))
            .map(|(name, jobs)| {
                let (jobs, cancel) = (Arc::clone(jobs), cancel.clone());
                let (done, placing) = (done.clone(), placing.clone());
                thread::Builder::new()
                    .name(name.into())
                    .spawn(move || serve(&jobs, &cancel, &done, &placing))
            })
            .collect::<io::Result<_>>()?;
        Ok(Self { quick, slow, threads, cancel })
    }

    pub fn submit(&self, job: Job) {
        let lane = if job.rule.is_slow() { &self.slow } else { &self.quick };
        // The receiving end lives as long as the pool's threads.
        let _ = lane.send(job);
    }

    /// Stops running programs, drops queued jobs and waits for the threads.
    /// Work folders are cleaned up by then.
    pub fn stop(self) {
        self.cancel.cancel();
        drop((self.quick, self.slow));
        for thread in self.threads {
            // Only a panic makes this fail, and it has been reported already.
            let _ = thread.join();
        }
    }
}

/// Runs the jobs of one lane until the pool is stopped.
fn serve(
    jobs: &Mutex<Receiver<Job>>,
    cancel: &Cancel,
    done: &impl Fn(Finished),
    placing: &(impl Fn(&Path, Placing<'_>) + Sync),
) {
    loop {
        // A statement of its own, so the lock is free while the job runs.
        let next = jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recv();
        let Ok(job) = next else { return };
        if cancel.is_cancelled() {
            return;
        }
        let report = |step: Placing<'_>| placing(&job.path, step);
        let cx = Context {
            tools: &job.settings.tools,
            download: &job.settings.download,
            cancel,
            placing: &report,
        };
        let outcome = job.rule.run(&job.path, job.seen, &cx);
        done(Finished {
            path: job.path,
            seen: job.seen,
            rule: job.rule,
            outcome,
        });
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{Duration, Instant};

    use rocas_actions::Failure;
    use rocas_system::mover::WORK_PREFIX;

    use super::*;
    use crate::config::Config;

    const PATIENCE: Duration = Duration::from_secs(20);

    struct Temp(PathBuf);

    impl Temp {
        fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "rocas-worker-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn work_folders(&self) -> usize {
            fs::read_dir(&self.0)
                .unwrap()
                .filter(|entry| {
                    entry
                        .as_ref()
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .starts_with(WORK_PREFIX)
                })
                .count()
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn job(path: &Path, actions: &str) -> Job {
        fs::write(path, "x").unwrap();
        let toml = format!("[[rules]]\npatterns = ['*']\nactions = [{actions}]\n");
        let config: Config = forgeconf::from_str(&toml, forgeconf::FileFormat::Toml).unwrap();
        Job {
            path: path.to_path_buf(),
            seen: Some(Stat::of(path).unwrap()),
            rule: Arc::new(Rule::compile(&config.rules[0], &config).unwrap()),
            settings: Arc::new(Settings {
                tools: ToolsConfig::default(),
                download: DownloadConfig::default(),
            }),
        }
    }

    /// A rule that runs a program for half a minute in a work folder.
    fn sleeping(path: &Path) -> Job {
        let command =
            if cfg!(windows) { "['ping', '-n', '31', '127.0.0.1']" } else { "['sleep', '30']" };
        job(path, &format!("{{ run = {{ command = {command}, output = 'out' }} }}"))
    }

    fn pool() -> (Pool, Receiver<Finished>) {
        let (tx, rx) = mpsc::channel();
        let pool = Pool::start(
            1,
            move |done| {
                let _ = tx.send(done);
            },
            |_, _| {},
        )
        .unwrap();
        (pool, rx)
    }

    fn wait_for_work_folder(temp: &Temp) {
        let deadline = Instant::now() + PATIENCE;
        while temp.work_folders() == 0 {
            assert!(Instant::now() < deadline, "the slow job never started");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_slow_job_blocks_no_quick_one() {
        let temp = Temp::new();
        let (pool, done) = pool();
        pool.submit(sleeping(&temp.0.join("slow.txt")));
        wait_for_work_folder(&temp);

        let out = temp.0.join("out");
        let moved = format!("{{ move = '{}' }}", out.display());
        pool.submit(job(&temp.0.join("quick.txt"), &moved));

        let finished = done.recv_timeout(PATIENCE).unwrap();
        assert_eq!(finished.path, temp.0.join("quick.txt"));
        assert!(finished.outcome.result.is_ok(), "{:?}", finished.outcome.result);
        assert!(out.join("quick.txt").is_file());
        pool.stop();
    }

    #[test]
    fn stop_cancels_the_running_program_drops_the_queue_and_leaves_no_work_folder() {
        let temp = Temp::new();
        let (pool, done) = pool();
        pool.submit(sleeping(&temp.0.join("first.txt")));
        pool.submit(sleeping(&temp.0.join("second.txt")));
        wait_for_work_folder(&temp);

        let stopping = Instant::now();
        pool.stop();

        assert!(stopping.elapsed() < PATIENCE, "the program was not stopped");
        let finished: Vec<Finished> = done.try_iter().collect();
        assert_eq!(finished.len(), 1);
        assert_eq!(finished[0].path, temp.0.join("first.txt"));
        assert!(matches!(finished[0].outcome.result, Err(Failure::Cancelled)));
        assert_eq!(temp.work_folders(), 0);
        assert!(temp.0.join("first.txt").is_file());
        assert!(temp.0.join("second.txt").is_file());
    }
}
