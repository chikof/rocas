//! File sizes as people write them: `10 MB`, `1.5GiB`, `4096`.

use std::fmt;

use forgeconf::{ConfigError, ConfigNode, FromNode, Shape};

/// A number of bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ByteSize(pub u64);

const UNITS: [(&str, u64); 9] = [
    ("b", 1),
    ("kb", 1_000),
    ("mb", 1_000_000),
    ("gb", 1_000_000_000),
    ("tb", 1_000_000_000_000),
    ("kib", 1 << 10),
    ("mib", 1 << 20),
    ("gib", 1 << 30),
    ("tib", 1 << 40),
];

impl ByteSize {
    /// Parses a whole or decimal number with an optional unit; no unit means
    /// bytes.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let split = text
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(text.len());
        let (number, unit) = text.split_at(split);
        let unit = unit.trim();
        let factor = if unit.is_empty() {
            1
        } else {
            UNITS
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(unit))?
                .1
        };
        let (whole, fraction) = number
            .split_once('.')
            .unwrap_or((number, "0"));
        let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        if !digits(whole) || !digits(fraction) || fraction.len() > 9 {
            return None;
        }
        let scale = 10u128.pow(u32::try_from(fraction.len()).ok()?);
        let number = whole
            .parse::<u128>()
            .ok()?
            .checked_mul(scale)?
            .checked_add(fraction.parse().ok()?)?;
        u64::try_from(number.checked_mul(u128::from(factor))? / scale)
            .ok()
            .map(Self)
    }
}

/// For a default written in the code, such as `"4 GB"`.
impl From<&str> for ByteSize {
    fn from(text: &str) -> Self {
        Self::parse(text).expect("a size written in the code is valid")
    }
}

impl fmt::Display for ByteSize {
    /// The largest decimal unit that divides the number evenly.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (unit, factor) =
            [("TB", 1_000_000_000_000), ("GB", 1_000_000_000), ("MB", 1_000_000), ("KB", 1_000)]
                .into_iter()
                .find(|(_, factor)| self.0 >= *factor && self.0.is_multiple_of(*factor))
                .unwrap_or(("bytes", 1));
        write!(f, "{} {unit}", self.0 / factor)
    }
}

impl FromNode for ByteSize {
    fn from_node(node: &ConfigNode) -> Result<Self, ConfigError> {
        let text = String::from_node(node)?;
        Self::parse(&text).ok_or_else(|| {
            ConfigError::mismatch("a size such as \"10 MB\"", text).with_origin(node.origin())
        })
    }

    fn shape() -> Shape {
        Shape::Scalar("size")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_parse_with_and_without_units() {
        for (text, bytes) in [
            ("4096", 4096),
            ("10 MB", 10_000_000),
            ("10mb", 10_000_000),
            ("1.5 GB", 1_500_000_000),
            ("2 GiB", 2 << 30),
            (" 7 b ", 7),
            ("0.5 KB", 500),
        ] {
            assert_eq!(ByteSize::parse(text), Some(ByteSize(bytes)), "{text}");
        }
    }

    #[test]
    fn bad_sizes_are_refused() {
        for text in ["", "MB", "10 parsecs", "-1", "1.2.3", "1.", "99999999999 TB"] {
            assert_eq!(ByteSize::parse(text), None, "{text}");
        }
    }

    #[test]
    fn sizes_print_in_the_largest_even_unit() {
        assert_eq!(ByteSize(10_000_000).to_string(), "10 MB");
        assert_eq!(ByteSize(1_500_000_000).to_string(), "1500 MB");
        assert_eq!(ByteSize(1025).to_string(), "1025 bytes");
    }
}
