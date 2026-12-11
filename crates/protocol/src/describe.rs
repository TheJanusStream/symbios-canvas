//! What a canvas knows, for a client to learn it from rather than from a page: each kind of item with what it shows,
//! its fields and their types, and its limits; the fields of an item and of a layout's node; the fields of a
//! `board_apply`, the changes of a `board_patch`, and the types of a board's state; the requests it answers and its
//! limits by name ([`Description`]). A canvas started for tests lists the requests for tests ([`FOR_TESTS`]) among
//! those it answers; a canvas with a window does not answer them. A canvas answers `describe` with it, and
//! `canvas kinds` prints the running canvas's, or the command line's own when none answers. Its tests read and
//! write every field it names through the types it describes, and compare it with the lists of fields and kinds that
//! serde derives from those types, so it cannot fall behind them.
//!
//! A new kind, field or request never raises [`PROTOCOL_VERSION`]. Each kind and field says instead the first build
//! of the canvas that has it, its `since`, to compare with the `app` version that a running canvas's `status`
//! reports; the requests a canvas answers are on its description's list.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::{
    Id, MAX_ANSWER_SECS, MAX_BOARD_ITEMS, MAX_CONTENT_BYTES, MAX_IMAGE_PIXELS, MAX_IMAGE_SIDE,
    MAX_LABEL_BYTES, MAX_LAYOUT_DEPTH, MAX_LAYOUT_NODES, MAX_LINE_BYTES, MAX_PATCH_CHANGES,
    MAX_SMALL_LINE_BYTES, MAX_STATE_BYTES, MAX_STATE_NAMES, MAX_STATE_TEXT_BYTES, MAX_STORE_BYTES,
    MAX_TABLE_CELLS, MAX_TABLE_COLUMNS, MAX_WAIT_SECS, PROTOCOL_VERSION, Request,
};

/// The build of the canvas this crate belongs to, as `status` reports a running canvas's in `app`.
pub const BUILD: &str = env!("CARGO_PKG_VERSION");

/// The requests the protocol has that the canvas of this build does not answer yet, each with the issue or the
/// milestone that brings it. The canvas refuses them with [`Code::Internal`](crate::Code::Internal) and that reason,
/// and its description leaves them out of the requests it lists.
pub const NOT_YET: &[(&str, &str)] = &[("events", "events arrive with milestone M2")];

/// The requests that only a canvas started for tests answers: `stand_in`, input in the person's place. A canvas
/// started for tests lists them among the requests it answers; a canvas with a window refuses them, as the person's
/// input is the person's, and leaves them out.
pub const FOR_TESTS: &[&str] = &["stand_in"];

/// The first build of the canvas: the kinds of milestone M1 and their fields.
///
/// A kind or a field added later names as its `since` the first build that has it. The workspace's version is
/// raised to that build, or to a pre-release of it, before the first addition of a cycle lands: then a canvas built
/// with an addition never reports a build older than the addition's `since`, and no released build is named for
/// what it lacks.
const FIRST: &str = "0.1.0";

/// One kind of item, as [`kinds`] describes it. A client reads a description with fields it does not know, which a
/// newer canvas may add, and without fields it knows, which an older canvas may lack: every field but `kind` reads
/// as empty when it is missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindInfo {
    /// Its name, as an item's `content` carries it in `kind`.
    pub kind: String,
    /// What the canvas shows of it.
    #[serde(default)]
    pub shows: String,
    /// The first build of the canvas that has it; empty when a description does not say.
    #[serde(default)]
    pub since: String,
    /// Its fields, as an item's `content` carries them beside `kind`.
    #[serde(default)]
    pub fields: Vec<FieldInfo>,
    /// What a put of it keeps to. Past each, the put is refused, and the failure's code says which limit it passed.
    #[serde(default)]
    pub limits: Vec<String>,
}

/// One field of an item, of an item's content, of a layout's node or of a `board_apply`; one change of a
/// `board_patch`, named by its key; or one type of a board's state value. As with [`KindInfo`], every field but `name`
/// reads as empty, or as not required, when it is missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldInfo {
    /// Its name.
    pub name: String,
    /// Its JSON type: `string`; `id`, a string that keeps the rules for ids; `hash`, a content's hash, 32 lowercase
    /// hexadecimal digits; `base64`, a string of a file's bytes; `number`; `boolean`, `true` or `false`;
    /// `string[]`, an array of strings; `cell[][]`, an array of rows, each an array of cells; `node[]`, an array of a
    /// layout's nodes; `item[]`, an array of items; `option[]`, an array of a choice's options, each a number, a
    /// string or an object; or `object`.
    #[serde(default)]
    pub r#type: String,
    /// Whether a put must give it. A kind's content is required, though `hash` may stand in its place, as the
    /// `means` of both say.
    #[serde(default)]
    pub required: bool,
    /// What it holds.
    #[serde(default)]
    pub means: String,
    /// The first build of the canvas that reads it; empty when a description does not say.
    #[serde(default)]
    pub since: String,
}

/// What a canvas knows, as it answers `describe`. A client reads one with fields it does not know and without fields
/// it knows, as with [`KindInfo`]: every field but `build` reads as empty when it is missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Description {
    /// The canvas's build, as `status` reports it in `app`.
    pub build: String,
    /// The protocol version it speaks.
    #[serde(default)]
    pub protocol: u32,
    /// Every request it answers, by its `command`.
    #[serde(default)]
    pub requests: Vec<String>,
    /// The fields every item has.
    #[serde(default)]
    pub item: Vec<FieldInfo>,
    /// Every kind an item can be.
    #[serde(default)]
    pub kinds: Vec<KindInfo>,
    /// The fields a node of a layout may have.
    #[serde(default)]
    pub layout: Vec<FieldInfo>,
    /// The fields a `board_apply` carries beside `command` and `board`: the document's, and what to do with it.
    #[serde(default)]
    pub apply: Vec<FieldInfo>,
    /// The changes a `board_patch` carries, each named by its key.
    #[serde(default)]
    pub changes: Vec<FieldInfo>,
    /// The types a value of a board's state may have, each named as a message names it.
    #[serde(default)]
    pub values: Vec<FieldInfo>,
    /// Its limits by name, as [`limits`] writes them: each a whole number of bytes, pixels, items or seconds. A limit
    /// that is not one, as a later build might give, is passed over when a description is read.
    #[serde(default, deserialize_with = "whole_limits")]
    pub limits: BTreeMap<String, u64>,
}

/// A description's limits as they are read: every limit that is a whole number, and none of the others, so that a
/// limit a later build gives in another shape cannot keep the rest of its description from reading.
fn whole_limits<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, u64>, D::Error> {
    let limits = BTreeMap::<String, Value>::deserialize(deserializer)?;
    Ok(limits
        .into_iter()
        .filter_map(|(name, cap)| Some((name, cap.as_u64()?)))
        .collect())
}

/// A field of the first build.
fn field(name: &str, r#type: &str, required: bool, means: impl Into<String>) -> FieldInfo {
    FieldInfo {
        name: name.to_owned(),
        r#type: r#type.to_owned(),
        required,
        means: means.into(),
        since: FIRST.to_owned(),
    }
}

/// A kind of the first build.
fn kind(name: &str, shows: &str, fields: Vec<FieldInfo>, limits: Vec<String>) -> KindInfo {
    KindInfo {
        kind: name.to_owned(),
        shows: shows.to_owned(),
        since: FIRST.to_owned(),
        fields,
        limits,
    }
}

/// The fields every item has, whatever its kind: `id`, `title`, `caption` and `content`.
pub fn item_fields() -> Vec<FieldInfo> {
    vec![
        field(
            "id",
            "id",
            true,
            format!(
                "the item's id on its board: 1 to {} ASCII letters, digits, `-` and `_`, starting with a letter or a \
                 digit; a put on an id the board has replaces that item in its place",
                Id::MAX_LEN
            ),
        ),
        field(
            "title",
            "string",
            false,
            format!(
                "a heading shown above the item, at most {} bytes",
                thousands(MAX_LABEL_BYTES)
            ),
        ),
        field(
            "caption",
            "string",
            false,
            format!(
                "a line shown below the item, at most {} bytes",
                thousands(MAX_LABEL_BYTES)
            ),
        ),
        field(
            "content",
            "object",
            true,
            "what the item shows: `kind`, which names one of the kinds, and that kind's fields",
        ),
    ]
}

/// The fields a node of a layout may have: `row`, `column` and `item`, of which a node has exactly one, and
/// `weight`.
pub fn layout_fields() -> Vec<FieldInfo> {
    let one = "a node has exactly one of `row`, `column` and `item`";
    vec![
        field(
            "row",
            "node[]",
            false,
            format!("nodes side by side, which share the row's width by weight; {one}"),
        ),
        field(
            "column",
            "node[]",
            false,
            format!("nodes one under another, each the height its content needs; {one}"),
        ),
        field(
            "item",
            "id",
            false,
            format!("an item of the board, placed here; {one}"),
        ),
        field(
            "weight",
            "number",
            false,
            "the node's share of its row's width against its siblings' weights, a positive number; 1 when not \
             given",
        ),
    ]
}

/// The fields a `board_apply` carries beside `command` and `board`: the document's `title`, `items`, `layout` and
/// `state`, and `show` and `reset_state`, which say what to do with it.
pub fn apply_fields() -> Vec<FieldInfo> {
    vec![
        field(
            "title",
            "string",
            false,
            format!(
                "the title on the board's tab, at most {} bytes; the board's id when not given",
                thousands(MAX_LABEL_BYTES)
            ),
        ),
        field(
            "items",
            "item[]",
            false,
            format!(
                "the board's items, in their order, each with its content or its content's hash, at most {}; an item \
                 the document does not name is removed",
                thousands(MAX_BOARD_ITEMS)
            ),
        ),
        field(
            "layout",
            "object",
            false,
            "the board's layout, a node whose fields `layout` describes; the default, one column, when not given",
        ),
        field(
            "state",
            "object",
            false,
            format!(
                "the names of the board's state, at most {}, each an id with its starting value, a number, true or \
                 false, or a string, whose type the name keeps, the strings together at most {} bytes; a name the \
                 board holds a value of that type for keeps it, any other starts from its starting value, and a name \
                 not declared is taken away",
                thousands(MAX_STATE_NAMES),
                thousands(MAX_STATE_BYTES)
            ),
        ),
        field(
            "show",
            "boolean",
            false,
            "whether the board's tab comes to the front inside the canvas once the call is done",
        ),
        field(
            "reset_state",
            "boolean",
            false,
            "whether every value of the board's state starts again from its starting value, rather than keep the \
             value it has",
        ),
    ]
}

/// The changes a `board_patch` carries, each an object of one key that names it: `put`, `remove`, `set`, `layout`,
/// `title` and `state`, in the order of [`Change::NAMES`](crate::Change::NAMES).
pub fn change_fields() -> Vec<FieldInfo> {
    vec![
        field(
            "put",
            "object",
            false,
            "an item, with its content or its content's hash: one of an id the board has replaces that item in its \
             place, and a new one goes at the end",
        ),
        field(
            "remove",
            "id",
            false,
            "the item of this id goes, and the layout loses it; one the board does not have is no failure",
        ),
        field(
            "set",
            "object",
            false,
            "`item`, an item on the board, with new words in `title`, `caption` or `alt`, each a string, or null to \
             take it away; the item keeps its content and its place",
        ),
        field(
            "layout",
            "object",
            false,
            "the board's layout, every item of which must be on the board; null goes back to the default, one column",
        ),
        field("title", "string", false, "the title on the board's tab"),
        field(
            "state",
            "object",
            false,
            format!(
                "names of the board's state, each with its starting value, or with null to declare the name no more \
                 and take its value away; a name the board declares keeps its value when the starting value is of its \
                 type; after it the board declares at most {} names, their strings at most {} bytes together",
                thousands(MAX_STATE_NAMES),
                thousands(MAX_STATE_BYTES)
            ),
        ),
    ]
}

/// The types a value of a board's state may have: `number`, `bool` and `text`, in the order of
/// [`StateType::ALL`](crate::StateType::ALL). A name keeps the type of the starting value its document declares.
pub fn value_types() -> Vec<FieldInfo> {
    vec![
        field(
            "number",
            "number",
            false,
            "a number, never NaN nor infinite; a whole number within 2^53 reads back as it was written, any other \
             as the nearest 64-bit float",
        ),
        field("bool", "boolean", false, "true or false"),
        field(
            "text",
            "string",
            false,
            format!(
                "a string of at most {} bytes of UTF-8; the strings of a board's values, and those of its starting \
                 values, at most {} bytes together",
                thousands(MAX_STATE_TEXT_BYTES),
                thousands(MAX_STATE_BYTES)
            ),
        ),
    ]
}

/// The field every kind has besides its own: `hash`, which names a content the store holds in place of `what`, the
/// field or fields that carry the kind's content.
fn hash_field(what: &str, holds: &str) -> FieldInfo {
    field(
        "hash",
        "hash",
        false,
        format!(
            "in place of {what}: the hash of {holds} the canvas's store holds, as `content_put` answers it, so \
             that the content travels once"
        ),
    )
}

/// A control's `label`: words it shows, which `where` says.
fn label_field(required: bool, r#where: &str) -> FieldInfo {
    field(
        "label",
        "string",
        required,
        format!("{where}, at most {} bytes", thousands(MAX_LABEL_BYTES)),
    )
}

/// A control's `value`: the name of the value of the board's state that it shows and changes, of the type `of`.
fn value_field(of: &str, does: &str) -> FieldInfo {
    field(
        "value",
        "id",
        true,
        format!("the name of the value it {does}, which the board's `state` declares, {of}"),
    )
}

/// The limits every control keeps: its `value`, of the type `of`, and its words, `words`.
fn control_limits(of: &str, words: &str, more: Vec<String>) -> Vec<String> {
    more.into_iter()
        .chain([
            format!("`value` a name the board's `state` declares, of {of}"),
            format!("{words} at most {} bytes", thousands(MAX_LABEL_BYTES)),
        ])
        .collect()
}

/// The kinds the person operates, controls, in the order of [`Control::KINDS`](crate::Control::KINDS). Each shows a
/// value of its board's state and changes it in the frame the person touches it, without the agent.
fn control_kinds() -> Vec<KindInfo> {
    vec![
        kind(
            "button",
            "a button with its label; each press adds 1 to its value, so that the agent sees a press as the count \
             going up",
            vec![
                label_field(true, "the words on the button"),
                value_field("a number", "counts the presses in"),
            ],
            control_limits("a number", "`label`", vec![]),
        ),
        kind(
            "toggle",
            "a checkbox with its label, ticked while its value is true; a click flips the value",
            vec![
                label_field(false, "words beside the checkbox"),
                value_field("true or false", "shows and flips"),
            ],
            control_limits("true or false", "`label`", vec![]),
        ),
        kind(
            "choice",
            "its options, side by side as buttons or one per line as radio buttons, with the one equal to its value \
             selected, and none when no option is; a click on an option sets the value to the option's",
            vec![
                label_field(false, "words above the options"),
                value_field(
                    "of the type of the options",
                    "shows and sets, a number or a string",
                ),
                field(
                    "options",
                    "option[]",
                    true,
                    "the options, in order: each the number or the string it sets, or an object of that `value` and \
                     a `label`, the words shown in its place; all numbers or all strings, no two the same",
                ),
                field(
                    "style",
                    "string",
                    false,
                    "`buttons`, the options side by side, the default; or `list`, one per line as radio buttons",
                ),
            ],
            control_limits(
                "the type of the options",
                "`label` and each option's `label`",
                vec![format!(
                    "1 to {} options, all numbers or all strings, no two the same, each string at most {} bytes",
                    crate::control::Choice::MOST_OPTIONS,
                    thousands(MAX_STATE_TEXT_BYTES)
                )],
            ),
        ),
        kind(
            "slider",
            "a slider from `min` to `max`, with its value beside it; a value out of the range shows at the nearer end \
             and is not changed, and a move sets a value within the range, on the step",
            vec![
                label_field(false, "words above the slider"),
                value_field("a number", "shows and sets"),
                field("min", "number", true, "the least value it sets, at its left end"),
                field("max", "number", true, "the most value it sets, at its right end"),
                field(
                    "step",
                    "number",
                    false,
                    "the step between the values it sets, counted from `min`; any value within the range when not \
                     given",
                ),
            ],
            control_limits(
                "a number",
                "`label`",
                vec!["`min` below `max`, both finite; `step`, when given, above 0".to_owned()],
            ),
        ),
        kind(
            "number",
            "the value in a box that the person drags left or right to change it, or clicks to type a number into, \
             which counts once Enter is pressed or the box is left",
            vec![
                label_field(false, "words beside the box"),
                value_field("a number", "shows and sets"),
                field("min", "number", false, "the least value it sets; none when not given"),
                field("max", "number", false, "the most value it sets; none when not given"),
                field(
                    "step",
                    "number",
                    false,
                    "the step between the values it sets, counted from `min`, or from 0 without one, and how much a \
                     drag of one point changes the value; when not given, a drag of one point changes it by 1 and \
                     any value may be typed",
                ),
            ],
            control_limits(
                "a number",
                "`label`",
                vec![
                    "`min` and `max` finite, and `min` at most `max` when both are given; `step`, when given, above 0"
                        .to_owned(),
                ],
            ),
        ),
        kind(
            "field",
            "a box the person types text into, of one line or several; the value follows the text as it is typed",
            vec![
                label_field(false, "words above the box"),
                value_field("a string", "shows and sets"),
                field(
                    "lines",
                    "number",
                    false,
                    format!(
                        "how many lines the box shows, 1 to {}: a box of one line takes no line end, a box of \
                         several takes them; 1 when not given",
                        crate::control::Field::MOST_LINES
                    ),
                ),
                label_field(false, "words shown, greyed, while the text is empty")
                    .renamed("placeholder"),
            ],
            control_limits(
                "a string",
                "`label` and `placeholder`",
                vec![
                    format!("1 to {} `lines`", crate::control::Field::MOST_LINES),
                    format!(
                        "the text at most {} bytes, and the board's strings at most {} bytes together: past them the \
                         box takes no more",
                        thousands(MAX_STATE_TEXT_BYTES),
                        thousands(MAX_STATE_BYTES)
                    ),
                ],
            ),
        ),
    ]
}

impl FieldInfo {
    /// The same field under another name.
    fn renamed(self, name: &str) -> Self {
        Self {
            name: name.to_owned(),
            ..self
        }
    }
}

/// Every kind an item can be, in the order of [`Content::KINDS`](crate::Content::KINDS): the four that show what the
/// agent puts, and the controls the person operates.
pub fn kinds() -> Vec<KindInfo> {
    let content = bytes(MAX_CONTENT_BYTES);
    let or_hash = "; or `hash` in its place";
    // An image's base64 is what the cap of a call is made for; a text's escapes are not.
    let call = format!(
        "the whole call that carries it at most {} bytes, an `item_put`, or a `board_apply` or `board_patch` with \
         all else it carries, in which JSON writes each line end, tab, quote and backslash of the text in two bytes \
         and each other control character in six",
        thousands(MAX_LINE_BYTES)
    );
    vec![
        kind(
            "text",
            "the text as written, in a fixed-width font; a very long text shows its beginning",
            vec![
                field("text", "string", true, format!("the text{or_hash}")),
                hash_field("`text`", "a UTF-8 text"),
            ],
            vec![format!("at most {content} of UTF-8"), call.clone()],
        ),
        kind(
            "markdown",
            "the Markdown rendered: headings, emphasis, inline code and code blocks, lists, quotes, rules, and \
             links, which show where they lead and are never opened",
            vec![
                field(
                    "markdown",
                    "string",
                    true,
                    format!("the Markdown source{or_hash}"),
                ),
                hash_field("`markdown`", "a UTF-8 Markdown source"),
            ],
            vec![format!("at most {content} of UTF-8"), call],
        ),
        kind(
            "image",
            "the image, scaled down to fit the board; the canvas keeps the file whole",
            vec![
                field(
                    "image",
                    "base64",
                    true,
                    format!("the PNG or JPEG file{or_hash}"),
                ),
                hash_field("`image`", "a PNG or JPEG file"),
                field(
                    "alt",
                    "string",
                    false,
                    format!(
                        "words that stand in for the image where it cannot be seen, at most {} bytes",
                        thousands(MAX_LABEL_BYTES)
                    ),
                ),
            ],
            vec![
                format!("a PNG or JPEG file of at most {content}"),
                format!(
                    "at most {} pixels a side and {} pixels in all, as it unpacks",
                    thousands(MAX_IMAGE_SIDE),
                    thousands(MAX_IMAGE_PIXELS)
                ),
            ],
        ),
        kind(
            "table",
            "the table in rows and columns; a very long table shows its first rows",
            vec![
                field(
                    "columns",
                    "string[]",
                    true,
                    "the columns' names, left to right; or `hash` in place of `columns` and `rows`",
                ),
                field(
                    "rows",
                    "cell[][]",
                    true,
                    "the rows, top to bottom, each with one cell per column; a cell is null, true or false, a number, \
                     or a string. A whole number within 64 bits stays exact; any other number is read as the nearest \
                     64-bit float; or `hash` in place of `columns` and `rows`",
                ),
                hash_field(
                    "`columns` and `rows`",
                    "a table, the JSON object of its columns and rows,",
                ),
            ],
            vec![
                format!("at most {} columns", thousands(MAX_TABLE_COLUMNS)),
                format!(
                    "at most {} cells, each row counting as one cell more",
                    thousands(MAX_TABLE_CELLS)
                ),
                format!("at most {content} as the JSON object of its columns and rows"),
                format!(
                    "the tables one `board_apply` or `board_patch` carries in the call at most {} cells together, \
                     each row counting as one cell more; a table named by its hash is not counted",
                    thousands(MAX_TABLE_CELLS)
                ),
            ],
        ),
    ]
    .into_iter()
    .chain(control_kinds())
    .collect()
}

/// The limits of this build by name, each the cap past which a request is refused: the crate's constants without
/// their `MAX_`, in lower case, and `id_bytes`, the longest id.
pub fn limits() -> BTreeMap<String, u64> {
    let count = |number: usize| u64::try_from(number).unwrap_or(u64::MAX);
    [
        ("content_bytes", count(MAX_CONTENT_BYTES)),
        ("image_side", u64::from(MAX_IMAGE_SIDE)),
        ("image_pixels", MAX_IMAGE_PIXELS),
        ("store_bytes", MAX_STORE_BYTES),
        ("line_bytes", count(MAX_LINE_BYTES)),
        ("small_line_bytes", count(MAX_SMALL_LINE_BYTES)),
        ("table_columns", count(MAX_TABLE_COLUMNS)),
        ("table_cells", count(MAX_TABLE_CELLS)),
        ("label_bytes", count(MAX_LABEL_BYTES)),
        ("board_items", count(MAX_BOARD_ITEMS)),
        ("layout_nodes", count(MAX_LAYOUT_NODES)),
        ("layout_depth", count(MAX_LAYOUT_DEPTH)),
        ("patch_changes", count(MAX_PATCH_CHANGES)),
        ("state_names", count(MAX_STATE_NAMES)),
        ("state_bytes", count(MAX_STATE_BYTES)),
        ("state_text_bytes", count(MAX_STATE_TEXT_BYTES)),
        ("wait_secs", u64::from(MAX_WAIT_SECS)),
        ("answer_secs", u64::from(MAX_ANSWER_SECS)),
        ("id_bytes", count(Id::MAX_LEN)),
    ]
    .into_iter()
    .map(|(name, cap)| (name.to_owned(), cap))
    .collect()
}

/// Every request the canvas of this build answers when it has a window: the protocol's, in its order, but those it
/// does not answer yet ([`NOT_YET`]) and those for tests ([`FOR_TESTS`]).
pub fn answered() -> Vec<&'static str> {
    answered_when(false)
}

/// Every request the canvas of this build answers, started for tests or not: the protocol's, in its order, but those
/// it does not answer yet ([`NOT_YET`]), and those for tests ([`FOR_TESTS`]) unless it was started for tests.
pub fn answered_when(for_tests: bool) -> Vec<&'static str> {
    Request::COMMANDS
        .iter()
        .copied()
        .filter(|command| NOT_YET.iter().all(|(later, _)| later != command))
        .filter(|command| for_tests || !FOR_TESTS.contains(command))
        .collect()
}

/// What the canvas of this build knows: its answer to `describe` when it has a window.
pub fn description() -> Description {
    description_when(false)
}

/// What the canvas of this build knows, as it answers `describe`, started for tests or not: one started for tests
/// lists the requests for tests among those it answers.
pub fn description_when(for_tests: bool) -> Description {
    Description {
        build: BUILD.to_owned(),
        protocol: PROTOCOL_VERSION,
        requests: answered_when(for_tests)
            .into_iter()
            .map(str::to_owned)
            .collect(),
        item: item_fields(),
        kinds: kinds(),
        layout: layout_fields(),
        apply: apply_fields(),
        changes: change_fields(),
        values: value_types(),
        limits: limits(),
    }
}

/// A count of bytes as a person reads it: whole mebibytes as such, any other count in bytes.
fn bytes(count: usize) -> String {
    const MIB: usize = 1024 * 1024;
    if count >= MIB && count.is_multiple_of(MIB) {
        format!("{} MiB", count / MIB)
    } else {
        format!("{} bytes", thousands(count))
    }
}

/// A number with its thousands set apart by commas, as the protocol page writes it.
fn thousands(number: impl std::fmt::Display) -> String {
    let digits = number.to_string();
    let mut written = String::with_capacity(digits.len() + digits.len() / 3);
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            written.push(',');
        }
        written.push(digit);
    }
    written
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde::de::DeserializeOwned;
    use serde_json::{Value, json};

    use super::*;
    use crate::{Content, Item};

    /// A hash that keeps the rules, for a content named by its hash.
    const HASH: &str = "4a7d1ed414474e40c3b2a19f0e5d6c7b";

    /// A content of `kind` named by its hash, with every other field it may have beside it.
    fn by_hash(kind: &str) -> Value {
        let mut content = json!({"kind": kind, "hash": HASH});
        if kind == "image" {
            content["alt"] = json!("a bridge");
        }
        content
    }

    /// A content of `kind` with every field it has but `hash`, which stands in for its content, as `item_put`
    /// carries it.
    fn every_field(kind: &str) -> Value {
        match kind {
            "text" => json!({"kind": "text", "text": "the plan"}),
            "markdown" => json!({"kind": "markdown", "markdown": "# The plan"}),
            "image" => json!({"kind": "image", "image": "iVBORw0KGgo=", "alt": "a bridge"}),
            "table" => {
                json!({"kind": "table", "columns": ["build", "seconds"], "rows": [["0.26.2", 41]]})
            }
            "button" => json!({"kind": "button", "label": "Start", "value": "presses"}),
            "toggle" => json!({"kind": "toggle", "label": "Loop", "value": "looping"}),
            "choice" => json!({
                "kind": "choice",
                "label": "Key",
                "value": "key",
                "options": ["C", {"value": "Am", "label": "A minor"}],
                "style": "list"
            }),
            "slider" => json!({
                "kind": "slider",
                "label": "Tempo",
                "value": "bpm",
                "min": 40,
                "max": 240,
                "step": 0.5
            }),
            "number" => json!({
                "kind": "number",
                "label": "Bars",
                "value": "bars",
                "min": 1,
                "max": 64,
                "step": 1
            }),
            "field" => json!({
                "kind": "field",
                "label": "Notes",
                "value": "notes",
                "lines": 3,
                "placeholder": "a note"
            }),
            _ => panic!("the tests have no content of the kind `{kind}`: add one"),
        }
    }

    /// Whether `value` is of the JSON type `of`, as a [`FieldInfo`] names it.
    fn is_of(value: &Value, of: &str) -> bool {
        match of {
            "string" | "id" | "base64" => value.is_string(),
            "hash" => value
                .as_str()
                .is_some_and(|text| text.parse::<crate::ContentHash>().is_ok()),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            "object" => value.is_object(),
            "item[]" => value
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_object)),
            "node[]" => value
                .as_array()
                .is_some_and(|nodes| nodes.iter().all(Value::is_object)),
            "string[]" => value
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_string)),
            "cell[][]" => value
                .as_array()
                .is_some_and(|rows| rows.iter().all(Value::is_array)),
            "option[]" => value.as_array().is_some_and(|options| {
                options
                    .iter()
                    .all(|option| option.is_number() || option.is_string() || option.is_object())
            }),
            _ => false,
        }
    }

    /// Checks `fields` against `T`: a value with every field reads, and writes back with the keys `fields` names
    /// and those of `beside`; each field is of its type; and a value without a field reads exactly when it is not
    /// required.
    fn check_fields<T: DeserializeOwned + Serialize>(
        what: &str,
        full: &Value,
        beside: &[&str],
        fields: &[FieldInfo],
    ) {
        let read: T = serde_json::from_value(full.clone())
            .unwrap_or_else(|error| panic!("{what} with every field does not read: {error}"));
        let written = serde_json::to_value(&read).unwrap();
        let keys: BTreeSet<&str> = written
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let named: BTreeSet<&str> = beside
            .iter()
            .copied()
            .chain(fields.iter().map(|field| field.name.as_str()))
            .collect();
        assert_eq!(
            keys, named,
            "{what}: the fields written are not the ones described"
        );
        for field in fields {
            assert!(
                is_of(&full[&field.name], &field.r#type),
                "{what}: `{}` is not a {}",
                field.name,
                field.r#type
            );
            let mut without = full.clone();
            without.as_object_mut().unwrap().remove(&field.name);
            assert_eq!(
                serde_json::from_value::<T>(without).is_ok(),
                !field.required,
                "{what}: `{}` is described as {}",
                field.name,
                if field.required {
                    "required"
                } else {
                    "optional"
                }
            );
        }
    }

    /// The names in backticks that a serde error lists after `marker`, in its order. A missing marker fails the
    /// test, so that a change in the error's wording cannot let a check pass on nothing.
    fn listed_after(error: &str, marker: &str) -> Vec<String> {
        let (_, listed) = error
            .split_once(marker)
            .unwrap_or_else(|| panic!("no `{marker}` in: {error}"));
        listed
            .split(", ")
            .map(|name| name.trim().trim_matches('`').to_owned())
            .collect()
    }

    /// A build's version as three numbers, without a pre-release or build suffix such as `-dev`.
    fn version(text: &str) -> (u32, u32, u32) {
        let release = text.split(['-', '+']).next().unwrap_or_default();
        let numbers: Vec<u32> = release
            .split('.')
            .map(|number| {
                number
                    .parse()
                    .unwrap_or_else(|_| panic!("`{text}` is no version"))
            })
            .collect();
        assert_eq!(numbers.len(), 3, "`{text}` is no version");
        (numbers[0], numbers[1], numbers[2])
    }

    #[test]
    fn the_kinds_described_are_the_crates_in_its_order() {
        let described: Vec<String> = kinds().into_iter().map(|info| info.kind).collect();
        assert_eq!(described, Content::KINDS);
        // serde names every kind a content reads when it meets one it does not: a kind added to the crate is on
        // that list, which no one keeps by hand.
        let error = serde_json::from_value::<Content>(json!({"kind": "undescribed"}))
            .unwrap_err()
            .to_string();
        assert_eq!(listed_after(&error, "expected one of "), described);
    }

    #[test]
    fn no_field_the_crate_reads_goes_undescribed() {
        // serde names every field a content reads, of whichever kind, when it meets one it does not.
        let error = serde_json::from_value::<Content>(json!({
            "kind": "text",
            "text": "",
            "undescribed": 1
        }))
        .unwrap_err()
        .to_string();
        let listed: BTreeSet<String> = listed_after(&error, "expected one of ")
            .into_iter()
            .collect();
        let described: BTreeSet<String> = std::iter::once("kind".to_owned())
            .chain(
                kinds()
                    .into_iter()
                    .flat_map(|info| info.fields.into_iter().map(|field| field.name)),
            )
            .collect();
        assert_eq!(listed, described, "the fields of every kind");
        // A content with a field of another kind is refused with the fields its own kind has, which says which kind
        // each field belongs to.
        for info in kinds() {
            let stray = if info.kind == "text" {
                "markdown"
            } else {
                "text"
            };
            let mut content = every_field(&info.kind);
            content[stray] = json!("");
            let error = serde_json::from_value::<Content>(content)
                .unwrap_err()
                .to_string();
            let (_, listed) = error
                .split_once("its fields are ")
                .unwrap_or_else(|| panic!("a {}: {error}", info.kind));
            let listed: BTreeSet<&str> = listed.split(", ").map(str::trim).collect();
            let described: BTreeSet<&str> = info
                .fields
                .iter()
                .map(|field| field.name.as_str())
                .collect();
            assert_eq!(listed, described, "a {}", info.kind);
        }
        // An item with a field it does not know is refused with every field it has.
        let error = serde_json::from_value::<Item>(json!({
            "id": "intro",
            "content": every_field("text"),
            "undescribed": 1
        }))
        .unwrap_err()
        .to_string();
        let listed: BTreeSet<String> = listed_after(&error, "expected one of ")
            .into_iter()
            .collect();
        let described: BTreeSet<String> =
            item_fields().into_iter().map(|field| field.name).collect();
        assert_eq!(listed, described, "an item");
    }

    #[test]
    fn every_kinds_fields_are_described_with_their_types_and_whether_a_put_needs_them() {
        for info in kinds() {
            let what = format!("a {}", info.kind);
            let (hash, own): (Vec<FieldInfo>, Vec<FieldInfo>) = info
                .fields
                .iter()
                .cloned()
                .partition(|field| field.name == "hash");
            check_fields::<Content>(&what, &every_field(&info.kind), &["kind"], &own);
            // A control holds no content, and so has no `hash`.
            if crate::Control::KINDS.contains(&info.kind.as_str()) {
                assert!(hash.is_empty(), "{what}");
                assert!(
                    serde_json::from_value::<Content>(by_hash(&info.kind)).is_err(),
                    "{what}"
                );
                continue;
            }
            // `hash` stands in for the kind's content: a content named by it reads, and writes back with the kind's
            // other fields; beside the content it stands for, it is refused.
            let [hash] = hash.as_slice() else {
                panic!("{what} describes no `hash`, or more than one")
            };
            assert!(
                !hash.required && is_of(&json!(HASH), &hash.r#type),
                "{what}"
            );
            let named = by_hash(&info.kind);
            let read: Content = serde_json::from_value(named.clone())
                .unwrap_or_else(|error| panic!("{what} by its hash does not read: {error}"));
            assert_eq!(serde_json::to_value(&read).unwrap(), named, "{what}");
            let mut both = every_field(&info.kind);
            both["hash"] = json!(HASH);
            assert!(serde_json::from_value::<Content>(both).is_err(), "{what}");
            let carries: Vec<&FieldInfo> = own.iter().filter(|field| field.required).collect();
            assert!(!carries.is_empty(), "{what}");
            for field in carries {
                assert!(
                    field.means.contains("`hash`")
                        && hash.means.contains(&format!("`{}`", field.name)),
                    "{what}: `{}` and `hash` say that one stands in for the other",
                    field.name
                );
            }
        }
    }

    #[test]
    fn an_items_own_fields_are_described_with_their_types_and_whether_a_put_needs_them() {
        let full = json!({
            "id": "intro",
            "title": "Where we are",
            "caption": "as of today",
            "content": every_field("markdown")
        });
        check_fields::<Item>("an item", &full, &[], &item_fields());
    }

    #[test]
    fn every_kind_and_field_names_a_build_no_newer_than_this_one() {
        let build = version(BUILD);
        let infos = kinds();
        let fields: Vec<FieldInfo> = item_fields()
            .into_iter()
            .chain(layout_fields())
            .chain(apply_fields())
            .chain(change_fields())
            .chain(value_types())
            .collect();
        let since = infos
            .iter()
            .map(|info| (info.kind.as_str(), info.since.as_str()))
            .chain(infos.iter().flat_map(|info| {
                info.fields
                    .iter()
                    .map(|field| (field.name.as_str(), field.since.as_str()))
            }))
            .chain(
                fields
                    .iter()
                    .map(|field| (field.name.as_str(), field.since.as_str())),
            );
        for (what, since) in since {
            assert!(
                version(since) <= build,
                "`{what}` is since {since}, after this build, {BUILD}: raise the workspace's version to the build \
                 that first has it, rather than name an older one"
            );
        }
        assert_eq!(version("0.2.0-dev"), (0, 2, 0));
    }

    #[test]
    fn every_kind_has_a_limit_and_the_limits_carry_the_crates_numbers() {
        let infos = kinds();
        assert!(infos.iter().all(|info| !info.limits.is_empty()));
        let table = infos.iter().find(|info| info.kind == "table").unwrap();
        assert!(table.limits[0].contains("1,000"), "{:?}", table.limits);
        assert!(table.limits[1].contains("250,000"), "{:?}", table.limits);
        let image = infos.iter().find(|info| info.kind == "image").unwrap();
        assert!(image.limits[0].contains("16 MiB"), "{:?}", image.limits);
        for text in infos
            .iter()
            .filter(|info| ["text", "markdown"].contains(&info.kind.as_str()))
        {
            assert!(
                text.limits
                    .iter()
                    .any(|limit| limit.contains(&thousands(MAX_LINE_BYTES))),
                "{:?}",
                text.limits
            );
        }
        assert!(
            image.limits[1].contains("16,384") && image.limits[1].contains("50,000,000"),
            "{:?}",
            image.limits
        );
    }

    #[test]
    fn a_layouts_node_fields_are_the_ones_the_crate_reads_with_their_types() {
        let error = serde_json::from_value::<crate::Node>(json!({"item": "a", "undescribed": 1}))
            .unwrap_err()
            .to_string();
        let listed: BTreeSet<String> = listed_after(&error, "expected one of ")
            .into_iter()
            .collect();
        let fields = layout_fields();
        let described: BTreeSet<String> = fields.iter().map(|field| field.name.clone()).collect();
        assert_eq!(listed, described);

        let node = json!({"row": [{"item": "a"}], "weight": 2});
        let column = json!({"column": [{"item": "b"}]});
        for field in &fields {
            let sample = match field.name.as_str() {
                "column" => &column["column"],
                "item" => &node["row"][0]["item"],
                name => &node[name],
            };
            assert!(
                is_of(sample, &field.r#type),
                "`{}` is not a {}",
                field.name,
                field.r#type
            );
        }
        assert!(serde_json::from_value::<crate::Node>(node).is_ok());
        assert!(serde_json::from_value::<crate::Node>(column).is_ok());
    }

    #[test]
    fn a_board_applys_fields_are_the_ones_the_crate_reads_with_their_types() {
        // serde names every field of a request it reads when it meets one it does not.
        let error = serde_json::from_value::<Request>(
            json!({"command": "board_apply", "board": "plan", "undescribed": 1}),
        )
        .unwrap_err()
        .to_string();
        let listed: BTreeSet<String> = listed_after(&error, "expected one of ")
            .into_iter()
            .collect();
        let fields = apply_fields();
        let described: BTreeSet<String> = std::iter::once("board".to_owned())
            .chain(fields.iter().map(|field| field.name.clone()))
            .collect();
        assert_eq!(listed, described);
        let full = json!({
            "command": "board_apply",
            "board": "plan",
            "title": "The plan",
            "items": [{"id": "intro", "content": every_field("text")}],
            "layout": {"item": "intro"},
            "state": {"bpm": 90},
            "show": true,
            "reset_state": true
        });
        check_fields::<Request>("a board_apply", &full, &["command", "board"], &fields);
    }

    #[test]
    fn a_patchs_changes_are_the_crates_in_its_order_with_their_types() {
        let fields = change_fields();
        let names: Vec<&str> = fields.iter().map(|field| field.name.as_str()).collect();
        assert_eq!(names, crate::Change::NAMES);
        let samples = [
            json!({"id": "intro", "content": every_field("text")}),
            json!("intro"),
            json!({"item": "intro", "caption": "as of today"}),
            json!({"item": "intro"}),
            json!("The plan"),
            json!({"bpm": 90, "swing": null}),
        ];
        for (field, sample) in fields.iter().zip(&samples) {
            assert!(
                is_of(sample, &field.r#type),
                "`{}` is not a {}",
                field.name,
                field.r#type
            );
            let change = json!({ field.name.as_str(): sample });
            assert!(
                serde_json::from_value::<crate::Change>(change.clone()).is_ok(),
                "{change}"
            );
        }
    }

    #[test]
    fn the_types_of_a_state_value_are_the_crates_with_their_json_types() {
        let types = value_types();
        let names: Vec<&str> = types.iter().map(|info| info.name.as_str()).collect();
        assert_eq!(names, crate::StateType::ALL.map(crate::StateType::name));
        for (info, sample) in types.iter().zip([json!(90), json!(true), json!("Am")]) {
            assert!(is_of(&sample, &info.r#type), "{}", info.name);
            let value: crate::StateValue = serde_json::from_value(sample).unwrap();
            assert_eq!(value.type_of().name(), info.name);
        }
        assert!(types[2].means.contains("65,536"), "{}", types[2].means);
        assert!(types[2].means.contains("1,048,576"), "{}", types[2].means);
    }

    #[test]
    fn a_canvas_describes_the_requests_it_answers_with_everything_else_this_crate_says() {
        let described = description();
        assert_eq!(described.build, BUILD);
        assert_eq!(described.protocol, PROTOCOL_VERSION);
        assert_eq!(described.requests, answered());
        assert!(
            described
                .requests
                .iter()
                .any(|command| command == "describe")
        );
        for (later, arrives) in NOT_YET {
            assert!(Request::COMMANDS.contains(later), "`{later}` is no request");
            assert!(!described.requests.iter().any(|command| command == later));
            assert!(!arrives.is_empty());
        }
        assert_eq!(
            described.requests.len() + NOT_YET.len() + FOR_TESTS.len(),
            Request::COMMANDS.len()
        );
        // A canvas started for tests answers the requests for tests too, in the protocol's order, and says all else
        // as one with a window says it.
        let for_tests = description_when(true);
        assert_eq!(for_tests.requests, answered_when(true));
        assert_eq!(
            for_tests.requests.len(),
            described.requests.len() + FOR_TESTS.len()
        );
        for command in FOR_TESTS {
            assert!(
                Request::COMMANDS.contains(command),
                "`{command}` is no request"
            );
            assert!(
                for_tests
                    .requests
                    .iter()
                    .any(|answered| answered == command)
            );
            assert!(
                !described
                    .requests
                    .iter()
                    .any(|answered| answered == command)
            );
        }
        assert_eq!(
            Description {
                requests: described.requests.clone(),
                ..for_tests
            },
            described
        );
        assert_eq!(described.kinds, kinds());
        assert_eq!(described.item, item_fields());
        assert_eq!(described.layout, layout_fields());
        assert_eq!(described.apply, apply_fields());
        assert_eq!(described.changes, change_fields());
        assert_eq!(described.values, value_types());
        assert_eq!(described.limits.len(), 19);
        assert_eq!(described.limits["content_bytes"], 16 * 1024 * 1024);
        assert_eq!(described.limits["state_names"], 1_000);
        assert_eq!(described.limits["state_text_bytes"], 65_536);
        assert_eq!(described.limits["state_bytes"], 1_048_576);
        assert_eq!(described.limits["layout_depth"], 32);
        assert_eq!(described.limits["patch_changes"], 1_000);
        assert_eq!(described.limits["id_bytes"], 64);

        let written = serde_json::to_value(&described).unwrap();
        let read: Description = serde_json::from_value(written).unwrap();
        assert_eq!(read, described);
        // A description of another build, with a field this one does not know and without the ones it lacks.
        let other: Description = serde_json::from_value(
            json!({"build": "0.0.9", "requests": ["status"], "actions": []}),
        )
        .unwrap();
        assert_eq!(other.build, "0.0.9");
        assert!(other.kinds.is_empty() && other.limits.is_empty());
        assert!(other.apply.is_empty() && other.changes.is_empty() && other.values.is_empty());
        // A limit in a shape this build does not read is passed over, and the rest of the description reads.
        let shaped: Description = serde_json::from_value(json!({
            "build": "0.9.0",
            "limits": {"content_bytes": 1, "frame_secs": 0.5, "snapshot_side": [16, 4096], "label_bytes": 7}
        }))
        .unwrap();
        assert_eq!(
            shaped.limits,
            BTreeMap::from([
                ("content_bytes".to_owned(), 1),
                ("label_bytes".to_owned(), 7)
            ])
        );
        assert!(serde_json::from_value::<Description>(json!({"requests": []})).is_err());
    }

    #[test]
    fn counts_read_as_the_page_writes_them() {
        assert_eq!(thousands(7), "7");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_000), "1,000");
        assert_eq!(thousands(50_000_000_u64), "50,000,000");
        assert_eq!(bytes(16 * 1024 * 1024), "16 MiB");
        assert_eq!(bytes(4_096), "4,096 bytes");
        assert_eq!(bytes(1024 * 1024 + 1), "1,048,577 bytes");
    }

    #[test]
    fn a_description_reads_back_as_it_was_written_and_with_fields_a_newer_canvas_adds() {
        let infos = kinds();
        let mut written = serde_json::to_value(&infos).unwrap();
        assert_eq!(written[0]["fields"][0]["type"], "string");
        let read: Vec<KindInfo> = serde_json::from_value(written.clone()).unwrap();
        assert_eq!(read, infos);

        written[0]["live"] = json!(["scroll"]);
        written[0]["fields"][0]["default"] = json!("");
        let read: Vec<KindInfo> = serde_json::from_value(written).unwrap();
        assert_eq!(read, infos);
    }

    #[test]
    fn a_description_reads_without_the_fields_an_older_canvas_lacks_but_not_without_a_name() {
        let kind: KindInfo = serde_json::from_value(json!({"kind": "chart"})).unwrap();
        assert_eq!(kind.kind, "chart");
        assert!(kind.shows.is_empty() && kind.since.is_empty());
        assert!(kind.fields.is_empty() && kind.limits.is_empty());
        let field: FieldInfo = serde_json::from_value(json!({"name": "wrap"})).unwrap();
        assert_eq!(field.name, "wrap");
        assert!(!field.required && field.r#type.is_empty() && field.since.is_empty());

        assert!(serde_json::from_value::<KindInfo>(json!({"shows": "a chart"})).is_err());
        assert!(serde_json::from_value::<FieldInfo>(json!({"type": "string"})).is_err());
    }
}
