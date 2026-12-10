//! The messages between the symbios-canvas app and its clients: protocol v1.
//!
//! The app listens on a local socket. A client, such as the `canvas` command line, a test or later an MCP server,
//! opens a connection, writes one [`Call`] as one line of JSON, and reads one [`Answer`] line back. The app and the
//! command line both build on this crate, so they cannot disagree about a message's shape. docs/protocol.md shows
//! every request with its answer.
//!
//! - A [`Call`] carries the protocol version, the session it comes from and a [`Request`]. The canvas reads a line
//!   with [`read_line`] and the call in it with [`read_call`], which checks the version before anything else.
//! - An [`Answer`] is `{"ok": true, "result": ...}` or `{"ok": false, "error": ...}`. Each request's result has a
//!   type here, such as [`Board`]; an error is a [`Failure`], with a [`Code`], a message and a hint at what to do
//!   next.
//! - Sessions, boards and items are named by an [`Id`]. A session's boards are its own: every request reaches only
//!   the boards of the session it names.
//! - Content travels inside the messages: text as text, an image's file as base64 ([`Bytes`]). The app never reads
//!   or writes a path that a client names. A board's answer describes its items rather than carrying them.
//! - An [`Event`] is something the person did on a board. Events serialize and never deserialize, so no request
//!   can carry one, and no client can make one up.

mod answer;
mod bytes;
mod event;
mod id;
mod item;
mod layout;
mod line;
mod reply;
mod request;

pub use answer::{Answer, Code, Failure};
pub use bytes::Bytes;
pub use event::{Event, EventKind};
pub use id::{Id, IdError};
pub use item::{Cell, Content, HeldContent, HeldItem, ImageFormat, Item};
pub use layout::{Node, Part};
pub use line::read_line;
pub use reply::{
    Board, BoardCreated, BoardList, BoardRemoved, BoardShown, BoardSummary, EventPage, ItemRemoved,
    ItemWritten, LayoutWritten, SnapshotSaved, SnapshotTaken, Status,
};
pub use request::{Call, Request, Size, read_call};

/// The protocol version. The app compares it on every request and refuses a client that speaks another, with a
/// hint; the command line compares it with what `status` reports. `status` and `stop` are answered whatever the
/// version, so a command line from another build can always see and stop a running canvas.
pub const PROTOCOL_VERSION: u32 = 1;

/// The most bytes one piece of content may hold: an image's file, a text, a table written as JSON. Past it, a put
/// is refused with [`Code::TooLarge`]. A snapshot's PNG is held to it too.
pub const MAX_CONTENT_BYTES: usize = 16 * 1024 * 1024;

/// The longest call line the canvas reads: an `item_put` carrying an image at [`MAX_CONTENT_BYTES`] in base64,
/// with a mebibyte to spare for the rest of it. An answer has no cap of its own: a board's answer describes its
/// items, and a snapshot's PNG keeps to [`MAX_CONTENT_BYTES`].
pub const MAX_LINE_BYTES: usize = MAX_CONTENT_BYTES.div_ceil(3) * 4 + 1024 * 1024;

/// The longest line of any call but `item_put`, which alone carries content. A tighter cap for the rest keeps what
/// reading a call may cost small.
pub const MAX_SMALL_LINE_BYTES: usize = 1024 * 1024;

/// The most columns a table may have.
pub const MAX_TABLE_COLUMNS: usize = 1_000;

/// The most cells a table may hold, each row counting as one cell more, so that a flood of empty rows costs what
/// it takes to read. Reading stops where a table passes it.
pub const MAX_TABLE_CELLS: usize = 250_000;

/// The longest an `events` request waits for something to happen, in seconds: under the two minutes after which an
/// agent harness typically gives up on a command.
pub const MAX_WAIT_SECS: u32 = 110;
