//! Ids: the names of sessions, boards and items.

use std::borrow::Borrow;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{Code, Failure};

/// The name of a session, a board or an item: 1 to 64 ASCII letters, digits, `-` and `_`, starting with a letter
/// or a digit. Case counts: `Plan` and `plan` are two names.
///
/// An agent chooses its ids, so that running a command twice leaves the same board. Ids also name files on the
/// canvas's disk, so the rules leave no room for a path: no `/`, no `.`, nothing that starts hidden.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Id(String);

impl Id {
    /// The longest an id may be, in bytes.
    pub const MAX_LEN: usize = 64;

    /// `name` as an id, if it keeps the rules.
    pub fn new(name: impl Into<String>) -> Result<Self, IdError> {
        let name = name.into();
        let mut chars = name.chars();
        match chars.next() {
            None => return Err(IdError::Empty),
            Some(first) if !first.is_ascii_alphanumeric() => return Err(IdError::BadStart(first)),
            Some(_) => {}
        }
        if let Some(bad) = chars.find(|c| !(c.is_ascii_alphanumeric() || *c == '-' || *c == '_')) {
            return Err(IdError::BadChar(bad));
        }
        // Every char is ASCII by now, so the length in bytes is the length in chars.
        if name.len() > Self::MAX_LEN {
            return Err(IdError::TooLong(name.len()));
        }
        Ok(Self(name))
    }

    /// The id as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Id {
    type Error = IdError;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::new(name)
    }
}

impl From<Id> for String {
    fn from(id: Id) -> Self {
        id.0
    }
}

impl FromStr for Id {
    type Err = IdError;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::new(name)
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for Id {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for Id {
    fn borrow(&self) -> &str {
        &self.0
    }
}

/// Why a name is not an [`Id`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdError {
    /// The name is empty.
    Empty,
    /// The name is longer than [`Id::MAX_LEN`]; this many bytes.
    TooLong(usize),
    /// The name starts with this, not with a letter or a digit.
    BadStart(char),
    /// The name holds this, which is not an ASCII letter, a digit, `-` or `_`.
    BadChar(char),
}

impl fmt::Display for IdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "an id cannot be empty"),
            Self::TooLong(len) => write!(f, "an id is at most {} bytes, not {len}", Id::MAX_LEN),
            Self::BadStart(c) => write!(f, "an id starts with a letter or a digit, not {c:?}"),
            Self::BadChar(c) => write!(
                f,
                "an id holds only ASCII letters, digits, `-` and `_`, not {c:?}"
            ),
        }
    }
}

impl std::error::Error for IdError {}

impl From<IdError> for Failure {
    fn from(error: IdError) -> Self {
        Failure::new(
            Code::BadId,
            error.to_string(),
            "name sessions, boards and items with 1 to 64 ASCII letters, digits, `-` and `_`, starting with a \
             letter or a digit",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_keep_the_rules_are_ids() {
        let longest = "a".repeat(Id::MAX_LEN);
        for name in [
            "plan",
            "Plan-2",
            "fig_3",
            "0",
            "4f9c2e1a-77b0-4c1e-9d55-2f8e6b1d0c3a",
            longest.as_str(),
        ] {
            let id = Id::new(name).unwrap();
            assert_eq!(id.as_str(), name);
            assert_eq!(name.parse::<Id>().unwrap(), id);
        }
    }

    #[test]
    fn names_that_break_the_rules_are_refused_with_the_rule_they_break() {
        assert_eq!(Id::new(""), Err(IdError::Empty));
        assert_eq!(Id::new("a".repeat(65)), Err(IdError::TooLong(65)));
        for (name, start) in [(".hidden", '.'), ("-flag", '-'), ("_x", '_'), ("ü", 'ü')] {
            assert_eq!(Id::new(name), Err(IdError::BadStart(start)), "{name}");
        }
        for (name, bad) in [
            ("a/b", '/'),
            ("a.json", '.'),
            ("a b", ' '),
            ("plän", 'ä'),
            ("a\nb", '\n'),
        ] {
            assert_eq!(Id::new(name), Err(IdError::BadChar(bad)), "{name}");
        }
    }

    #[test]
    fn a_path_is_never_an_id() {
        for path in ["..", "../boards", "/etc/passwd", "a/../b", "~", "C:\\x"] {
            assert!(Id::new(path).is_err(), "{path} was taken as an id");
        }
    }

    #[test]
    fn an_id_is_a_json_string_and_a_bad_one_does_not_read() {
        let id = Id::new("plan").unwrap();
        assert_eq!(serde_json::to_string(&id).unwrap(), r#""plan""#);
        assert_eq!(serde_json::from_str::<Id>(r#""plan""#).unwrap(), id);
        let error = serde_json::from_str::<Id>(r#""a/b""#).unwrap_err();
        assert!(error.to_string().contains("not '/'"), "{error}");
        assert!(serde_json::from_str::<Id>("7").is_err());
    }

    #[test]
    fn a_bad_id_becomes_a_failure_with_the_rules_as_its_hint() {
        let failure = Failure::from(IdError::BadChar('/'));
        assert_eq!(failure.code, Code::BadId);
        assert!(failure.hint.contains("1 to 64"), "{}", failure.hint);
    }
}
