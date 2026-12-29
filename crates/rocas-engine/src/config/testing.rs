//! Test helpers of the config modules.

use forgeconf::FileFormat;

use super::Config;

pub(super) fn parse(text: &str) -> Config {
    forgeconf::from_str(text, FileFormat::Toml).expect("test config is valid")
}
