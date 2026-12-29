//! The icon in the menu bar of macOS, on the real main thread, which the usual
//! test harness keeps for itself. Shown twice: an update puts the new program
//! in the place of the running one.

#[cfg(target_os = "macos")]
mod macos {
    use std::os::unix::process::CommandExt as _;
    use std::process::Command;
    use std::sync::mpsc::{self, Sender};
    use std::time::Duration;
    use std::{env, thread};

    use rocas_system::tray::{self, Item, Tray};

    const SECOND: &str = "ROCAS_TEST_SECOND";

    struct Fake(Sender<()>);

    impl Tray for Fake {
        fn tip(&self) -> String {
            // Asked for once the icon is there.
            let _ = self.0.send(());
            "test".into()
        }

        fn paused(&self) -> bool {
            true
        }

        fn menu(&mut self) -> Vec<Item> {
            Vec::new()
        }

        fn click(&mut self, _id: u16) -> Result<(), String> {
            Ok(())
        }

        fn quit(&mut self) {}
    }

    pub fn main() {
        let ok = tray::beside(|| {
            let (tell, shown) = mpsc::channel();
            tray::start(include_bytes!("../../rocas/assets/roquita.png"), Box::new(Fake(tell)))
                .unwrap();
            match shown.recv_timeout(Duration::from_secs(30)) {
                Ok(()) => {},
                Err(mpsc::RecvTimeoutError::Timeout) => panic!("the icon did not show up"),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    println!("skipped: there is no menu bar");
                    return true;
                },
            }
            thread::sleep(Duration::from_secs(1));
            if env::var_os(SECOND).is_some() {
                println!("the icon came back after a restart");
                return true;
            }
            let error = Command::new(env::current_exe().unwrap())
                .env(SECOND, "1")
                .exec();
            panic!("cannot restart: {error}");
        });
        assert!(ok);
    }
}

fn main() {
    #[cfg(target_os = "macos")]
    macos::main();
}
