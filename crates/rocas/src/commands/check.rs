//! `rocas check`: says what the configuration does and what is missing for
//! it to work.

use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use rocas_actions::ActionConfig;
use rocas_actions::kind::Kind;
use rocas_engine::config::{self, Config, RuleConfig};
use rocas_engine::error::AppError;
use rocas_engine::plan::Plan;
use rocas_system::paths;

use crate::banner;

/// `rocas check`: prints what the configuration does and what is missing for
/// it to work. An error when something is.
pub fn check(config: &Config, plan: &Plan) -> Result<(), AppError> {
    let mut report = String::new();
    let mut problems = Vec::new();
    let file = paths::config_file();
    let note = if file.exists() { "" } else { " (not found, using defaults)" };
    // Writing to a String cannot fail.
    let _ = writeln!(report, "Config file: {}{note}", file.display());

    let _ = writeln!(report, "\nWatched folders:");
    for root in &plan.roots {
        let folder = root.path.display();
        if root.path.is_dir() {
            let _ = writeln!(report, "  {folder}");
        } else {
            let _ = writeln!(report, "  {folder} (does not exist)");
            problems.push(format!(
                "the folder '{folder}' does not exist; create it, or fix watcher.watch_paths or \
                 the rule's folders"
            ));
        }
    }

    let _ = writeln!(report, "\nRules:");
    if plan.rules.is_empty() {
        let _ = writeln!(report, "  none; add [[rules]] to the config file");
    }
    let on = config
        .rules
        .iter()
        .filter(|rule| rule.is_on());
    for (rule, written) in plan.rules.iter().zip(on) {
        let _ = writeln!(report, "  {}", rule.name);
        let _ = writeln!(report, "    when: {}", conditions(written));
        let _ = writeln!(report, "    then: {}", banner::steps(rule));
        for folder in targets(written) {
            if let Some(drive) = missing_drive(&paths::expand_home(Path::new(folder))) {
                problems.push(format!(
                    "rule '{}': the drive '{}' of '{folder}' does not exist",
                    rule.name,
                    drive.display()
                ));
            }
        }
    }

    let off = config.rules.len() - plan.rules.len();
    if off > 0 {
        let _ = writeln!(report, "  and {off} switched off");
    }

    problems.extend(missing_programs(config, plan));
    problems.extend(plan.warnings.iter().cloned());
    problems.extend(config::unknown_keys());

    if problems.is_empty() {
        let _ = writeln!(report, "\nNothing is missing.");
    } else {
        let _ = writeln!(report, "\nProblems:");
        for problem in &problems {
            let _ = writeln!(report, "  {problem}");
        }
    }
    io::stdout().write_all(report.as_bytes())?;

    if problems.is_empty() {
        Ok(())
    } else {
        Err(AppError::Message(format!("{} problem(s) found", problems.len())))
    }
}

/// The conditions of a rule in plain words.
fn conditions(rule: &RuleConfig) -> String {
    let mut parts = Vec::new();
    if !rule.folders.is_empty() {
        let folders: Vec<_> = rule
            .folders
            .iter()
            .map(|folder| folder.display().to_string())
            .collect();
        parts.push(format!("in {}", folders.join(" or ")));
    }
    if !rule.kinds.is_empty() {
        let kinds: Vec<_> = rule
            .kinds
            .iter()
            .copied()
            .map(Kind::as_str)
            .collect();
        parts.push(format!("kind is {}", kinds.join(" or ")));
    }
    if !rule.patterns.is_empty() {
        parts.push(format!("name matches {}", rule.patterns.join(" or ")));
    }
    if !rule.exclude.is_empty() {
        parts.push(format!("name does not match {}", rule.exclude.join(" or ")));
    }
    if let Some(size) = rule.min_size {
        parts.push(format!("at least {size}"));
    }
    if let Some(size) = rule.max_size {
        parts.push(format!("at most {size}"));
    }
    if let Some(age) = rule.older_than {
        parts.push(format!("last changed more than {} ago", span(age)));
    }
    if let Some(age) = rule.newer_than {
        parts.push(format!("changed in the last {}", span(age)));
    }
    if parts.is_empty() { "every file".into() } else { parts.join(", ") }
}

/// "7 days", in the largest unit that divides it evenly.
fn span(time: Duration) -> String {
    let seconds = time.as_secs();
    let (unit, size) = [("day", 86_400), ("hour", 3600), ("minute", 60)]
        .into_iter()
        .find(|(_, size)| seconds >= *size && seconds.is_multiple_of(*size))
        .unwrap_or(("second", 1));
    let count = seconds / size;
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

/// The folders a rule moves or copies to, as written.
fn targets(rule: &RuleConfig) -> impl Iterator<Item = &str> {
    rule.actions
        .iter()
        .filter_map(|action| match action {
            ActionConfig::Move(place) | ActionConfig::Copy(place) => Some(place.0.to.as_str()),
            _ => None,
        })
        .chain(rule.destination.as_deref())
}

/// The drive or share of `folder` when it is not there. Only Windows paths
/// have one.
fn missing_drive(folder: &Path) -> Option<PathBuf> {
    let drive: PathBuf = folder
        .components()
        .take_while(|part| matches!(part, Component::Prefix(_) | Component::RootDir))
        .collect();
    let has_prefix = matches!(drive.components().next(), Some(Component::Prefix(_)));
    (has_prefix && !drive.exists()).then_some(drive)
}

/// What the rules need and is not there, each said once.
pub fn missing_programs(config: &Config, plan: &Plan) -> Vec<String> {
    let mut missing: Vec<String> = plan
        .rules
        .iter()
        .flat_map(|rule| &rule.actions)
        .flat_map(|action| action.missing_programs(&config.tools))
        .collect();
    missing.sort();
    missing.dedup();
    missing
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conditions_read_as_words() {
        let rule = RuleConfig {
            patterns: vec!["IMG_*".into(), "*.mov".into()],
            older_than: Some(Duration::from_hours(7 * 24)),
            newer_than: Some(Duration::from_mins(90)),
            ..RuleConfig::default()
        };
        assert_eq!(
            conditions(&rule),
            "name matches IMG_* or *.mov, last changed more than 7 days ago, changed in the last \
             90 minutes"
        );
        assert_eq!(conditions(&RuleConfig::default()), "every file");
    }
}
