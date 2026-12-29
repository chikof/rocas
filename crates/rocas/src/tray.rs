//! What the icon next to the clock offers.

use std::path::PathBuf;
use std::process::Command;
use std::{env, thread};

use rocas_engine::config::MiscConfig;
use rocas_engine::daemon::Control;
use rocas_system::tray::{self, Item, Tray};
use rocas_system::{autostart, open, paths};

use crate::settings::store::Stored;

const SETTINGS: u16 = 1;
const PAUSE: u16 = 2;
const AUTOSTART: u16 = 3;
const LOG: u16 = 4;
const QUIT: u16 = 5;
/// The first rule; the others follow.
const RULES: u16 = 100;
/// More would not fit on a screen.
const MAX_RULES: usize = 40;

struct Icon {
    control: Control,
    paused: bool,
    /// The names of the rules when the menu was opened: by the time one is
    /// chosen, the file may say something else.
    rules: Vec<String>,
    log: PathBuf,
}

/// Shows the icon unless `misc.tray` is off. Without it rocas works as well.
pub fn start(control: Control, misc: &MiscConfig) {
    let icon = Icon {
        control,
        paused: false,
        rules: Vec::new(),
        log: misc.log_path(),
    };
    #[cfg(windows)]
    let shown = tray::spawn(&misc.state_dir(), misc.tray, Box::new(icon));
    #[cfg(target_os = "macos")]
    let shown = if misc.tray {
        tray::start(include_bytes!("../assets/roquita.png"), Box::new(icon))
    } else {
        Ok(())
    };
    if let Err(error) = shown {
        log::warn!("Cannot show the icon next to the clock: {error}");
    }
}

fn stored() -> Result<Stored, String> {
    Stored::read(&paths::config_file()).map_err(|error| error.to_string())
}

impl Icon {
    fn switch_rule(&self, index: usize) -> Result<(), String> {
        let stored = stored()?;
        let rules = stored.rules()?;
        let (name, on) = rules
            .get(index)
            .ok_or("The rules changed meanwhile. Try again.")?;
        if self
            .rules
            .get(index)
            .is_some_and(|shown| shown != name)
        {
            return Err("The rules changed meanwhile. Try again.".into());
        }
        stored.switch_rule(index, !on)?;
        self.control.reload();
        Ok(())
    }
}

impl Tray for Icon {
    fn tip(&self) -> String {
        if self.paused { "Rocas (paused)".into() } else { "Rocas".into() }
    }

    fn paused(&self) -> bool {
        self.paused
    }

    fn menu(&mut self) -> Vec<Item> {
        let rules = stored().and_then(|stored| stored.rules());
        let rules = match rules {
            Ok(rules) => {
                self.rules = rules
                    .iter()
                    .map(|(name, _)| name.clone())
                    .collect();
                rules
                    .into_iter()
                    .take(MAX_RULES)
                    .zip(RULES..)
                    .map(|((text, on), id)| Item::Check { id, text, on })
                    .collect()
            },
            Err(_) => vec![Item::Label("The config file has a mistake".into())],
        };
        let rules = if rules.is_empty() { vec![Item::Label("None yet".into())] } else { rules };
        vec![
            Item::Button { id: SETTINGS, text: "Settings".into() },
            Item::Menu { text: "Rules".into(), items: rules },
            Item::Check {
                id: PAUSE,
                text: "Pause".into(),
                on: self.paused,
            },
            Item::Line,
            Item::Check {
                id: AUTOSTART,
                text: "Start when I sign in".into(),
                on: autostart::is_enabled().unwrap_or(false),
            },
            Item::Button { id: LOG, text: "Open log".into() },
            Item::Line,
            Item::Button { id: QUIT, text: "Quit".into() },
        ]
    }

    fn click(&mut self, id: u16) -> Result<(), String> {
        match id {
            SETTINGS => {
                let mut child = env::current_exe()
                    .and_then(|exe| {
                        let mut command = Command::new(exe);
                        command
                            .arg("--config")
                            .arg(paths::config_file())
                            .arg("settings");
                        // launchd ends the whole group when rocas quits.
                        #[cfg(unix)]
                        std::os::unix::process::CommandExt::process_group(&mut command, 0);
                        #[cfg(windows)]
                        {
                            use std::os::windows::process::CommandExt as _;

                            use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

                            command.creation_flags(CREATE_NO_WINDOW);
                        }
                        command.spawn()
                    })
                    .map_err(|error| format!("Cannot open the settings: {error}"))?;
                thread::spawn(move || child.wait());
            },
            PAUSE => {
                self.paused = !self.paused;
                self.control.pause(self.paused);
            },
            AUTOSTART => autostart::is_enabled()
                .and_then(|on| if on { autostart::disable() } else { autostart::enable() })
                .map_err(|error| format!("Cannot change starting on login: {error}"))?,
            LOG => open::open(self.log.as_os_str())
                .map_err(|error| format!("Cannot open '{}': {error}", self.log.display()))?,
            QUIT => self.quit(),
            id => self.switch_rule(usize::from(id.saturating_sub(RULES)))?,
        }
        Ok(())
    }

    fn quit(&mut self) {
        self.control.quit();
    }
}
