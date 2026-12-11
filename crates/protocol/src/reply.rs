//! Results: what each request answers when it works, as the `result` of a done [`Answer`](crate::Answer).

use serde::{Deserialize, Serialize};

use crate::{Bytes, ContentHash, Event, HeldItem, Id, Node, State};

/// What `status` answers. `app` and `protocol` keep their names and meanings in every version, since `status` is
/// answered whatever the version. The other fields may change in a later version: they read as 0 when a canvas
/// leaves them out, and fields a canvas adds are passed over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// The canvas app's version.
    pub app: String,
    /// The protocol version the canvas speaks.
    pub protocol: u32,
    /// How long the canvas has been running, in seconds.
    #[serde(default)]
    pub uptime_secs: u64,
    /// How many sessions have boards on the canvas.
    #[serde(default)]
    pub sessions: u32,
    /// How many boards the canvas holds.
    #[serde(default)]
    pub boards: u32,
    /// The canvas's process id, for a person who has to end a canvas that no longer answers.
    #[serde(default)]
    pub pid: u32,
}

/// What `board_new` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardCreated {
    /// The board.
    pub board: Id,
    /// Its revision now.
    pub revision: u64,
    /// Whether the board is new; false when the session had it already and it took the new title.
    pub created: bool,
}

/// What `board_apply` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardApplied {
    /// The board.
    pub board: Id,
    /// Its revision now: 1 for a board the document made, one more when it changed one, and the revision as it was
    /// when nothing changed.
    pub revision: u64,
    /// Whether the document made the board, which the session did not have.
    pub created: bool,
    /// Whether the document changed the board, and so made a revision: false when the board was already what it
    /// says.
    pub changed: bool,
}

/// What `board_patch` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardPatched {
    /// The board.
    pub board: Id,
    /// Its revision now: one more when the patch changed it, and the revision as it was when nothing changed.
    pub revision: u64,
    /// Whether the patch changed the board, and so made a revision: false when its changes left the board as it
    /// was.
    pub changed: bool,
}

/// What `board_list` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardList {
    /// The boards, in the order their tabs stand.
    pub boards: Vec<BoardSummary>,
}

/// One board in a [`BoardList`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardSummary {
    /// The board's id in its session.
    pub board: Id,
    /// The session the board belongs to.
    pub session: Id,
    /// The title on its tab.
    pub title: String,
    /// Its latest revision.
    pub revision: u64,
    /// How many items it holds.
    pub items: u32,
}

/// What `board_get` answers: a board at one revision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Board {
    /// The board's id in its session.
    pub board: Id,
    /// The session the board belongs to.
    pub session: Id,
    /// The title on its tab.
    pub title: String,
    /// The revision this is.
    pub revision: u64,
    /// Its layout; `null` for the default, one column.
    #[serde(default)]
    pub layout: Option<Node>,
    /// Its items, in the order they were put.
    pub items: Vec<HeldItem>,
    /// The names of its state that its document declares at this revision, each with its starting value as declared,
    /// not the value it has now, which `state_get` reads; left out when it declares none.
    #[serde(default, skip_serializing_if = "State::is_empty")]
    pub state: State,
}

/// What `board_remove` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardRemoved {
    /// The board.
    pub board: Id,
    /// Whether there was a board to remove.
    pub removed: bool,
}

/// What `board_show` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardShown {
    /// The board whose tab is now in front.
    pub board: Id,
}

/// What `item_put` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemWritten {
    /// The board.
    pub board: Id,
    /// The item.
    pub item: Id,
    /// The board's revision now.
    pub revision: u64,
    /// Whether an item of that id was there before, and is replaced.
    pub replaced: bool,
}

/// What `item_remove` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemRemoved {
    /// The board.
    pub board: Id,
    /// The item.
    pub item: Id,
    /// The board's revision now, which a remove of nothing leaves as it was.
    pub revision: u64,
    /// Whether there was an item to remove.
    pub removed: bool,
}

/// What `layout_set` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutWritten {
    /// The board.
    pub board: Id,
    /// The board's revision now.
    pub revision: u64,
}

/// What `state_get` answers: the values of a board's state now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateRead {
    /// The board.
    pub board: Id,
    /// The values asked for, or every value the board holds, in the order of their names.
    pub state: State,
}

/// What `state_set` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateWritten {
    /// The board.
    pub board: Id,
    /// Whether a value changed: one set to the value it has already changes nothing, and nothing is written.
    pub changed: bool,
}

/// What `content_put` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentKept {
    /// The content's hash, by which an item names it.
    pub hash: ContentHash,
    /// Its length in bytes.
    pub size: u64,
}

/// What `content_has` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentLacking {
    /// The hashes asked about that the store lacks, each once, in the order they were asked: those to send with
    /// `content_put` before an item names them.
    pub lacking: Vec<ContentHash>,
}

/// What `snapshot` answers: the picture itself, which the command line writes where the agent asked. The canvas
/// keeps no copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotTaken {
    /// The PNG file's bytes.
    pub png: Bytes,
    /// Its width in pixels.
    pub width: u32,
    /// Its height in pixels.
    pub height: u32,
    /// The board's revision the picture shows.
    pub revision: u64,
}

/// What the command line prints for `snapshot`, in place of the canvas's [`SnapshotTaken`]: it writes the picture
/// to a file and names the file, so that an agent's context never carries the picture's bytes. Every other answer
/// the command line prints as the canvas wrote it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotSaved {
    /// The file the picture was written to, as an absolute path.
    pub path: String,
    /// Its width in pixels.
    pub width: u32,
    /// Its height in pixels.
    pub height: u32,
    /// The board's revision the picture shows.
    pub revision: u64,
}

/// What `events` answers. Like an [`Event`], it serializes and never deserializes.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EventPage {
    /// The session's events after `since`, oldest first.
    pub events: Vec<Event>,
    /// What to pass as `since` next time: the last event's `seq`, or `since` itself when there was none. A `since`
    /// past the newest event reads as 0 ([`Request::Events`](crate::Request::Events)), and `next` follows it.
    pub next: u64,
    /// How many of the session's events after `since` the log dropped unread, as it keeps only the newest.
    pub dropped: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Answer, HeldContent, Part, StateValue};
    use serde_json::json;

    fn id(name: &str) -> Id {
        Id::new(name).unwrap()
    }

    fn round_trip<T>(result: &T, wire: serde_json::Value)
    where
        T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
    {
        assert_eq!(serde_json::to_value(result).unwrap(), wire);
        assert_eq!(&serde_json::from_value::<T>(wire).unwrap(), result);
    }

    #[test]
    fn every_result_reads_back_the_same() {
        round_trip(
            &Status {
                app: "0.1.0".into(),
                protocol: 1,
                uptime_secs: 3600,
                sessions: 2,
                boards: 5,
                pid: 4242,
            },
            json!({ "app": "0.1.0", "protocol": 1, "uptime_secs": 3600, "sessions": 2, "boards": 5, "pid": 4242 }),
        );
        round_trip(
            &BoardCreated {
                board: id("plan"),
                revision: 1,
                created: true,
            },
            json!({ "board": "plan", "revision": 1, "created": true }),
        );
        round_trip(
            &BoardApplied {
                board: id("plan"),
                revision: 4,
                created: false,
                changed: false,
            },
            json!({ "board": "plan", "revision": 4, "created": false, "changed": false }),
        );
        round_trip(
            &BoardList {
                boards: vec![BoardSummary {
                    board: id("plan"),
                    session: id("s1"),
                    title: "The plan".into(),
                    revision: 4,
                    items: 3,
                }],
            },
            json!({ "boards": [{ "board": "plan", "session": "s1", "title": "The plan", "revision": 4, "items": 3 }] }),
        );
        round_trip(
            &Board {
                board: id("plan"),
                session: id("s1"),
                title: "The plan".into(),
                revision: 4,
                layout: Some(Node::new(Part::Item(id("intro")))),
                items: vec![HeldItem {
                    id: id("intro"),
                    title: None,
                    caption: None,
                    content: HeldContent::Text {
                        hash: "5e1f".into(),
                        size: 5,
                    },
                }],
                state: State::from([(id("bpm"), StateValue::Number(90.0))]),
            },
            json!({
                "board": "plan",
                "session": "s1",
                "title": "The plan",
                "revision": 4,
                "layout": { "item": "intro" },
                "items": [{ "id": "intro", "content": { "kind": "text", "hash": "5e1f", "size": 5 } }],
                "state": { "bpm": 90 }
            }),
        );
        round_trip(
            &BoardRemoved {
                board: id("plan"),
                removed: false,
            },
            json!({ "board": "plan", "removed": false }),
        );
        round_trip(
            &BoardShown { board: id("plan") },
            json!({ "board": "plan" }),
        );
        round_trip(
            &ItemWritten {
                board: id("plan"),
                item: id("intro"),
                revision: 5,
                replaced: true,
            },
            json!({ "board": "plan", "item": "intro", "revision": 5, "replaced": true }),
        );
        round_trip(
            &ItemRemoved {
                board: id("plan"),
                item: id("intro"),
                revision: 6,
                removed: true,
            },
            json!({ "board": "plan", "item": "intro", "revision": 6, "removed": true }),
        );
        round_trip(
            &LayoutWritten {
                board: id("plan"),
                revision: 7,
            },
            json!({ "board": "plan", "revision": 7 }),
        );
        round_trip(
            &StateRead {
                board: id("plan"),
                state: State::from([
                    (id("bpm"), StateValue::Number(90.0)),
                    (id("key"), StateValue::Text("Am".into())),
                    (id("playing"), StateValue::Bool(false)),
                    (id("swing"), StateValue::Number(0.5)),
                ]),
            },
            json!({ "board": "plan", "state": { "bpm": 90, "key": "Am", "playing": false, "swing": 0.5 } }),
        );
        round_trip(
            &StateWritten {
                board: id("plan"),
                changed: true,
            },
            json!({ "board": "plan", "changed": true }),
        );
        let hash = ContentHash::of(b"the plan");
        round_trip(
            &ContentKept {
                hash: hash.clone(),
                size: 8,
            },
            json!({ "hash": hash, "size": 8 }),
        );
        round_trip(
            &ContentLacking {
                lacking: vec![hash.clone()],
            },
            json!({ "lacking": [hash] }),
        );
        round_trip(
            &SnapshotTaken {
                png: Bytes(b"\x89PNG".to_vec()),
                width: 640,
                height: 400,
                revision: 7,
            },
            json!({ "png": "iVBORw==", "width": 640, "height": 400, "revision": 7 }),
        );
        round_trip(
            &SnapshotSaved {
                path: "/home/me/plan.png".into(),
                width: 640,
                height: 400,
                revision: 7,
            },
            json!({ "path": "/home/me/plan.png", "width": 640, "height": 400, "revision": 7 }),
        );
    }

    #[test]
    fn a_status_from_a_canvas_of_another_version_still_reads() {
        let later = json!({ "app": "0.9.0", "protocol": 2, "boards": 4, "queues": 1 });
        assert_eq!(
            serde_json::from_value::<Status>(later).unwrap(),
            Status {
                app: "0.9.0".into(),
                protocol: 2,
                uptime_secs: 0,
                sessions: 0,
                boards: 4,
                pid: 0,
            }
        );
    }

    #[test]
    fn a_board_without_a_layout_says_so_with_null() {
        let board = Board {
            board: id("plan"),
            session: id("s1"),
            title: "The plan".into(),
            revision: 1,
            layout: None,
            items: vec![],
            state: State::new(),
        };
        assert_eq!(serde_json::to_value(&board).unwrap()["layout"], json!(null));
        assert_eq!(
            serde_json::to_value(&board).unwrap().get("state"),
            None,
            "a board whose document declares no state leaves it out"
        );
    }

    #[test]
    fn a_result_becomes_the_answer_the_command_line_prints() {
        let answer = Answer::done(LayoutWritten {
            board: id("plan"),
            revision: 7,
        });
        assert_eq!(
            serde_json::to_string(&answer).unwrap(),
            r#"{"ok":true,"result":{"board":"plan","revision":7}}"#
        );
    }
}
