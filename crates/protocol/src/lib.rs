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
//! - A content travels once: `content_put` keeps it in the canvas's store, and an item names it from then on by its
//!   [`ContentHash`], which both sides compute alike, so a client can ask which of its contents the store lacks.
//! - A whole board goes up in one call: `board_apply` makes a board what a document says. A document with problems
//!   is refused with every problem found, each a [`Problem`] with its place. [`document_problems`] checks a
//!   document as a whole, for the canvas and the command line alike.
//! - A board changes in one call too: `board_patch` carries a list of small changes, each a [`Change`], applied in
//!   their order, together or not at all, as one revision; a patch with problems is refused so as well.
//! - A board holds named values, its [`State`]: each a [`StateValue`], a number, true or false, or text. Its
//!   document declares each name with its starting value, `state_get` and `state_set` read and set them, and they
//!   are kept on disk beside the board, never as revisions. [`state_problems`] checks a document's state, as
//!   [`document_problems`] checks the rest.
//! - Some items are controls the person operates, each a [`Control`]: a button, a toggle, a choice, a slider, a
//!   number or a text field. A control shows a value of its board's state and changes it, in the frame the person
//!   touches it, without the agent; the value it names must be one the state declares, of its type
//!   ([`control_problems`]).
//! - A canvas started for tests takes input in the person's place, `stand_in`, each a [`Step`]: a click, a drag, text
//!   typed or a key. No other canvas takes it.
//! - An [`Event`] is something the person did on a board. Events serialize and never deserialize, so no request
//!   can carry one, and no client can make one up.
//! - The socket is at [`socket_path`], and the canvas that listens there holds the lock at [`lock_path`] while it
//!   runs, with its process id written in it ([`lock_holder`]).
//! - [`describe`] says what each kind of item shows, its fields and its limits, for a client to learn them from:
//!   `canvas kinds` prints it.

mod answer;
mod bytes;
pub mod control;
pub mod describe;
mod document;
mod event;
mod hash;
mod id;
mod item;
mod layout;
mod line;
mod patch;
mod place;
mod reply;
mod request;
mod stand_in;
mod state;

pub use answer::{Answer, Code, Failure, Problem};
pub use bytes::Bytes;
pub use control::{Control, Shows, control_problems};
pub use document::document_problems;
pub use event::{Event, EventKind};
pub use hash::{ContentHash, HashError};
pub use id::{Id, IdError};
pub use item::{
    Cell, Content, HeldContent, HeldItem, ImageFormat, Item, Kind, SharedCells, StoredTable,
    check_label, read_table, table_cap_failure,
};
pub use layout::{Node, Part};
pub use line::read_line;
pub use patch::{Change, ItemSet, check_layouts_len};
pub use place::{MAX_SOCKET_PATH_BYTES, data_dir, lock_holder, lock_path, socket_path, state_dir};
pub use reply::{
    Board, BoardApplied, BoardCreated, BoardList, BoardPatched, BoardRemoved, BoardShown,
    BoardSummary, ContentKept, ContentLacking, EventPage, ItemRemoved, ItemWritten, LayoutWritten,
    SnapshotSaved, SnapshotTaken, StateRead, StateWritten, Status,
};
pub use request::{Call, Request, Size, read_call};
pub use stand_in::Step;
pub use state::{
    State, StateType, StateValue, check_state_change, check_state_len, state_problems,
};

/// The protocol version. The app compares it on every request and refuses a client that speaks another, with a
/// hint; the command line compares it with what `status` reports. `status` and `stop` are answered whatever the
/// version, so a command line from another build can always see and stop a running canvas.
pub const PROTOCOL_VERSION: u32 = 1;

/// The most bytes one piece of content may hold: an image's file, a text, a table written as JSON. Past it, a put
/// is refused with [`Code::TooLarge`]. A snapshot's PNG is held to it too.
pub const MAX_CONTENT_BYTES: usize = 16 * 1024 * 1024;

/// The widest and the tallest image the canvas shows, in pixels. Past it, a put is refused with [`Code::TooLarge`].
pub const MAX_IMAGE_SIDE: u32 = 16_384;

/// The most pixels an image the canvas shows may have, so that a small file cannot unpack into more memory than a
/// photograph's. Past it, a put is refused with [`Code::TooLarge`].
pub const MAX_IMAGE_PIXELS: u64 = 50_000_000;

/// The most bytes the canvas's store keeps in all: every content its boards show, and every content put for them,
/// each kept once. Past it, a put of new content is refused with [`Code::StoreFull`].
pub const MAX_STORE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// The longest call line the canvas reads: an `item_put`, a `content_put`, a `board_apply` or a `board_patch`
/// carrying an image at [`MAX_CONTENT_BYTES`] in base64, with a mebibyte to spare for the rest of it, or a
/// `state_set` of as long a line. An answer has no cap of its own: a board's answer describes its items, a snapshot's
/// PNG keeps to [`MAX_CONTENT_BYTES`], and a board's state to [`MAX_STATE_NAMES`] values of [`MAX_STATE_BYTES`] of
/// text.
pub const MAX_LINE_BYTES: usize = MAX_CONTENT_BYTES.div_ceil(3) * 4 + 1024 * 1024;

/// The longest line of any call but `item_put`, `content_put`, `board_apply`, `board_patch` and `state_set`, which
/// alone carry content or long values ([`Request::carries_content`]); the most a `board_apply`'s layout may hold
/// ([`Node::check_text_len`]), and the layouts of a `board_patch` together ([`check_layouts_len`]). A tighter cap for
/// the rest keeps what reading a call may cost small.
pub const MAX_SMALL_LINE_BYTES: usize = 1024 * 1024;

/// The most columns a table may have.
pub const MAX_TABLE_COLUMNS: usize = 1_000;

/// The most cells a table may hold, each row counting as one cell more, so that a flood of empty rows costs what
/// it takes to read. Reading stops where a table passes it.
pub const MAX_TABLE_CELLS: usize = 250_000;

/// The most bytes of an item's title, its caption, an image's words (`alt`), or a board's title: words read at a
/// glance, which every revision of the board keeps. Past it, a put or a `board_new` is refused with
/// [`Code::TooLarge`].
pub const MAX_LABEL_BYTES: usize = 4_096;

/// The most items one board holds, as every revision keeps them all. Past it, a put of a new item is refused with
/// [`Code::TooLarge`]; one that replaces an item is not.
pub const MAX_BOARD_ITEMS: usize = 1_000;

/// The most nodes a board's layout has, its rows, its columns and its items counted together: room for every item
/// of a full board in rows and columns of its own, while the window lays out a layout in every frame. Past it,
/// `layout_set` is refused with [`Code::TooLarge`].
pub const MAX_LAYOUT_NODES: usize = 4_096;

/// The deepest a board's layout goes: its nodes from the outermost to an item, both counted, so that rows and
/// columns inside one another fit any call that carries the layout, whose JSON readers stop at a depth. Past it,
/// `layout_set` is refused with [`Code::BadLayout`].
pub const MAX_LAYOUT_DEPTH: usize = 32;

/// The most changes one `board_patch` carries: as many as a board holds items, so that one patch can put or remove
/// each of them, while a whole board in one call is a `board_apply`. Reading stops where a patch passes it, with
/// [`Code::TooLarge`].
pub const MAX_PATCH_CHANGES: usize = 1_000;

/// The most names a board's state holds, each with its value: as many as a board holds items. A document, a patch's
/// `state` change or a `state_set` of more is refused with [`Code::TooLarge`], and reading stops where one passes it.
pub const MAX_STATE_NAMES: usize = 1_000;

/// The most bytes of a text in a board's state, as a document's starting value or as a value set: a setting such
/// as a key or a name, which the canvas writes to disk with the board's other values whenever one of them changes.
/// Past it, the document or the `state_set` is refused with [`Code::TooLarge`].
pub const MAX_STATE_TEXT_BYTES: usize = 65_536;

/// The most bytes of text a board's state holds together, the UTF-8 of its text values added up, numbers and true or
/// false not counted: once for the starting values its document declares, which every revision keeps, and once for
/// its values now, which every `board_get` of the state and every write of them carry. Past it, the document, the
/// patch or the `state_set` is refused with [`Code::TooLarge`].
pub const MAX_STATE_BYTES: usize = 1_048_576;

/// The longest an `events` request waits for something to happen, in seconds: under the two minutes after which an
/// agent harness typically gives up on a command.
pub const MAX_WAIT_SECS: u32 = 110;

/// The longest the canvas takes to answer a call, in seconds, after the wait of an `events` call
/// ([`Request::answer_within`]): it answers in its next frame, and past this it answers with [`Code::Internal`] that
/// it did not. A client waits a little longer, so that the canvas's answer, which says what took too long, comes
/// first.
pub const MAX_ANSWER_SECS: u32 = 30;
