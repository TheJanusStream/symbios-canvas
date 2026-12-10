//! Requests: what a client asks of the canvas, and the line that carries it.

use std::fmt;
use std::str::FromStr;

use serde::de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

use crate::{
    Code, Failure, Id, Item, MAX_LINE_BYTES, MAX_SMALL_LINE_BYTES, Node, PROTOCOL_VERSION,
};

/// One request with what surrounds it: the line a client writes to the socket.
///
/// ```json
/// {"protocol": 1, "session": "a1", "request": {"command": "board_new", "board": "plan", "title": "The plan"}}
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    /// The protocol version the client speaks: the [`PROTOCOL_VERSION`] of its build.
    pub protocol: u32,
    /// The agent session the request comes from. A session reaches only its own boards and their events. Every
    /// request names one but `status`, `stop` and `board_list` with `all` ([`Request::needs_session`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<Id>,
    /// What the client asks.
    pub request: Request,
}

impl Call {
    /// A call from this build, which speaks [`PROTOCOL_VERSION`].
    pub fn new(session: Option<Id>, request: Request) -> Self {
        Self {
            protocol: PROTOCOL_VERSION,
            session,
            request,
        }
    }

    /// The session the request comes from, or the failure that says it needs one and came without.
    pub fn require_session(&self) -> Result<&Id, Failure> {
        self.session.as_ref().ok_or_else(|| {
            Failure::new(
                Code::SessionRequired,
                format!(
                    "`{}` needs a session, and the request names none",
                    self.request.command()
                ),
                "pass --session with a name for this agent session, or set CANVAS_SESSION",
            )
        })
    }
}

/// What a client asks of the canvas, named by its `command`. Each one's result is the type its line names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    /// The canvas's versions, how long it has run, and how many sessions and boards it holds:
    /// [`Status`](crate::Status). Answered whatever the protocol version: [`read_call`] reads it from the version
    /// and the command alone, and passes over whatever else the line holds.
    Status,
    /// End the canvas; its boards stay on disk. The result is `null`. Read as `status` is, whatever the version.
    Stop,
    /// Make a board, or give the session's board of that id a new title: [`BoardCreated`](crate::BoardCreated).
    BoardNew {
        /// The board's id in its session.
        board: Id,
        /// The title on the board's tab.
        title: String,
    },
    /// The session's boards, or with `all` every board with its session: [`BoardList`](crate::BoardList).
    BoardList {
        /// Every session's boards rather than the session's own.
        #[serde(default, skip_serializing_if = "is_false")]
        all: bool,
    },
    /// A board, at its latest revision or at `revision`: [`Board`](crate::Board).
    BoardGet {
        /// The board.
        board: Id,
        /// The revision to read back; the latest when not given.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<u64>,
    },
    /// Remove a board: [`BoardRemoved`](crate::BoardRemoved). Removing one that is not there is no failure.
    BoardRemove {
        /// The board.
        board: Id,
    },
    /// Bring the board's tab to the front inside the canvas and mark it, without raising the window over the
    /// person's work: [`BoardShown`](crate::BoardShown).
    BoardShow {
        /// The board.
        board: Id,
    },
    /// Put an item on a board, replacing the item of the same id, which keeps its place:
    /// [`ItemWritten`](crate::ItemWritten).
    ItemPut {
        /// The board.
        board: Id,
        /// The item, with its content.
        item: Item,
    },
    /// Remove an item from a board: [`ItemRemoved`](crate::ItemRemoved). The layout loses it too, with any row or
    /// column it leaves empty ([`Node::without_item`]). Removing one that is not there is no failure.
    ItemRemove {
        /// The board.
        board: Id,
        /// The item's id.
        item: Id,
    },
    /// Set a board's layout, or with none go back to the default, one column:
    /// [`LayoutWritten`](crate::LayoutWritten).
    LayoutSet {
        /// The board.
        board: Id,
        /// The layout; `null` or absent for the default.
        #[serde(default)]
        layout: Option<Node>,
    },
    /// Render a board, or one item of it, off screen to a PNG: [`SnapshotTaken`](crate::SnapshotTaken).
    Snapshot {
        /// The board.
        board: Id,
        /// The one item to render; the whole board when not given.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<Id>,
        /// The picture's size; the canvas's own when not given.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<Size>,
    },
    /// The session's events after `since`, waiting up to `wait_secs` for one when there are none:
    /// [`EventPage`](crate::EventPage).
    Events {
        /// The last event already seen, as the previous page's `next` gave it; 0 for all. A `since` past the
        /// newest event, which a client can hold only when the canvas's log was cleared, reads as 0, so that no
        /// event is missed.
        #[serde(default)]
        since: u64,
        /// How long to wait for an event when there is none, in seconds, up to
        /// [`MAX_WAIT_SECS`](crate::MAX_WAIT_SECS); 0 answers at once.
        #[serde(default)]
        wait_secs: u32,
    },
}

impl Request {
    /// The request's name, as `command` carries it.
    pub fn command(&self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Stop => "stop",
            Self::BoardNew { .. } => "board_new",
            Self::BoardList { .. } => "board_list",
            Self::BoardGet { .. } => "board_get",
            Self::BoardRemove { .. } => "board_remove",
            Self::BoardShow { .. } => "board_show",
            Self::ItemPut { .. } => "item_put",
            Self::ItemRemove { .. } => "item_remove",
            Self::LayoutSet { .. } => "layout_set",
            Self::Snapshot { .. } => "snapshot",
            Self::Events { .. } => "events",
        }
    }

    /// Whether the request needs a session: all but `status`, `stop` and `board_list` with `all`.
    pub fn needs_session(&self) -> bool {
        !matches!(
            self,
            Self::Status | Self::Stop | Self::BoardList { all: true }
        )
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// A snapshot's size in pixels; written `1280x800` on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Size {
    /// The width.
    pub width: u32,
    /// The height.
    pub height: u32,
}

impl Size {
    /// The least a side may be, in pixels.
    pub const MIN: u32 = 16;
    /// The most a side may be, in pixels. A snapshot's PNG travels in its answer, so one whose file would still
    /// pass [`MAX_CONTENT_BYTES`](crate::MAX_CONTENT_BYTES) is refused with [`Code::TooLarge`].
    pub const MAX: u32 = 4096;

    /// Whether both sides lie within [`Size::MIN`] and [`Size::MAX`].
    pub fn check(&self) -> Result<(), Failure> {
        let range = Self::MIN..=Self::MAX;
        if range.contains(&self.width) && range.contains(&self.height) {
            return Ok(());
        }
        Err(Failure::new(
            Code::BadContent,
            format!("a snapshot of {self} is out of range"),
            format!("give each side {} to {} pixels", Self::MIN, Self::MAX),
        ))
    }
}

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}x{}", self.width, self.height)
    }
}

impl FromStr for Size {
    type Err = Failure;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        // Digits only: a `u32` would also read from `+800`.
        let read = |side: &str| {
            if side.bytes().all(|byte| byte.is_ascii_digit()) {
                side.parse::<u32>().ok()
            } else {
                None
            }
        };
        match text.split_once('x') {
            Some((width, height)) => match (read(width), read(height)) {
                (Some(width), Some(height)) => Ok(Self { width, height }),
                _ => Err(bad_size(text)),
            },
            None => Err(bad_size(text)),
        }
    }
}

fn bad_size(text: &str) -> Failure {
    Failure::new(
        Code::BadArguments,
        format!("`{text}` is not a size"),
        "write a size as WIDTHxHEIGHT in pixels, such as 1280x800",
    )
}

/// Reads one call line as the canvas reads it: the version and the command first, then the rest.
///
/// - `status` and `stop` are read from the version and the command alone, in every version, and whatever else the
///   line holds is passed over: so a client of any build can see the canvas and stop it.
/// - Any other call in another protocol version is refused with [`Code::ProtocolMismatch`] before the rest of it is
///   read, since its shape may be one this build does not know.
/// - A line past [`MAX_LINE_BYTES`] is refused with [`Code::TooLarge`], and so is one past
///   [`MAX_SMALL_LINE_BYTES`] unless it is an `item_put`, the one call that carries content. An `item_put` is read
///   straight into place, without the intermediate copy of the whole line that reading a [`Request`] makes, and a
///   table in it past its caps is refused with [`Code::TooLarge`] where reading passes them.
/// - A line that does not read is refused with [`Code::BadRequest`].
pub fn read_call(line: &str) -> Result<Call, Failure> {
    if line.len() > MAX_LINE_BYTES {
        return Err(Failure::new(
            Code::TooLarge,
            format!(
                "the request holds {} bytes, past the cap of {MAX_LINE_BYTES}",
                line.len()
            ),
            "send less at once: an item's content is at most 16 MiB",
        ));
    }
    // An array would read as the fields in order, which no client means.
    if !line.trim_start().starts_with('{') {
        return Err(bad_request("the request is not a JSON object".into()));
    }
    let probe: Probe =
        serde_json::from_str(line).map_err(|error| bad_request(error.to_string()))?;
    let protocol = match probe.protocol {
        Probed::Absent => return Err(bad_request("the request has no `protocol`".into())),
        Probed::Number(number) => u32::try_from(number).ok(),
        _ => None,
    }
    .ok_or_else(|| {
        bad_request(format!(
            "`protocol` is a version number such as {PROTOCOL_VERSION}, not {}",
            probe.protocol.describe()
        ))
    })?;
    let command = match probe.request {
        Probed::Object(command) => command,
        _ => None,
    };
    match command.as_deref() {
        Some("status") => return Ok(Call::new_in(protocol, Request::Status)),
        Some("stop") => return Ok(Call::new_in(protocol, Request::Stop)),
        _ => {}
    }
    if protocol != PROTOCOL_VERSION {
        return Err(Failure::protocol_mismatch(PROTOCOL_VERSION, protocol));
    }
    if command.as_deref() == Some("item_put") {
        let call: ItemPutCall = serde_json::from_str(line).map_err(|error| {
            crate::item::table_cap_failure(&error).unwrap_or_else(|| bad_request(error.to_string()))
        })?;
        return Ok(Call {
            protocol,
            session: call.session,
            request: Request::ItemPut {
                board: call.request.board,
                item: call.request.item,
            },
        });
    }
    if line.len() > MAX_SMALL_LINE_BYTES {
        return Err(Failure::new(
            Code::TooLarge,
            format!(
                "the request holds {} bytes, past the cap of {MAX_SMALL_LINE_BYTES} for a request that carries no \
                 content",
                line.len()
            ),
            "send less at once: only item_put carries content, and any other request is short",
        ));
    }
    serde_json::from_str(line).map_err(|error| bad_request(error.to_string()))
}

impl Call {
    /// A `status` or `stop` call as [`read_call`] reads it: the version and the request, no session.
    fn new_in(protocol: u32, request: Request) -> Self {
        Self {
            protocol,
            session: None,
            request,
        }
    }
}

fn bad_request(message: String) -> Failure {
    Failure::new(
        Code::BadRequest,
        format!("the canvas could not read the request: {message}"),
        "write requests as docs/protocol.md shows them, or use the canvas command, which writes them for you",
    )
}

/// What [`read_call`] reads first: the version and the command's name. Everything else is passed over unread,
/// whatever its shape, as a line of another version may hold shapes this build does not know.
#[derive(Deserialize)]
struct Probe {
    #[serde(default)]
    protocol: Probed,
    #[serde(default)]
    request: Probed,
}

/// One value as the probe reads it. A whole number and a string are kept, and so is an object's `command` when it
/// is a string; anything else is passed over and only named, so that reading a shape this build does not know
/// holds nothing in memory.
#[derive(Debug, Default, PartialEq)]
enum Probed {
    /// Not there.
    #[default]
    Absent,
    /// A whole number, at least 0.
    Number(u64),
    /// A string.
    Text(String),
    /// An object, with its `command` when that is a string.
    Object(Option<String>),
    /// Anything else, named for a message: `-1`, `1.5`, `true`, `null`, `an array`.
    Other(String),
}

impl Probed {
    /// The value named for a message, without repeating a string or an object, which may be long.
    fn describe(&self) -> String {
        match self {
            Self::Absent => "nothing".into(),
            Self::Number(number) => number.to_string(),
            Self::Text(_) => "a string".into(),
            Self::Object(_) => "an object".into(),
            Self::Other(what) => what.clone(),
        }
    }
}

impl<'de> Deserialize<'de> for Probed {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ProbedVisitor)
    }
}

struct ProbedVisitor;

impl<'de> Visitor<'de> for ProbedVisitor {
    type Value = Probed;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any JSON value")
    }

    fn visit_u64<E: de::Error>(self, number: u64) -> Result<Probed, E> {
        Ok(Probed::Number(number))
    }

    fn visit_i64<E: de::Error>(self, number: i64) -> Result<Probed, E> {
        Ok(
            u64::try_from(number)
                .map_or_else(|_| Probed::Other(number.to_string()), Probed::Number),
        )
    }

    fn visit_f64<E: de::Error>(self, number: f64) -> Result<Probed, E> {
        // Debug keeps the point, so that 1.0 is not named 1.
        Ok(Probed::Other(format!("{number:?}")))
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Probed, E> {
        Ok(Probed::Other(value.to_string()))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Probed, E> {
        Ok(Probed::Other("null".into()))
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<Probed, E> {
        Ok(Probed::Text(text.to_owned()))
    }

    fn visit_string<E: de::Error>(self, text: String) -> Result<Probed, E> {
        Ok(Probed::Text(text))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Probed, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Probed::Other("an array".into()))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Probed, A::Error> {
        let mut command = None;
        while let Some(key) = map.next_key::<String>()? {
            if key != "command" {
                map.next_value::<IgnoredAny>()?;
            } else if command.is_some() {
                return Err(de::Error::duplicate_field("command"));
            } else {
                command = Some(map.next_value::<Probed>()?);
            }
        }
        Ok(Probed::Object(match command {
            Some(Probed::Text(command)) => Some(command),
            _ => None,
        }))
    }
}

/// An `item_put` call, read on a path of its own. Read as a [`Request`], whose `command` may come after the
/// fields, the whole line would first be copied into an intermediate tree; this plain shape reads the content
/// straight into place. The probe has read `protocol` and `command` already.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemPutCall {
    #[serde(rename = "protocol")]
    _protocol: IgnoredAny,
    #[serde(default)]
    session: Option<Id>,
    request: ItemPutRequest,
}

/// The request of an [`ItemPutCall`].
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemPutRequest {
    #[serde(rename = "command")]
    _command: IgnoredAny,
    board: Id,
    item: Item,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Bytes, Content};
    use serde_json::{Value, json};

    fn id(name: &str) -> Id {
        Id::new(name).unwrap()
    }

    /// `status` and `stop` go without a session here, since the canvas reads them from the version and the command
    /// alone.
    fn round_trip(request: Request, wire: Value) {
        let session = (!matches!(request, Request::Status | Request::Stop)).then(|| id("s1"));
        let call = Call::new(session.clone(), request);
        let mut line = json!({ "protocol": PROTOCOL_VERSION, "request": wire });
        if let Some(session) = session {
            line["session"] = json!(session);
        }
        assert_eq!(serde_json::to_value(&call).unwrap(), line);
        assert_eq!(read_call(&line.to_string()).unwrap(), call);
    }

    #[test]
    fn every_request_is_one_tagged_object_and_reads_back_the_same() {
        round_trip(Request::Status, json!({ "command": "status" }));
        round_trip(Request::Stop, json!({ "command": "stop" }));
        round_trip(
            Request::BoardNew {
                board: id("plan"),
                title: "The plan".into(),
            },
            json!({ "command": "board_new", "board": "plan", "title": "The plan" }),
        );
        round_trip(
            Request::BoardList { all: false },
            json!({ "command": "board_list" }),
        );
        round_trip(
            Request::BoardList { all: true },
            json!({ "command": "board_list", "all": true }),
        );
        round_trip(
            Request::BoardGet {
                board: id("plan"),
                revision: Some(3),
            },
            json!({ "command": "board_get", "board": "plan", "revision": 3 }),
        );
        round_trip(
            Request::BoardRemove { board: id("plan") },
            json!({ "command": "board_remove", "board": "plan" }),
        );
        round_trip(
            Request::BoardShow { board: id("plan") },
            json!({ "command": "board_show", "board": "plan" }),
        );
        round_trip(
            Request::ItemPut {
                board: id("plan"),
                item: Item {
                    id: id("intro"),
                    title: None,
                    caption: None,
                    content: Content::Text {
                        text: "Hello".into(),
                    },
                },
            },
            json!({
                "command": "item_put",
                "board": "plan",
                "item": { "id": "intro", "content": { "kind": "text", "text": "Hello" } }
            }),
        );
        round_trip(
            Request::ItemRemove {
                board: id("plan"),
                item: id("intro"),
            },
            json!({ "command": "item_remove", "board": "plan", "item": "intro" }),
        );
        round_trip(
            Request::LayoutSet {
                board: id("plan"),
                layout: None,
            },
            json!({ "command": "layout_set", "board": "plan", "layout": null }),
        );
        round_trip(
            Request::Snapshot {
                board: id("plan"),
                item: Some(id("intro")),
                size: Some(Size {
                    width: 1280,
                    height: 800,
                }),
            },
            json!({
                "command": "snapshot",
                "board": "plan",
                "item": "intro",
                "size": { "width": 1280, "height": 800 }
            }),
        );
        round_trip(
            Request::Events {
                since: 41,
                wait_secs: 100,
            },
            json!({ "command": "events", "since": 41, "wait_secs": 100 }),
        );
    }

    #[test]
    fn a_request_names_its_command_as_the_wire_does() {
        let requests = [
            Request::Status,
            Request::BoardList { all: true },
            Request::LayoutSet {
                board: id("b"),
                layout: None,
            },
            Request::Events {
                since: 0,
                wait_secs: 0,
            },
        ];
        for request in requests {
            assert_eq!(
                serde_json::to_value(&request).unwrap()["command"],
                request.command()
            );
        }
    }

    #[test]
    fn a_line_from_another_protocol_is_refused_but_status_and_stop() {
        let newer = PROTOCOL_VERSION + 1;
        let board_new = json!({
            "protocol": newer,
            "session": "s1",
            "request": { "command": "board_new", "board": "plan", "title": "x", "colour": "a field v1 lacks" }
        });
        let failure = read_call(&board_new.to_string()).unwrap_err();
        assert_eq!(failure.code, Code::ProtocolMismatch);
        assert!(
            failure.message.contains(&format!("protocol {newer}")),
            "{}",
            failure.message
        );

        for (command, request) in [("status", Request::Status), ("stop", Request::Stop)] {
            let line = json!({ "protocol": newer, "session": "s1", "request": { "command": command, "since": 1 } });
            let call = read_call(&line.to_string()).unwrap();
            assert_eq!(call.request, request);
            assert_eq!(call.protocol, newer);
        }

        // Whatever shape another version gives the rest, the answer is the mismatch, not a bad request.
        for request in [
            json!("board_new"),
            json!([1, 2]),
            json!({ "command": 7 }),
            json!({}),
        ] {
            let line = json!({ "protocol": newer, "request": request, "trace": { "deep": [1, { "x": null }] } });
            let failure = read_call(&line.to_string()).unwrap_err();
            assert_eq!(failure.code, Code::ProtocolMismatch, "{line}");
        }

        // The mismatch comes before the cap of a call without content, which another version may set otherwise.
        let long = json!({
            "protocol": newer,
            "session": "s1",
            "request": { "command": "board_new", "board": "plan", "title": "x".repeat(MAX_SMALL_LINE_BYTES) }
        });
        assert_eq!(
            read_call(&long.to_string()).unwrap_err().code,
            Code::ProtocolMismatch
        );
    }

    #[test]
    fn a_line_that_does_not_read_is_a_bad_request_with_the_reason() {
        for (line, reason) in [
            ("not json", "not a JSON object"),
            ("[1, null, {\"command\": \"status\"}]", "not a JSON object"),
            (r#"{"protocol": 1,"#, "EOF"),
            (r#"{"request": {"command": "status"}}"#, "no `protocol`"),
            (
                r#"{"protocol": "1", "request": {"command": "status"}}"#,
                "not a string",
            ),
            (
                r#"{"protocol": -1, "request": {"command": "status"}}"#,
                "not -1",
            ),
            (
                r#"{"protocol": 1.0, "request": {"command": "status"}}"#,
                "not 1.0",
            ),
            (
                r#"{"protocol": null, "request": {"command": "status"}}"#,
                "not null",
            ),
            (
                r#"{"protocol": [1], "request": {"command": "status"}}"#,
                "not an array",
            ),
            (
                r#"{"protocol": 4294967296, "request": {"command": "status"}}"#,
                "not 4294967296",
            ),
            (
                r#"{"protocol": 1, "protocol": 1, "request": {"command": "status"}}"#,
                "duplicate field `protocol`",
            ),
            (
                r#"{"protocol": 1, "request": {"command": "status", "command": "stop"}}"#,
                "duplicate field `command`",
            ),
            (
                r#"{"protocol": 1, "request": {"command": "teleport"}}"#,
                "teleport",
            ),
            (r#"{"protocol": 1, "request": "status"}"#, "invalid type"),
            (
                r#"{"protocol": 1, "request": {"command": "board_get"}}"#,
                "board",
            ),
            (
                r#"{"protocol": 1, "request": {"command": "board_get", "board": "a/b"}}"#,
                "not '/'",
            ),
            (
                r#"{"protocol": 1, "request": {"command": "board_list"}, "extra": 1}"#,
                "extra",
            ),
            (
                r#"{"protocol": 1, "request": {"command": "board_show", "board": "a", "tab": 2}}"#,
                "tab",
            ),
        ] {
            let failure = read_call(line).unwrap_err();
            assert_eq!(failure.code, Code::BadRequest, "{line}");
            assert!(
                failure.message.contains(reason),
                "{line}: {}",
                failure.message
            );
        }
    }

    /// They take no fields. Whatever else the line holds is passed over rather than refused, in this version as in
    /// any other: what any build sends as `status` or `stop` is answered.
    #[test]
    fn status_and_stop_pass_over_whatever_else_the_line_holds() {
        for (command, request) in [("status", Request::Status), ("stop", Request::Stop)] {
            let line = json!({
                "protocol": PROTOCOL_VERSION,
                "session": "not/an/id",
                "request": { "command": command, "verbose": true, "since": [1, 2] },
                "trace": { "id": 7 }
            });
            let call = read_call(&line.to_string()).unwrap();
            assert_eq!(call, Call::new(None, request));
        }
    }

    #[test]
    fn a_line_past_the_cap_is_refused_as_too_large_before_it_is_read() {
        let line = "x".repeat(MAX_LINE_BYTES + 1);
        assert_eq!(read_call(&line).unwrap_err().code, Code::TooLarge);
    }

    #[test]
    fn a_call_without_content_past_its_cap_is_too_large_and_an_item_put_is_not() {
        let board_new = json!({
            "protocol": PROTOCOL_VERSION,
            "session": "s1",
            "request": { "command": "board_new", "board": "plan", "title": "x".repeat(MAX_SMALL_LINE_BYTES) }
        });
        let failure = read_call(&board_new.to_string()).unwrap_err();
        assert_eq!(failure.code, Code::TooLarge);
        assert!(failure.hint.contains("item_put"), "{}", failure.hint);

        let text = "x".repeat(2 * MAX_SMALL_LINE_BYTES);
        let item_put = json!({
            "protocol": PROTOCOL_VERSION,
            "session": "s1",
            "request": { "command": "item_put", "board": "plan", "item": { "id": "long", "content": { "kind": "text", "text": text } } }
        });
        let call = read_call(&item_put.to_string()).unwrap();
        let Request::ItemPut { item, .. } = call.request else {
            panic!("an item_put read as {:?}", call.request.command());
        };
        assert_eq!(item.content, Content::Text { text });
    }

    #[test]
    fn a_table_past_its_caps_is_too_large_and_reading_stops_there() {
        let rows = vec!["[0]"; crate::MAX_TABLE_CELLS].join(",");
        let line = format!(
            r#"{{"protocol": 1, "session": "s1", "request": {{"command": "item_put", "board": "plan", "item": {{"id": "t", "content": {{"kind": "table", "columns": ["n"], "rows": [{rows}]}}}}}}}}"#
        );
        let failure = read_call(&line).unwrap_err();
        assert_eq!(failure.code, Code::TooLarge, "{}", failure.message);
        assert!(failure.message.contains("at most"), "{}", failure.message);
        assert!(failure.hint.contains("split the table"), "{}", failure.hint);
    }

    #[test]
    fn an_item_put_is_read_on_its_own_path_with_the_same_rules() {
        // The command may come last, and the kind after its fields.
        let line = r#"{"session": "s1", "request": {"item": {"content": {"text": "Hi", "kind": "text"}, "id": "a"}, "board": "plan", "command": "item_put"}, "protocol": 1}"#;
        let call = read_call(line).unwrap();
        assert_eq!(
            call,
            Call::new(
                Some(id("s1")),
                Request::ItemPut {
                    board: id("plan"),
                    item: Item {
                        id: id("a"),
                        title: None,
                        caption: None,
                        content: Content::Text { text: "Hi".into() },
                    },
                },
            )
        );

        for (line, reason) in [
            (
                r#"{"protocol": 1, "request": {"command": "item_put", "board": "plan", "item": {"id": "a", "content": {"kind": "text", "text": "Hi"}}, "colour": 1}}"#,
                "colour",
            ),
            (
                r#"{"protocol": 1, "extra": 1, "request": {"command": "item_put", "board": "plan", "item": {"id": "a", "content": {"kind": "text", "text": "Hi"}}}}"#,
                "extra",
            ),
            (
                r#"{"protocol": 1, "session": "a b", "request": {"command": "item_put", "board": "plan", "item": {"id": "a", "content": {"kind": "text", "text": "Hi"}}}}"#,
                "not ' '",
            ),
            (
                r#"{"protocol": 1, "request": {"command": "item_put", "board": "plan"}}"#,
                "item",
            ),
            (
                r#"{"protocol": 1, "request": {"command": "item_put", "board": "plan", "item": {"id": "a", "content": {"kind": "text", "markdown": "Hi"}}}}"#,
                "markdown",
            ),
        ] {
            let failure = read_call(line).unwrap_err();
            assert_eq!(failure.code, Code::BadRequest, "{line}");
            assert!(
                failure.message.contains(reason),
                "{line}: {}",
                failure.message
            );
        }
    }

    #[test]
    fn an_image_at_the_content_cap_fits_in_a_line() {
        let item = Item {
            id: id("big"),
            title: None,
            caption: None,
            content: Content::Image {
                image: Bytes(vec![0xff; crate::MAX_CONTENT_BYTES]),
                alt: None,
            },
        };
        let call = Call::new(
            Some(id("s1")),
            Request::ItemPut {
                board: id("plan"),
                item,
            },
        );
        let line = serde_json::to_string(&call).unwrap();
        assert!(
            line.len() <= MAX_LINE_BYTES,
            "{} > {MAX_LINE_BYTES}",
            line.len()
        );
        assert_eq!(read_call(&line).unwrap(), call);
    }

    #[test]
    fn every_request_but_three_needs_a_session() {
        assert!(!Request::Status.needs_session());
        assert!(!Request::Stop.needs_session());
        assert!(!Request::BoardList { all: true }.needs_session());
        assert!(Request::BoardList { all: false }.needs_session());
        assert!(Request::BoardShow { board: id("b") }.needs_session());
        let call = Call::new(None, Request::BoardShow { board: id("b") });
        let failure = call.require_session().unwrap_err();
        assert_eq!(failure.code, Code::SessionRequired);
        assert!(failure.hint.contains("CANVAS_SESSION"), "{}", failure.hint);
    }

    #[test]
    fn a_size_reads_from_width_x_height_and_keeps_its_range() {
        let size: Size = "1280x800".parse().unwrap();
        assert_eq!(
            size,
            Size {
                width: 1280,
                height: 800
            }
        );
        assert_eq!(size.to_string(), "1280x800");
        assert!(size.check().is_ok());
        for wrong in [
            "1280",
            "x800",
            "1280x",
            "12.5x8",
            "-1x5",
            "1280X800",
            "+1280x800",
            "1280x+800",
            "1280x800x2",
        ] {
            assert_eq!(
                wrong.parse::<Size>().unwrap_err().code,
                Code::BadArguments,
                "{wrong}"
            );
        }
        for out_of_range in [
            Size {
                width: 15,
                height: 800,
            },
            Size {
                width: 800,
                height: 4097,
            },
        ] {
            assert_eq!(out_of_range.check().unwrap_err().code, Code::BadContent);
        }
    }
}
