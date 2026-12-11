//! Content hashes: the names of the contents in the canvas's store.

use std::borrow::Borrow;
use std::fmt;
use std::io::{self, Read};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{Code, Failure};

/// The name of a content in the canvas's store: the first 128 bits of the BLAKE3 hash of its bytes, as 32 lowercase
/// hexadecimal digits. The same bytes have the same name on every side, so a client tells from its own files which
/// of them the store lacks (`content_has`), and an item names a content the store holds by it rather than carry its
/// bytes again.
///
/// The canvas names its store's files by it, so the rules leave no room for a path.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ContentHash(String);

impl ContentHash {
    /// How many hexadecimal digits a hash has: 128 bits.
    pub const DIGITS: usize = 32;

    /// The hash of `bytes`.
    pub fn of(bytes: &[u8]) -> Self {
        Self::from_blake3(&blake3::hash(bytes))
    }

    /// The hash of everything `reader` gives, read a piece at a time, so that a large file is never held whole.
    pub fn of_reader(mut reader: impl Read) -> io::Result<Self> {
        let mut hasher = blake3::Hasher::new();
        io::copy(&mut reader, &mut hasher)?;
        Ok(Self::from_blake3(&hasher.finalize()))
    }

    fn from_blake3(hash: &blake3::Hash) -> Self {
        Self(hash.to_hex()[..Self::DIGITS].to_owned())
    }

    /// `name` as a hash, if it is 32 lowercase hexadecimal digits.
    pub fn new(name: impl Into<String>) -> Result<Self, HashError> {
        let name = name.into();
        if let Some(bad) = name.chars().find(|c| !matches!(c, '0'..='9' | 'a'..='f')) {
            return Err(HashError::BadChar(bad));
        }
        // Every char is ASCII by now, so the length in bytes is the count of digits.
        if name.len() != Self::DIGITS {
            return Err(HashError::Length(name.len()));
        }
        Ok(Self(name))
    }

    /// The hash as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ContentHash {
    type Error = HashError;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::new(name)
    }
}

impl From<ContentHash> for String {
    fn from(hash: ContentHash) -> Self {
        hash.0
    }
}

impl FromStr for ContentHash {
    type Err = HashError;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::new(name)
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for ContentHash {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for ContentHash {
    fn borrow(&self) -> &str {
        &self.0
    }
}

/// Why a name is not a [`ContentHash`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HashError {
    /// The name holds this, which is neither a digit nor a lowercase letter from `a` to `f`.
    BadChar(char),
    /// The name has this many digits, not [`ContentHash::DIGITS`].
    Length(usize),
}

impl fmt::Display for HashError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let rule = "a content's hash is 32 lowercase hexadecimal digits";
        match self {
            Self::BadChar(c) => write!(f, "{rule}, without {c:?}"),
            Self::Length(length) => write!(f, "{rule}, not {length}"),
        }
    }
}

impl std::error::Error for HashError {}

/// A word on a command line that is not a hash.
impl From<HashError> for Failure {
    fn from(error: HashError) -> Self {
        Failure::new(
            Code::BadArguments,
            error.to_string(),
            "give a hash as `canvas content put` prints it, or as `canvas board get` shows an item's",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_bytes_have_the_same_name_of_128_bits_read_whole_or_in_pieces() {
        let hash = ContentHash::of(b"the plan");

        assert_eq!(hash.as_str().len(), ContentHash::DIGITS);
        assert_eq!(hash, ContentHash::of(b"the plan"));
        assert_ne!(hash, ContentHash::of(b"the plan."));
        assert_eq!(ContentHash::of_reader(&b"the plan"[..]).unwrap(), hash);
        // BLAKE3 of the empty input begins so; the name keeps its first 32 digits.
        assert_eq!(
            ContentHash::of(b"").as_str(),
            "af1349b9f5f9a1a6a0404dea36dcc949"
        );
        let large = vec![7_u8; 3 * 65_536 + 5];
        assert_eq!(
            ContentHash::of_reader(large.as_slice()).unwrap(),
            ContentHash::of(&large)
        );
    }

    #[test]
    fn only_32_lowercase_hexadecimal_digits_are_a_hash_and_a_path_never_is() {
        let hash = ContentHash::of(b"x");
        assert_eq!(ContentHash::new(hash.as_str()), Ok(hash.clone()));
        assert_eq!(hash.as_str().parse::<ContentHash>(), Ok(hash.clone()));
        let upper = hash.as_str().to_uppercase();
        let first_letter = upper.chars().find(char::is_ascii_alphabetic).unwrap();
        assert_eq!(
            ContentHash::new(upper),
            Err(HashError::BadChar(first_letter))
        );
        assert_eq!(
            ContentHash::new(&hash.as_str()[1..]),
            Err(HashError::Length(31))
        );
        assert_eq!(ContentHash::new(""), Err(HashError::Length(0)));
        for path in ["../../etc/passwd", "/", "a/b", "g"] {
            assert!(matches!(ContentHash::new(path), Err(HashError::BadChar(_))));
        }
    }

    #[test]
    fn a_hash_is_a_json_string_and_a_bad_one_does_not_read() {
        let hash = ContentHash::of(b"x");
        let written = serde_json::to_string(&hash).unwrap();
        assert_eq!(written, format!("\"{hash}\""));
        assert_eq!(serde_json::from_str::<ContentHash>(&written).unwrap(), hash);
        let error = serde_json::from_str::<ContentHash>(r#""5e1f""#).unwrap_err();
        assert!(error.to_string().contains("32 lowercase"), "{error}");
        assert!(serde_json::from_str::<ContentHash>("7").is_err());
        let failure = Failure::from(HashError::Length(4));
        assert_eq!(failure.code, Code::BadArguments);
        assert!(
            failure.hint.contains("canvas content put"),
            "{}",
            failure.hint
        );
    }
}
