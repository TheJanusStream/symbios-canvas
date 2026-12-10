//! Events: what the person did on a board, as the canvas tells the board's session.

use serde::Serialize;

use crate::Id;

/// Something the person did on a board, numbered: what `events` answers.
///
/// ```json
/// {"seq": 42, "time": 1765400000, "session": "s1", "board": "plan", "kind": "select", "payload": {"item": "before"}}
/// ```
///
/// Only the canvas writes events, from what the person does in its window. The type serializes and never
/// deserializes, so no request can carry one, and no client can make up something the person did: a request type
/// holding an event would not compile. The app keeps its log on disk in a form of its own that it reads back, so
/// this one stays out of reach of anything that reads.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Event {
    /// The event's number: increasing from 1 over the log's whole life, across restarts.
    pub seq: u64,
    /// When it happened, in seconds since the Unix epoch.
    pub time: u64,
    /// The session whose board it happened on.
    pub session: Id,
    /// The board.
    pub board: Id,
    /// What happened: its `kind`, and the kind's `payload`.
    #[serde(flatten)]
    pub what: EventKind,
}

/// What the person did, by `kind`, with the kind's `payload`. The person's channels arrive with milestone M2
/// (docs/plan.md), and may grow before the first release.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub enum EventKind {
    /// The person picked an item.
    Select {
        /// The item.
        item: Id,
    },
    /// The person pointed at a spot on an item, in the item's own units: pixels of the stored image, values of a
    /// chart.
    Point {
        /// The item.
        item: Id,
        /// Across, from the left.
        x: f64,
        /// Down, from the top.
        y: f64,
    },
    /// The person wrote a note, on an item or on the board.
    Note {
        /// The item it is on; the board when not given.
        #[serde(skip_serializing_if = "Option::is_none")]
        item: Option<Id>,
        /// What the person wrote.
        text: String,
    },
    /// The person answered a question an agent put.
    Answer {
        /// The question's id.
        question: Id,
        /// The choice the person made, or the words the person wrote.
        answer: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(seq: u64, what: EventKind) -> Event {
        Event {
            seq,
            time: 1_765_400_000,
            session: Id::new("s1").unwrap(),
            board: Id::new("plan").unwrap(),
            what,
        }
    }

    fn item(name: &str) -> Id {
        Id::new(name).unwrap()
    }

    #[test]
    fn an_event_is_flat_with_its_kind_and_payload() {
        let head = |seq: u64| json!({ "seq": seq, "time": 1_765_400_000, "session": "s1", "board": "plan" });
        for (seq, what, kind, payload) in [
            (
                1,
                EventKind::Select {
                    item: item("before"),
                },
                "select",
                json!({ "item": "before" }),
            ),
            (
                2,
                EventKind::Point {
                    item: item("before"),
                    x: 412.0,
                    y: 96.5,
                },
                "point",
                json!({ "item": "before", "x": 412.0, "y": 96.5 }),
            ),
            (
                3,
                EventKind::Note {
                    item: None,
                    text: "Less shine, please.".into(),
                },
                "note",
                json!({ "text": "Less shine, please." }),
            ),
            (
                4,
                EventKind::Answer {
                    question: item("which"),
                    answer: "after".into(),
                },
                "answer",
                json!({ "question": "which", "answer": "after" }),
            ),
        ] {
            let mut wire = head(seq);
            wire["kind"] = json!(kind);
            wire["payload"] = payload;
            assert_eq!(serde_json::to_value(event(seq, what)).unwrap(), wire);
        }
    }
}
