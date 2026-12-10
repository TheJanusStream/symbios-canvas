//! The messages between the symbios-canvas app and its command line.
//!
//! Every `canvas` command prints one JSON object, an [`Answer`]: `{"ok": true, "result": ...}` when it worked, or
//! `{"ok": false, "error": {...}}` with a [`Failure`] that says what went wrong and what to do next. The app and the
//! CLI both build on this crate, so they cannot disagree about the shape. The requests, the events and the item
//! kinds come with protocol v1 (docs/plan.md; issue #5).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The protocol version. The app and the CLI compare it when they meet and refuse each other, with a hint, when
/// they differ.
pub const PROTOCOL_VERSION: u32 = 1;

/// One command's answer: what the CLI prints, as one JSON object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(into = "Envelope", try_from = "Envelope")]
pub enum Answer {
    /// The command worked; this is its result.
    Done(Value),
    /// The command failed.
    Failed(Failure),
}

impl Answer {
    /// Whether the command worked. The CLI's exit code follows it: 0 when it did, 1 when it did not.
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Done(_))
    }
}

/// Why a command failed, and what to do about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    /// A stable name for the kind of failure, such as `unknown_command`, for an agent to match on.
    pub code: String,
    /// What went wrong.
    pub message: String,
    /// What to do next.
    pub hint: String,
}

/// The wire shape of an [`Answer`]: `ok`, and either `result` or `error`.
#[derive(Serialize, Deserialize)]
struct Envelope {
    ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<Failure>,
}

impl From<Answer> for Envelope {
    fn from(answer: Answer) -> Self {
        match answer {
            Answer::Done(result) => Self {
                ok: true,
                result: Some(result),
                error: None,
            },
            Answer::Failed(failure) => Self {
                ok: false,
                result: None,
                error: Some(failure),
            },
        }
    }
}

impl TryFrom<Envelope> for Answer {
    type Error = &'static str;

    fn try_from(envelope: Envelope) -> Result<Self, Self::Error> {
        match envelope {
            // A `null` result reads back as no result at all; both mean the command had nothing to say.
            Envelope {
                ok: true,
                result,
                error: None,
            } => Ok(Self::Done(result.unwrap_or(Value::Null))),
            Envelope {
                ok: false,
                result: None,
                error: Some(failure),
            } => Ok(Self::Failed(failure)),
            _ => Err(
                "an answer carries a result when `ok` is true and an error when it is false, never both",
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn failure() -> Failure {
        Failure {
            code: "unknown_command".into(),
            message: "this canvas has no command `draw`".into(),
            hint: "run `canvas help` for the commands it has".into(),
        }
    }

    #[test]
    fn a_done_answer_is_ok_carries_its_result_and_reads_back_the_same() {
        let answer = Answer::Done(json!({ "board": "plan", "revision": 3 }));
        let line = serde_json::to_string(&answer).unwrap();
        assert_eq!(
            line,
            r#"{"ok":true,"result":{"board":"plan","revision":3}}"#
        );
        assert_eq!(serde_json::from_str::<Answer>(&line).unwrap(), answer);
        assert!(answer.is_ok());
    }

    #[test]
    fn a_failed_answer_is_not_ok_carries_its_error_and_reads_back_the_same() {
        let answer = Answer::Failed(failure());
        let line = serde_json::to_string(&answer).unwrap();
        assert_eq!(
            line,
            r#"{"ok":false,"error":{"code":"unknown_command","message":"this canvas has no command `draw`","hint":"run `canvas help` for the commands it has"}}"#
        );
        assert_eq!(serde_json::from_str::<Answer>(&line).unwrap(), answer);
        assert!(!answer.is_ok());
    }

    #[test]
    fn a_null_result_reads_back_as_null() {
        let answer = Answer::Done(Value::Null);
        let line = serde_json::to_string(&answer).unwrap();
        assert_eq!(line, r#"{"ok":true,"result":null}"#);
        assert_eq!(serde_json::from_str::<Answer>(&line).unwrap(), answer);
    }

    #[test]
    fn an_answer_with_both_or_neither_of_result_and_error_is_refused() {
        let error = serde_json::to_value(failure()).unwrap();
        for wrong in [
            json!({ "ok": true, "error": error }),
            json!({ "ok": false }),
            json!({ "ok": false, "result": 1, "error": error }),
        ] {
            assert!(
                serde_json::from_value::<Answer>(wrong.clone()).is_err(),
                "{wrong} was accepted"
            );
        }
    }
}
