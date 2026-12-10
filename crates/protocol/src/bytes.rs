//! Bytes inside a message: base64 on the wire.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Bytes that travel inside a message, written as standard base64 with padding (RFC 4648): an image's file going
/// to the canvas, a snapshot's PNG coming back.
///
/// Carrying them keeps the app away from the client's files: it never reads or writes a path a client names, and a
/// file read from stdin travels the same way as one read from disk.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Bytes(pub Vec<u8>);

impl Bytes {
    /// The bytes.
    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }

    /// How many bytes there are.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<Vec<u8>> for Bytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }
}

impl From<Bytes> for Vec<u8> {
    fn from(bytes: Bytes) -> Self {
        bytes.0
    }
}

/// Only the length: an image's bytes in a log or a failed assertion would bury what is being looked for.
impl fmt::Debug for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Bytes({} bytes)", self.0.len())
    }
}

impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(Base64Visitor)
    }
}

/// Reads base64 text, borrowed where the format allows it, so that a large file is not copied once more first.
struct Base64Visitor;

impl Visitor<'_> for Base64Visitor {
    type Value = Bytes;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("bytes as standard base64 with padding")
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<Bytes, E> {
        STANDARD.decode(text).map(Bytes).map_err(|error| {
            E::custom(format_args!(
                "bytes are standard base64 with padding: {error}"
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_are_standard_padded_base64_and_read_back_the_same() {
        for (raw, text) in [
            (&b""[..], r#""""#),
            (b"f", r#""Zg==""#),
            (b"fo", r#""Zm8=""#),
            (b"foo", r#""Zm9v""#),
            (&[0xff, 0xfe, 0x00, 0x3e, 0x3f][..], r#""//4APj8=""#),
        ] {
            let bytes = Bytes(raw.to_vec());
            assert_eq!(serde_json::to_string(&bytes).unwrap(), text);
            assert_eq!(serde_json::from_str::<Bytes>(text).unwrap(), bytes);
        }
    }

    #[test]
    fn text_that_is_not_padded_standard_base64_does_not_read() {
        for text in [r#""Zg""#, r#""-_8=""#, r#""Zm9v!""#, "[1, 2]", "12"] {
            assert!(
                serde_json::from_str::<Bytes>(text).is_err(),
                "{text} was read"
            );
        }
    }

    #[test]
    fn debug_shows_the_length_and_not_the_bytes() {
        assert_eq!(format!("{:?}", Bytes(vec![7; 3000])), "Bytes(3000 bytes)");
    }
}
