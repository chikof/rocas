#![deny(unsafe_code)]

mod banner;
mod cli;
mod commands;
mod logger;
mod settings;
mod setup;
#[cfg(any(windows, target_os = "macos"))]
mod tray;
mod update;

use std::io::{self, Write};
use std::path::{self, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};

use rocas_engine::config::{self, Config, MiscConfig};
use rocas_engine::daemon;
use rocas_engine::error::AppError;
use rocas_engine::plan::Plan;
use rocas_system::{autostart, console, paths, process};

use crate::cli::{Args, Command};
use crate::logger::Logger;

fn main() -> ExitCode {
    console::enable_colors();
    let (result, code) = match cli::parse(std::env::args_os().collect()) {
        Ok(args) => (run(args), ExitCode::FAILURE),
        Err(error) => (Err(AppError::Message(error)), ExitCode::from(2)),
    };
    result.unwrap_or_else(|error| {
        // `eprintln!` would panic on a closed stderr.
        let _ = writeln!(io::stderr(), "rocas: {error}");
        code
    })
}

fn run(args: Args) -> Result<ExitCode, AppError> {
    let config_file = args
        .config
        .clone()
        .or_else(|| {
            std::env::var_os("ROCAS_CONFIG")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        })
        // The folder of a bare file name would be empty.
        .map(|file| path::absolute(&file).unwrap_or(file));
    if let Some(file) = &config_file {
        paths::set_config_file(file.clone());
    }
    if args.version {
        writeln!(io::stdout(), "rocas {}", env!("CARGO_PKG_VERSION"))?;
        return Ok(ExitCode::SUCCESS);
    }
    // These need no valid config.
    match args.command {
        Some(Command::Settings) => return settings::run().map(|()| ExitCode::SUCCESS),
        Some(Command::Autostart { on: true }) => {
            return Ok(autostart::enable().map(|()| ExitCode::SUCCESS)?);
        },
        Some(Command::Autostart { on: false }) => {
            return Ok(autostart::disable().map(|()| ExitCode::SUCCESS)?);
        },
        _ => {},
    }
    if let setup::Flow::Exit = setup::dispatch(&args)? {
        return Ok(ExitCode::SUCCESS);
    }

    // The logger is set up from the config, so what its first load warns about
    // is kept until then.
    let early = Arc::new(Mutex::new(Some(Vec::new())));
    let keep = Arc::clone(&early);
    let loader = config::loader(args.rest).on_warning(move |warning| {
        match keep
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            Some(kept) => kept.push(warning.to_string()),
            None => log::warn!("{warning}"),
        }
    });
    let config = match loader.load() {
        Ok(config) => config,
        Err(error) if error.is_help() => {
            // A closed stdout, as after `| head`, is no failure.
            let _ = writeln!(io::stdout(), "{error}");
            return Ok(ExitCode::SUCCESS);
        },
        // Stopping must work whatever the config file looks like.
        Err(_) if args.command == Some(Command::Quit) => Config::default_values(),
        Err(error) => return Ok(refuse_config(&error, args.command.is_none())),
    };
    if args.command == Some(Command::Quit) {
        commands::quit(&config.misc.state_dir())?;
        return Ok(ExitCode::SUCCESS);
    }
    let plan = Plan::compile(&config);
    let missing = config_file.filter(|file| !file.exists());
    let log_early = || {
        if let Some(file) = &missing {
            log::warn!("The config file '{}' does not exist; using the defaults", file.display());
        }
        let kept = early
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        for warning in kept.into_iter().flatten() {
            log::warn!("{warning}");
        }
    };

    let Some(command) = args.command else {
        start_log(&config.misc, true)?;
        log_early();
        let daemon = move || daemon_ended_well(config, plan, loader, args.boot);
        // There the icon needs this thread.
        #[cfg(target_os = "macos")]
        let ok = rocas_system::tray::beside(daemon);
        #[cfg(not(target_os = "macos"))]
        let ok = daemon();
        return Ok(if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE });
    };
    // On the defaults these would judge, or move files by, rules nobody wrote.
    if matches!(command, Command::Apply { .. } | Command::Check)
        && let Some(file) = &missing
    {
        return Err(AppError::Message(format!(
            "the config file '{}' does not exist; fix the path given to --config or ROCAS_CONFIG",
            file.display()
        )));
    }
    start_log(&config.misc, false)?;
    log_early();
    let plan = plan?;
    match command {
        Command::Get { urls, to, audio } => commands::get(&config, &urls, to, audio)?,
        Command::Apply { paths, dry_run } => commands::apply(&config, &plan, &paths, dry_run)?,
        Command::Check => commands::check(&config, &plan)?,
        // Done above, as they need no valid config.
        Command::Settings | Command::Autostart { .. } | Command::Quit => {},
    }
    Ok(ExitCode::SUCCESS)
}

/// Says why the config did not load and returns exit code 2. For the daemon
/// the log file says it too: on Windows nobody sees the console.
fn refuse_config(error: &forgeconf::ConfigError, daemon: bool) -> ExitCode {
    let text = format!("error: {}", config::explain(error));
    // Without a config, the log goes where it goes by default.
    if daemon && start_log(&MiscConfig::default(), true).is_ok() {
        log::error!("{text}");
    } else {
        let _ = writeln!(io::stderr(), "{text}");
    }
    ExitCode::from(2)
}

/// Runs the daemon to its end. What went wrong is logged, not returned: on
/// Windows nobody sees the console, so the log file has to say why rocas
/// stopped.
fn daemon_ended_well(
    config: Config,
    plan: Result<Plan, String>,
    loader: forgeconf::Loader<Config>,
    boot: bool,
) -> bool {
    match run_daemon(config, plan, loader, boot) {
        Ok(()) => true,
        // Autostart is toggled, which is what `--boot` was asked for.
        Err(AppError::AlreadyRunning(_)) if boot => {
            log::info!("rocas is already running and goes on");
            true
        },
        Err(error) => {
            log::error!("{error}");
            false
        },
    }
}

fn run_daemon(
    config: Config,
    plan: Result<Plan, String>,
    loader: forgeconf::Loader<Config>,
    boot: bool,
) -> Result<(), AppError> {
    let plan = plan?;
    if boot {
        toggle_autostart()?;
    }
    console::detach_if_owned();
    // A program installed since the last login is not on our PATH yet.
    process::refresh_path();
    let next = daemon::run(config, plan, loader, |daemon| {
        // Once the lock is held, the program this one replaced has ended.
        update::remove_old();
        banner::print(daemon.config, daemon.plan, daemon.watched);
        let misc = &daemon.config.misc;
        if misc.check_for_updates {
            let control = daemon.control.clone();
            update::spawn(misc.auto_update, &daemon.config.tools, move |exe| control.restart(exe));
        }
        #[cfg(any(windows, target_os = "macos"))]
        tray::start(daemon.control, misc);
    });
    #[cfg(windows)]
    rocas_system::tray::remove();
    let Some(exe) = next? else { return Ok(()) };
    let error = update::restart(&exe);
    log::error!("Cannot restart after the update: {error}");
    Err(error.into())
}

/// Logs to stderr and, for the daemon, to the log file too; a file that
/// cannot be opened is no reason to stop.
fn start_log(misc: &MiscConfig, to_file: bool) -> io::Result<()> {
    let init = |file| {
        Logger::init(misc.log_level.filter(), file, misc.log_max_size_mb, misc.log_keep_files)
    };
    if !to_file {
        return init(None);
    }
    let file = misc.log_path();
    if let Err(error) = init(Some(file.clone())) {
        init(None)?;
        log::warn!(
            "Cannot open the log file '{}' ({error}); logging to the terminal only. Set \
             misc.log_file to another path.",
            file.display()
        );
    }
    Ok(())
}

fn toggle_autostart() -> io::Result<()> {
    let message = if autostart::is_enabled()? {
        autostart::disable()?;
        "Fine, I didn't want to organize your shitty ass files anyway.."
    } else {
        autostart::enable()?;
        "Gotchu boss, I'll be taking care of your files now."
    };
    // A closed stdout must not stop the daemon.
    let _ = writeln!(io::stdout(), "{message}");
    Ok(())
}
