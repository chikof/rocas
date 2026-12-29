//! What the option tables of actions share.

use forgeconf::{ConfigError, ConfigNode, FromNode, Shape};

/// A table that may be written as its one main value: `{ move = "~/Videos" }`
/// for `{ move = { to = "~/Videos" } }`.
#[derive(Debug, Clone, PartialEq)]
pub struct Short<T>(pub T);

impl<T: FromNode + From<String>> FromNode for Short<T> {
    fn from_node(node: &ConfigNode) -> Result<Self, ConfigError> {
        if node.as_table().is_some() {
            T::from_node(node).map(Self)
        } else {
            String::from_node(node).map(|text| Self(T::from(text)))
        }
    }

    fn shape() -> Shape {
        T::shape()
    }
}

/// What becomes of the file an action read, once the whole rule succeeded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, forgeconf::Config)]
#[config(rename_all = "lowercase")]
pub enum Original {
    /// It stays where it is; rocas remembers not to handle it again.
    #[default]
    Keep,
    Trash,
    Delete,
}
