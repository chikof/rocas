//! `run`: any other program as an action.

use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use std::{fmt, fs};

use rocas_system::{paths, process};

use crate::action::{Action, Context, Done, Failure, Item, not_found};
use crate::options::Original;
use crate::settings::ToolsConfig;
use crate::template::{Facts, Template};
use crate::work::Work;

/// `run`: any other program.
#[derive(Debug, Clone, PartialEq, forgeconf::Config)]
#[config(deny_unknown_fields)]
pub struct RunConfig {
    /// Program and arguments; no shell. Placeholders such as `{path}` work in
    /// every argument
    pub command: Vec<String>,
    /// File the program creates in its working directory; the next action
    /// continues with it
    pub output: Option<String>,
    /// Stop the program after this long; `tools.timeout` when unset
    pub timeout: Option<Duration>,
    #[config(default)]
    pub original: Original,
}

#[derive(Debug)]
pub struct Run {
    program: Template,
    args: Vec<Template>,
    output: Option<Template>,
    timeout: Option<Duration>,
    original: Original,
}

impl Run {
    pub fn compile(config: &RunConfig) -> Result<Self, String> {
        let parse = |key: &str, text: &str| {
            Template::parse(text).map_err(|error| format!("run `{key}`: {error}"))
        };
        let Some((program, args)) = config
            .command
            .split_first()
            .filter(|(program, _)| !program.is_empty())
        else {
            return Err("run needs a `command`: the program, then its arguments".into());
        };
        Ok(Self {
            program: parse("command", program)?,
            args: args
                .iter()
                .map(|arg| parse("command", arg))
                .collect::<Result<_, _>>()?,
            output: config
                .output
                .as_deref()
                .map(|output| parse("output", output))
                .transpose()?,
            timeout: config.timeout,
            original: config.original,
        })
    }

    /// The program as far as `rocas check` can know it: `None` when a
    /// placeholder names it, so that it differs per file.
    fn program(&self) -> Option<PathBuf> {
        self.program
            .literal()
            .map(|program| paths::expand_home(Path::new(program)))
    }
}

fn is_relative_file(path: &Path) -> bool {
    path.file_name().is_some()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
}

impl Action for Run {
    fn run(&self, item: &Item, work: &Work, cx: &Context<'_>) -> Result<Done, Failure> {
        // The program starts in another folder, where relative paths lead
        // elsewhere.
        let path = std::path::absolute(&item.path)?;
        let home = std::path::absolute(Path::new(".").join(&item.home))?;
        let facts = Facts {
            path: &path,
            home: &home,
            ..item.facts()?
        };
        if !std::iter::once(&self.program)
            .chain(&self.args)
            .all(|part| part.is_exact(&facts))
        {
            return Err(Failure::Failed(format!(
                "run cannot put '{}' into `command`: its path is not valid Unicode, so a \
                 placeholder would name another file; let the program read the ROCAS_FILE \
                 environment variable instead",
                path.display()
            )));
        }
        let output = self
            .output
            .as_ref()
            .map(|output| output.render(&facts));
        if let Some(output) = &output
            && !is_relative_file(Path::new(output))
        {
            return Err(Failure::Failed(format!(
                "run `output` must name a file in the working folder, not '{output}'"
            )));
        }
        let program = self.program.render(&facts);
        let name = path.file_name().unwrap_or_default();

        let step = work.step()?;
        let mut command = Command::new(if self.program.starts_at_home() {
            paths::expand_home(Path::new(&program))
        } else {
            PathBuf::from(&program)
        });
        command
            .args(
                self.args
                    .iter()
                    .map(|arg| arg.render(&facts)),
            )
            .current_dir(&step)
            .env("ROCAS_FILE", &path)
            .env("ROCAS_DIR", &home)
            .env("ROCAS_NAME", name);
        let limit = self
            .timeout
            .unwrap_or_else(|| cx.tools.timeout());
        process::run(&mut command, limit, cx.cancel)?;

        let files = if let Some(output) = output {
            let made = step.join(&output);
            if !fs::symlink_metadata(&made).is_ok_and(|meta| meta.is_file()) {
                return Err(Failure::Failed(format!(
                    "'{program}' did not create the file '{output}' in its working folder (run \
                     `output`)"
                )));
            }
            vec![Item { path: made, home: item.home.clone() }]
        } else {
            vec![item.clone()]
        };
        let note = format!("ran {program} on {}", name.display());
        Ok(Done {
            incomplete: false,
            files,
            left: Vec::new(),
            original: Some(self.original),
            note,
        })
    }

    fn missing_programs(&self, _tools: &ToolsConfig) -> Vec<String> {
        self.program()
            .and_then(|program| not_found("the rule's run command", &program))
            .into_iter()
            .collect()
    }

    fn may_change_input(&self) -> bool {
        true
    }
}

impl fmt::Display for Run {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "run {}", self.program.as_str())
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::sync::atomic::{AtomicU32, Ordering};

    use rocas_system::process::Cancel;

    use super::*;
    use crate::settings::DownloadConfig;

    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "rocas-command-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn config(script: &str, output: Option<&str>) -> RunConfig {
        let shell = if cfg!(windows) { ["cmd", "/C"] } else { ["sh", "-c"] };
        RunConfig {
            command: shell
                .into_iter()
                .chain([script])
                .map(str::to_owned)
                .collect(),
            output: output.map(str::to_owned),
            timeout: None,
            original: Original::Keep,
        }
    }

    /// Runs `script` on `dir/in.txt` and reads the file it leaves as current.
    fn run(dir: &Dir, script: &str, output: Option<&str>) -> Result<(Item, String), Failure> {
        run_on(dir, OsStr::new("in.txt"), &config(script, output))
    }

    fn run_on(dir: &Dir, name: &OsStr, config: &RunConfig) -> Result<(Item, String), Failure> {
        let input = dir.0.join(name);
        fs::write(&input, "input").unwrap();
        let tools = ToolsConfig::default();
        let download = DownloadConfig::default();
        let cancel = Cancel::default();
        let cx = Context {
            tools: &tools,
            download: &download,
            cancel: &cancel,
            placing: &|_| {},
        };
        let work = Work::new(&dir.0);
        let item = Item { path: input, home: dir.0.clone() };
        let mut done = Run::compile(config)
            .unwrap()
            .run(&item, &work, &cx)?;
        let file = done.files.remove(0);
        // Read before the work folder goes.
        let text = fs::read_to_string(&file.path).unwrap();
        Ok((file, text))
    }

    // macOS file systems refuse such a name.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_that_is_not_unicode_only_reaches_the_program_through_the_environment() {
        use std::os::unix::ffi::OsStrExt as _;

        let dir = Dir::new();
        let name = OsStr::from_bytes(b"x\xe9.txt");
        let mut with_placeholder = config("exit 0", None);
        with_placeholder
            .command
            .push("{path}".into());

        let refused = run_on(&dir, name, &with_placeholder).unwrap_err();
        let (_, text) =
            run_on(&dir, name, &config("cat \"$ROCAS_FILE\" > out", Some("out"))).unwrap();

        assert!(
            refused
                .to_string()
                .contains("ROCAS_FILE"),
            "{refused}"
        );
        assert_eq!(text, "input");
    }

    #[test]
    fn check_is_told_the_program_unless_a_placeholder_names_it() {
        let program = |text: &str| {
            let mut config = config("exit 0", None);
            config.command = vec![text.into()];
            Run::compile(&config).unwrap().program()
        };
        let user = dirs::home_dir().unwrap();

        assert_eq!(program("~/bin/s.sh"), Some(user.join("bin/s.sh")));
        assert_eq!(program("notify-send"), Some(PathBuf::from("notify-send")));
        assert_eq!(program("{dir}/s.sh"), None);
    }

    #[test]
    fn the_output_becomes_the_current_file() {
        let dir = Dir::new();
        let script = if cfg!(windows) {
            "echo %ROCAS_NAME%> in.out"
        } else {
            "echo \"$ROCAS_NAME\" > in.out"
        };

        let (file, text) = run(&dir, script, Some("{stem}.out")).unwrap();

        assert_eq!(file.path.file_name().unwrap(), "in.out");
        assert_eq!(file.home, dir.0);
        assert_eq!(text.trim(), "in.txt");
    }

    #[test]
    fn without_output_the_input_stays_current() {
        let dir = Dir::new();

        let (file, text) = run(&dir, "exit 0", None).unwrap();

        assert_eq!(file.path, dir.0.join("in.txt"));
        assert_eq!(text, "input");
    }

    #[test]
    fn a_missing_output_is_named() {
        let dir = Dir::new();

        let error = run(&dir, "exit 0", Some("made.txt")).unwrap_err();

        assert!(error.to_string().contains("'made.txt'"), "{error}");
    }

    #[test]
    fn a_failing_program_fails_the_rule() {
        let dir = Dir::new();

        assert!(run(&dir, "exit 3", None).is_err());
    }

    #[test]
    fn bad_settings_are_refused() {
        let empty = RunConfig {
            command: Vec::new(),
            output: None,
            timeout: None,
            original: Original::Keep,
        };

        assert!(Run::compile(&empty).is_err());
        for output in ["../x", "a/../../x", "", "."] {
            assert!(!is_relative_file(Path::new(output)), "{output}");
        }
        assert!(is_relative_file(Path::new("./sub/x.txt")));
    }
}
