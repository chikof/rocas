//! Turns the answers into the text of `rocas.toml`.
//!
//! Only what differs from the defaults is written, plus the watched folders
//! and the rules, each section with a comment saying what it does.

use std::fmt::Write as _;

use rocas_engine::config::{MiscConfig, WatcherConfig};

use super::answers::Answers;

pub fn render(answers: &Answers) -> String {
    let watcher_defaults = WatcherConfig::default();
    let misc_defaults = MiscConfig::default();

    let mut out = String::from(concat!(
        "# rocas configuration, written by `rocas --setup`.\n",
        "# Edit it any time: rocas reloads this file when it changes.\n",
        "# Every option: https://github.com/chikof/rocas/blob/main/docs/settings.md\n",
    ));

    let mut watcher = String::new();
    if !answers.watch_paths.is_empty() {
        watcher.push_str("# Folders to watch. New files that appear in them are organized.\n");
        let paths: Vec<String> = answers
            .watch_paths
            .iter()
            .map(|p| quote(&p.to_string_lossy()))
            .collect();
        let _ = writeln!(watcher, "watch_paths = [{}]", paths.join(", "));
    }
    if answers.recursive != watcher_defaults.recursive {
        watcher.push_str("# Also look inside subfolders of the watched folders.\n");
        let _ = writeln!(watcher, "recursive = {}", answers.recursive);
    }
    section(&mut out, "[watcher]", &watcher);

    let mut misc = String::new();
    if answers.on_conflict != misc_defaults.on_conflict {
        misc.push_str(concat!(
            "# What to do when the destination already has a file with that name:\n",
            "# rename keeps both, skip leaves the new file where it is, overwrite replaces.\n",
        ));
        let _ = writeln!(misc, "on_conflict = {}", quote(answers.on_conflict.as_str()));
    }
    if answers.check_for_updates != misc_defaults.check_for_updates {
        misc.push_str("# Look for a newer release when rocas starts.\n");
        let _ = writeln!(misc, "check_for_updates = {}", answers.check_for_updates);
    }
    section(&mut out, "[misc]", &misc);

    let mut rules = answers
        .rules
        .iter()
        .filter(|rule| rule.enabled)
        .peekable();
    if rules.peek().is_some() {
        out.push_str(concat!(
            "\n# Rules: a file of one of the listed kinds is moved to the destination.\n",
            "# The first matching rule wins.\n",
        ));
    }
    for rule in rules {
        let _ = write!(
            out,
            "\n[[rules]]\nname = {}\nkinds = [{}]\n",
            quote(rule.name),
            quote(rule.kind.as_str())
        );
        let destination = quote(&rule.destination);
        let _ = if rule.extract {
            writeln!(
                out,
                "# Unpacked into this folder; the archive goes to the trash.\nactions = [{{ \
                 extract = {{ to = {destination}, original = \"trash\" }} }}]"
            )
        } else {
            writeln!(out, "destination = {destination}")
        };
    }
    out
}

fn section(out: &mut String, header: &str, body: &str) {
    if !body.is_empty() {
        let _ = write!(out, "\n{header}\n{body}");
    }
}

/// A TOML basic string.
fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", u32::from(c));
            },
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use forgeconf::FileFormat;
    use rocas_actions::ActionConfig;
    use rocas_actions::extract::ExtractConfig;
    use rocas_actions::options::{Original, Short};
    use rocas_engine::config::Config;
    use rocas_engine::plan::Plan;
    use rocas_system::mover::OnConflict;

    use super::*;
    use crate::setup::answers::{Dirs, test_dirs};

    fn parse(text: &str) -> Config {
        forgeconf::from_str(text, FileFormat::Toml).expect("rendered config parses")
    }

    #[test]
    fn defaults_round_trip() {
        let answers = Answers::defaults(&test_dirs());
        let text = render(&answers);
        let config = parse(&text);

        assert_eq!(config.watcher.watch_paths, answers.watch_paths);
        assert!(!config.watcher.recursive);
        assert_eq!(config.misc.on_conflict, OnConflict::Rename);
        assert_eq!(config.rules.len(), answers.rules.len());
        for (rule, choice) in config.rules.iter().zip(&answers.rules) {
            assert_eq!(rule.name.as_deref(), Some(choice.name));
            assert_eq!(rule.kinds, [choice.kind]);
            assert_eq!(rule.destination.as_ref(), Some(&choice.destination));
            assert_eq!(rule.actions, []);
        }
        assert!(!text.contains("[misc]"), "defaults are not written:\n{text}");
    }

    #[test]
    fn changed_answers_round_trip() {
        let mut answers = Answers::defaults(&test_dirs());
        answers.recursive = true;
        answers.on_conflict = OnConflict::Skip;
        answers.check_for_updates = false;
        answers.rules[0].enabled = false;
        answers.rules[1].destination = "/data/pics/{year}".to_owned();
        answers
            .watch_paths
            .push(PathBuf::from("/home/u/Desktop"));

        let config = parse(&render(&answers));
        assert!(config.watcher.recursive);
        assert_eq!(config.misc.on_conflict, OnConflict::Skip);
        assert!(!config.misc.check_for_updates);
        assert_eq!(config.watcher.watch_paths, answers.watch_paths);
        assert_eq!(config.rules.len(), 5);
        assert_eq!(config.rules[0].destination.as_deref(), Some("/data/pics/{year}"));
    }

    #[test]
    fn unpacking_writes_an_extract_action_that_trashes_the_archive() {
        let mut answers = Answers::defaults(&test_dirs());
        answers.rules[4].extract = true;

        let config = parse(&render(&answers));
        let rule = &config.rules[4];
        assert_eq!(
            rule.actions,
            [ActionConfig::Extract(Short(ExtractConfig {
                to: Some(answers.rules[4].destination.clone()),
                original: Original::Trash,
            }))]
        );
        assert_eq!(rule.destination, None);
        assert_eq!(config.rules[3].actions, []);
    }

    #[test]
    fn every_preset_compiles() {
        // Absolute on every OS, and with braces that must stay literal.
        let root = std::env::temp_dir().join("rocas-{presets}");
        let dirs = Dirs {
            downloads: root.join("Downloads"),
            documents: root.join("Documents"),
            pictures: root.join("Pictures"),
            videos: root.join("Videos"),
            audio: root.join("Music"),
        };
        let mut answers = Answers::defaults(&dirs);
        for extract in [false, true] {
            answers.rules[4].extract = extract;
            let plan = Plan::compile(&parse(&render(&answers))).expect("presets are valid rules");
            assert_eq!(plan.rules.len(), answers.rules.len());
        }
    }

    #[test]
    fn no_rules_and_no_folders_write_no_sections() {
        let mut answers = Answers::defaults(&test_dirs());
        answers.watch_paths.clear();
        answers
            .rules
            .iter_mut()
            .for_each(|r| r.enabled = false);
        let text = render(&answers);
        assert!(!text.contains('['), "{text}");
        let config = parse(&text);
        assert_eq!(config.rules.len(), 0);
        assert_eq!(config.watcher.watch_paths.len(), 0);
    }

    #[test]
    fn windows_paths_and_quotes_are_escaped() {
        let mut answers = Answers::defaults(&test_dirs());
        let tricky = [r"C:\Users\me\Down loads", r#"D:\say "hi"\end"#];
        answers.watch_paths = tricky.map(PathBuf::from).to_vec();
        answers.rules[0].destination = r"C:\Users\me\Documents".to_owned();

        let text = render(&answers);
        assert!(text.contains(r#""C:\\Users\\me\\Down loads""#), "{text}");
        let config = parse(&text);
        assert_eq!(config.watcher.watch_paths, answers.watch_paths);
        assert_eq!(config.rules[0].destination.as_ref(), Some(&answers.rules[0].destination));
    }

    #[test]
    fn quote_escapes_control_characters() {
        assert_eq!(quote("a\"b\\c\n\u{1}"), r#""a\"b\\c\n\u0001""#);
    }
}
