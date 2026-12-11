//! What `canvas board apply` reads: a board's document, from a file or stdin, with the files its items name read as
//! `canvas item put --file` reads them, each named in the call by its content's hash; what `canvas board patch`
//! reads: a list of changes to a board, whose puts' files are read so ([`read_patch`]); and what `canvas state set`
//! reads from a file or stdin: values of a board's state ([`read_values`]).
//!
//! A document is the JSON of a `board_apply` request without its command and board: `title`, `items`, `layout` and
//! `state`, each of which may be left out. An item is as `item_put` carries it, and its content may give `file`, a
//! path, in place of the kind's own field. The command line reads every item on its own, so that a problem in one
//! leaves the rest to be checked, and checks the document as the canvas does, with the canvas's own checks
//! ([`document_problems`], [`state_problems`]), so that it answers with every problem the document shows, each with its
//! place, before anything goes out. What only the canvas can check, an image's pixels and a content named by its hash,
//! the canvas checks, and answers so as well.

use std::collections::{BTreeMap, HashSet};
use std::fmt;

use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;
use symbios_canvas_protocol::{
    Change, Code, Content, ContentHash, Failure, Id, Item, ItemSet, Kind, MAX_LAYOUT_NODES,
    MAX_LINE_BYTES, MAX_PATCH_CHANGES, MAX_STATE_NAMES, Node, Problem, SharedCells, State,
    StateType, StateValue, check_label, check_layouts_len, check_state_change, control_problems,
    document_problems, state_problems, table_cap_failure,
};

use crate::Env;
use crate::content;

/// A board's document, read and checked, its files named by their hashes: what a `board_apply` call carries, and
/// the files its contents come from.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    /// The title on the board's tab; the board's id when the document gives none.
    pub title: Option<String>,
    /// The board's items, in their order.
    pub items: Vec<Item>,
    /// The board's layout; the default, one column, when the document gives none.
    pub layout: Option<Node>,
    /// The names of the board's state, each with its starting value; none when the document declares none.
    pub state: State,
    /// The files the items name, each once, in the order the document first names them.
    pub files: Vec<Named>,
}

/// A file an item names, and the content read from it.
#[derive(Debug, Clone, PartialEq)]
pub struct Named {
    /// The hash of the content as the store keeps it, which the item names.
    pub hash: ContentHash,
    /// The kind the file is read as.
    pub kind: String,
    /// The path, as the document gives it.
    pub path: String,
    /// Where the document first names it, for a problem with it later.
    pub at: String,
    /// The item that first names it.
    pub item: Id,
}

impl Named {
    /// The content's bytes as the store keeps them, read again, for a put; or, for a file that changed since it was
    /// read first, the problem at its place, as the item names what it held then. A pipe gives its bytes once, so
    /// that one read again gives none or others: its problem says so.
    pub fn stored(&self, env: &Env) -> Result<Vec<u8>, Problem> {
        let read = content::load(&self.kind, Some(&self.path), None, env)
            .and_then(|content| content.stored().map(std::borrow::Cow::into_owned));
        let problem = |failure: Failure| Problem::new(&self.at, Some(&self.item), failure);
        let given_once = || {
            std::fs::metadata(&self.path)
                .is_ok_and(|meta| !meta.is_file())
                .then(|| {
                    problem(Failure::new(
                        Code::Io,
                        format!(
                            "{} is not a file on disk, and gave its content once: the command reads a file \
                             twice, once to name its content and once to send it",
                            self.path
                        ),
                        "write it to a file first, and name that file",
                    ))
                })
        };
        let bytes = match read {
            Ok(bytes) => bytes,
            Err(failure) => return Err(given_once().unwrap_or_else(|| problem(failure))),
        };
        if ContentHash::of(&bytes) != self.hash {
            return Err(given_once().unwrap_or_else(|| {
                problem(Failure::new(
                    Code::Io,
                    format!("{} changed while the command read it", self.path),
                    "apply the document again once the file is written",
                ))
            }));
        }
        Ok(bytes)
    }
}

/// A document as it is written: its items, its layout and its state, kept as their text, each read on its own after.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written<'a> {
    #[serde(default)]
    title: Option<String>,
    #[serde(default, borrow)]
    items: Vec<&'a RawValue>,
    #[serde(default, borrow)]
    layout: Option<&'a RawValue>,
    #[serde(default, borrow)]
    state: Option<&'a RawValue>,
}

/// A document's `state` as it is written: each name as written with its starting value's text, in the order written,
/// a name given twice twice, so that each name and each value is read on its own.
struct WrittenState<'a>(Vec<(String, &'a RawValue)>);

impl<'de: 'a, 'a> Deserialize<'de> for WrittenState<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries<'a>(std::marker::PhantomData<&'a ()>);

        impl<'de: 'a, 'a> Visitor<'de> for Entries<'a> {
            type Value = WrittenState<'a>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object of names, each with its starting value")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::new();
                while let Some((name, value)) = map.next_entry::<String, &'a RawValue>()? {
                    entries.push((name, value));
                }
                Ok(WrittenState(entries))
            }
        }

        deserializer.deserialize_map(Entries(std::marker::PhantomData))
    }
}

/// What is read of an item first: its id, for its problems, and whether its content names a file. Anything else is
/// passed over, and read with the item.
#[derive(Deserialize)]
struct Glance {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    content: Option<ContentGlance>,
}

/// What is read of a content first: whether it gives `file`.
#[derive(Deserialize)]
struct ContentGlance {
    #[serde(default)]
    file: Option<serde_json::Value>,
}

/// An item whose content names a file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileItem {
    id: Id,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    caption: Option<String>,
    content: FileContent,
}

/// A content that names a file: its kind, the path, and for an image its words.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileContent {
    kind: String,
    file: String,
    #[serde(default)]
    alt: Option<String>,
}

/// What every problem of a document that does not read is told to do.
const UNREAD_HINT: &str = "write the document as JSON: {\"title\": ..., \"items\": [...], \"layout\": ..., \"state\": \
                           {...}}, each item as `item_put` carries it, whose content may give \"file\" in place of its \
                           own field; `canvas help board apply` shows one, and `canvas kinds` lists each kind's fields";

/// What a document's `state` that is not an object of names is told to do.
const STATE_HINT: &str = "write the state as an object of names, each with its starting value: a number, true or \
                          false, or a string, such as {\"bpm\": 90, \"key\": \"Am\"}";

/// What every problem of a patch that does not read is told to do.
const PATCH_HINT: &str = "write the patch as a JSON list of changes, each an object of one key: {\"put\": <item>}, \
                          {\"remove\": \"<item>\"}, {\"set\": {\"item\": \"<item>\", \"caption\": ...}}, \
                          {\"layout\": <node>}, {\"title\": ...} or {\"state\": {\"<name>\": <value>, ...}}; \
                          `canvas help board patch` says more";

/// What a layout that does not read is told to do.
const LAYOUT_HINT: &str = "write each node as an object with one of `row`, `column` or `item`, and a `weight` if it \
                           needs one; `canvas help layout set` says more";

/// A patch, read and checked, its files named by their hashes: what a `board_patch` call carries, and the files its
/// puts' contents come from.
#[derive(Debug, Clone, PartialEq)]
pub struct Patch {
    /// The changes, in their order.
    pub changes: Vec<Change>,
    /// The files the puts name, each once, in the order the patch first names them.
    pub files: Vec<Named>,
}

/// A patch written as the request without its command and board.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenPatch<'a> {
    #[serde(borrow)]
    changes: Vec<&'a RawValue>,
}

/// What is read of a change first: the keys it gives, each kept as its text, `null` too.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeGlance<'a> {
    #[serde(default, borrow, deserialize_with = "given")]
    put: Option<&'a RawValue>,
    #[serde(default, borrow, deserialize_with = "given")]
    remove: Option<&'a RawValue>,
    #[serde(default, borrow, deserialize_with = "given")]
    set: Option<&'a RawValue>,
    #[serde(default, borrow, deserialize_with = "given")]
    layout: Option<&'a RawValue>,
    #[serde(default, borrow, deserialize_with = "given")]
    title: Option<&'a RawValue>,
    #[serde(default, borrow, deserialize_with = "given")]
    state: Option<&'a RawValue>,
}

/// A key's text, kept when it is `null` as well, which would read as no key at all.
fn given<'de: 'a, 'a, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<&'a RawValue>, D::Error> {
    <&RawValue>::deserialize(deserializer).map(Some)
}

/// What is read of a `set` first: the item it names, for its problems.
#[derive(Deserialize)]
struct SetGlance {
    #[serde(default)]
    item: Option<String>,
}

/// The document in the file at `path`, or on stdin when there is none, read and checked, with each file an item
/// names read as its kind and named by its content's hash; or every problem found, each with its place
/// ([`Failure::document`]). A document past the most a call carries is refused before it is read. A relative path in
/// it starts in the directory the command runs in, as for every command.
pub fn read(path: Option<&str>, env: &Env) -> Result<Document, Failure> {
    read_text(&text_of(path, env, Failure::document)?, env)
}

/// The document `text`, read and checked as [`read`] reads the text of a file: one a kit command wrote
/// ([`crate::kit`]), for one.
pub fn read_text(text: &str, env: &Env) -> Result<Document, Failure> {
    let written: Written<'_> = serde_json::from_str(text)
        .map_err(|error| Failure::document(vec![unread("document", UNREAD_HINT, &error)]))?;

    // A layout that does not read, or is longer as it travels than a layout may be, is the document's last problem.
    let (layout, layout_problem) = match written.layout {
        None => (None, None),
        Some(raw) => match serde_json::from_str::<Option<Node>>(raw.get()) {
            Err(error) => (
                None,
                Some(Problem::new("layout", None, unread_layout(&error))),
            ),
            Ok(layout) => match travelling_len(layout.as_ref()).and_then(Node::check_text_len) {
                Ok(()) => (layout, None),
                // Spaces do not travel: only far more nodes than a layout may have make one this long.
                Err(failure) => (
                    None,
                    Some(Problem::new(
                        "layout",
                        None,
                        Failure {
                            hint: format!(
                                "lay out fewer items: a layout has at most {MAX_LAYOUT_NODES} nodes, and the items it \
                                 does not name follow below it, in the order they were put"
                            ),
                            ..failure
                        },
                    )),
                ),
            },
        },
    };
    // Each item glanced at first, for its id, which the document's checks need before the item is read.
    let glanced: Vec<(&RawValue, Option<Glance>)> = written
        .items
        .iter()
        .map(|raw| (*raw, serde_json::from_str(raw.get()).ok()))
        .collect();
    let mut items = Vec::with_capacity(glanced.len());
    // Where each item that read is among the document's items, for the checks of its controls.
    let mut read_at = Vec::with_capacity(glanced.len());
    let mut files: Vec<Named> = Vec::new();
    let mut named = HashSet::new();
    // The tables the items carry share one budget, as the canvas reads them in the call; a table read from a file
    // travels by its hash, and is not counted.
    let tables = SharedCells::begin();
    let mut problems = document_problems(
        written.title.as_deref(),
        &glanced,
        |(_, glance)| glanced_id(glance.as_ref()),
        layout.as_ref(),
        |index, (raw, glance)| {
            let ItemRead { item, file } = match item(raw.get(), glance.as_ref(), env) {
                Ok(read) => read,
                Err(failure) => return Some(failure),
            };
            if let Some((hash, kind, path)) = file
                && named.insert(hash.clone())
            {
                files.push(Named {
                    hash,
                    kind,
                    path,
                    at: format!("items[{index}]"),
                    item: item.id.clone(),
                });
            }
            items.push(item);
            read_at.push(index);
            None
        },
    );
    drop(tables);
    problems.extend(layout_problem);
    let StateWritten {
        state,
        problems: state_problems,
        declared,
    } = read_state(written.state);
    problems.extend(state_problems);
    // The values the controls show, last, as the canvas checks them: a state that does not read says nothing of them.
    if let Some(declared) = declared {
        problems.extend(control_problems(read_at.into_iter().zip(&items), |name| {
            declared.get(name.as_str()).copied()
        }));
    }
    if !problems.is_empty() {
        return Err(Failure::document(problems));
    }
    Ok(Document {
        title: written.title,
        items,
        layout,
        state,
        files,
    })
}

/// A document's `state` as [`read_state`] reads it.
struct StateWritten {
    /// The names whose starting values read, each with its starting value.
    state: State,
    /// Every problem found.
    problems: Vec<Problem>,
    /// The type of each name's starting value, by the name as written, or `None` for a starting value that does not
    /// read; nothing at all for a state that is not an object of names, which says nothing of the names it declares.
    declared: Option<BTreeMap<String, Option<StateType>>>,
}

/// A document's `state`, as it is written, read name by name and checked as the canvas checks it
/// ([`state_problems`]), each name and each starting value on its own, so that one with a problem leaves the rest to
/// be checked; with every problem found, each at its place, after those the canvas's checks find a name given twice.
/// A state that is not an object of names is one problem, at `state`.
fn read_state(written: Option<&RawValue>) -> StateWritten {
    let Some(written) = written else {
        return StateWritten {
            state: State::new(),
            problems: Vec::new(),
            declared: Some(BTreeMap::new()),
        };
    };
    let entries = match serde_json::from_str::<WrittenState<'_>>(written.get()) {
        Ok(WrittenState(entries)) => entries,
        Err(error) => {
            let failure = Failure::new(
                Code::BadDocument,
                format!("the state does not read: {}", without_place(&error)),
                STATE_HINT,
            );
            return StateWritten {
                state: State::new(),
                problems: vec![Problem::new("state", None, failure)],
                declared: None,
            };
        }
    };
    let mut read: BTreeMap<String, Result<StateValue, Failure>> = BTreeMap::new();
    let mut twice = Vec::new();
    for (name, raw) in entries {
        let value = StateValue::read(&name, raw);
        if read.contains_key(&name) {
            if !twice.contains(&name) {
                twice.push(name);
            }
            continue;
        }
        read.insert(name, value);
    }
    let mut problems = state_problems(
        read.iter()
            .map(|(name, value)| (name.as_str(), value.as_ref())),
    );
    twice.sort();
    for name in twice {
        let at = if Id::new(name.as_str()).is_ok() {
            format!("state.{name}")
        } else {
            "state".to_owned()
        };
        problems.push(Problem::new(
            at,
            None,
            Failure::new(
                Code::BadDocument,
                format!("`{name}` is declared twice in `state`"),
                "declare each name once, with its starting value",
            ),
        ));
    }
    let declared = read
        .iter()
        .map(|(name, value)| (name.clone(), value.as_ref().ok().map(StateValue::type_of)))
        .collect();
    let state = read
        .into_iter()
        .filter_map(|(name, value)| Some((Id::new(name).ok()?, value.ok()?)))
        .collect();
    StateWritten {
        state,
        problems,
        declared: Some(declared),
    }
}

/// The values a `state set` sends, from the file at `path`, or from stdin when there is none: the JSON object
/// `{"<name>": <value>, ...}`, each name an id given once, at most [`MAX_STATE_NAMES`] of them, and each value a
/// number, true or false, or a string within its caps, sent as typed; or every problem found, each at its value's
/// place, `values.bpm` ([`Failure::values`]). Whether the board declares each name, and of which type, the canvas
/// checks. Values past the most a call carries are refused before they are read.
pub fn read_values(path: Option<&str>, env: &Env) -> Result<State, Failure> {
    let text = text_of(path, env, Failure::values)?;
    let entries = match serde_json::from_str::<WrittenState<'_>>(&text) {
        Ok(WrittenState(entries)) => entries,
        Err(error) => {
            return Err(Failure::values(vec![Problem::new(
                format!("line {}, column {}", error.line(), error.column()),
                None,
                Failure::new(
                    Code::BadDocument,
                    format!("the values do not read: {}", without_place(&error)),
                    "write the values as a JSON object of names, each with its value: a number, true or false, or \
                     a string, such as {\"bpm\": 120, \"key\": \"Am\"}",
                ),
            )]));
        }
    };
    if entries.len() > MAX_STATE_NAMES {
        return Err(Failure::new(
            Code::TooLarge,
            format!(
                "the values name {} names, past the {MAX_STATE_NAMES} a board's state holds",
                entries.len()
            ),
            "set fewer values at once",
        ));
    }
    let mut values = State::new();
    let mut problems = Vec::new();
    for (name, raw) in entries {
        let id = match Id::new(name.as_str()) {
            Ok(id) => id,
            Err(error) => {
                let mut failure = Failure::from(error);
                failure.message = format!("the name `{name}` is not an id: {}", failure.message);
                problems.push(Problem::new("values", None, failure));
                continue;
            }
        };
        let at = format!("values.{name}");
        if values.contains_key(&id) {
            problems.push(Problem::new(
                at,
                None,
                Failure::new(
                    Code::BadDocument,
                    format!("`{name}` is given twice"),
                    "give each name once, with its value",
                ),
            ));
            continue;
        }
        match StateValue::read(&name, raw).and_then(|value| value.check(&name).map(|()| value)) {
            Ok(value) => {
                values.insert(id, value);
            }
            Err(failure) => problems.push(Problem::new(at, None, failure)),
        }
    }
    if !problems.is_empty() {
        return Err(Failure::values(problems));
    }
    Ok(values)
}

/// The text of the document in the file at `path`, or on stdin when there is none: no longer than a call carries,
/// past a byte order mark, and UTF-8, or a problem at the place of the first byte that is not, which `problems`
/// says as a document's or a patch's.
fn text_of(
    path: Option<&str>,
    env: &Env,
    problems: fn(Vec<Problem>) -> Failure,
) -> Result<String, Failure> {
    let (mut bytes, from) = content::read_up_to(path, MAX_LINE_BYTES, env)?;
    if bytes.len() > MAX_LINE_BYTES {
        return Err(Failure::new(
            Code::TooLarge,
            format!("{from} holds more than the {MAX_LINE_BYTES} bytes a document may hold"),
            "name large contents with \"file\", which travel once and on their own, or send less at once",
        ));
    }
    if bytes.starts_with("\u{feff}".as_bytes()) {
        bytes.drain(.."\u{feff}".len());
    }
    String::from_utf8(bytes).map_err(|error| {
        // Where the first byte that is not UTF-8 stands, as the place of a document that does not read is said.
        let read = &error.as_bytes()[..error.utf8_error().valid_up_to()];
        let line = read.iter().filter(|byte| **byte == b'\n').count() + 1;
        let column = read.len()
            - read
                .iter()
                .rposition(|byte| *byte == b'\n')
                .map_or(0, |end| end + 1)
            + 1;
        problems(vec![Problem::new(
            format!("line {line}, column {column}"),
            None,
            Failure::new(
                Code::BadDocument,
                format!("{from} is not UTF-8 there: {}", error.utf8_error()),
                "write the document as JSON in UTF-8",
            ),
        )])
    })
}

/// The problem of a document or a patch, as `what` names it, that does not read as JSON of its shape, at its line
/// and column.
fn unread(what: &str, hint: &str, error: &serde_json::Error) -> Problem {
    Problem::new(
        format!("line {}, column {}", error.line(), error.column()),
        None,
        Failure::new(
            Code::BadDocument,
            format!("the {what} does not read: {}", without_place(error)),
            hint,
        ),
    )
}

/// The failure of a layout that does not read.
fn unread_layout(error: &serde_json::Error) -> Failure {
    Failure::new(
        Code::BadLayout,
        format!("the layout does not read: {}", without_place(error)),
        LAYOUT_HINT,
    )
}

/// How many bytes `layout` takes in the call, written as the call writes it, which the canvas counts against a
/// layout's cap: the spaces of the document do not count, and a weight counts as it travels, `2` as `2.0`.
fn travelling_len(layout: Option<&Node>) -> Result<usize, Failure> {
    serde_json::to_string(&layout)
        .map(|text| text.len())
        .map_err(|error| {
            Failure::new(
                Code::Internal,
                format!("the layout could not be written for the call: {error}"),
                "this is a bug in this command line: report it with the command",
            )
        })
}

/// The patch in the file at `path`, or on stdin when there is none: its list of changes, or the request without its
/// command and board, `{"changes": [...]}`. Each change is read on its own, and checked as far as that can be told
/// without the board, a put as an item of a document is, its file read as its kind and named by its content's hash;
/// or every problem found, each at its change ([`Failure::patch`]). What needs the board, the canvas checks against
/// it, and answers so as well. A patch past the most a call carries is refused before it is read.
pub fn read_patch(path: Option<&str>, env: &Env) -> Result<Patch, Failure> {
    let text = text_of(path, env, Failure::patch)?;
    let unread_patch =
        |error: serde_json::Error| Failure::patch(vec![unread("patch", PATCH_HINT, &error)]);
    let written: Vec<&RawValue> = if text.trim_start().starts_with('[') {
        serde_json::from_str(&text).map_err(unread_patch)?
    } else {
        serde_json::from_str::<WrittenPatch<'_>>(&text)
            .map_err(unread_patch)?
            .changes
    };
    if written.len() > MAX_PATCH_CHANGES {
        return Err(Failure::patch(vec![Problem::new(
            "changes",
            None,
            Failure::new(
                Code::TooLarge,
                format!(
                    "the patch has {} changes, past the {MAX_PATCH_CHANGES} one patch carries",
                    written.len()
                ),
                "send the rest in a patch of their own, or the whole board with `canvas board apply`",
            ),
        )]));
    }
    let mut changes = Vec::with_capacity(written.len());
    let mut files: Vec<Named> = Vec::new();
    let mut named = HashSet::new();
    let mut problems = Vec::new();
    let mut layouts = 0;
    // The tables the puts carry share one budget, as the canvas reads them in the call.
    let tables = SharedCells::begin();
    for (index, raw) in written.iter().enumerate() {
        let at = format!("changes[{index}]");
        match change(raw.get(), env, &mut layouts) {
            Ok((change, file)) => {
                if let (Change::Put(item), Some((hash, kind, path))) = (&change, file)
                    && named.insert(hash.clone())
                {
                    files.push(Named {
                        hash,
                        kind,
                        path,
                        at,
                        item: item.id.clone(),
                    });
                }
                changes.push(change);
            }
            Err((item, failure)) => problems.push(Problem::new(at, item.as_ref(), failure)),
        }
    }
    drop(tables);
    if !problems.is_empty() {
        return Err(Failure::patch(problems));
    }
    Ok(Patch { changes, files })
}

/// A change read and checked, and for a put whose content names a file, that file, as [`ItemRead`] gives it.
type ChangeRead = (Change, Option<(ContentHash, String, String)>);

/// One change, read from its text and checked as far as that can be told without the board; or its problem, with
/// the item it is about where that reads. `layouts` counts the bytes of the patch's layouts read so far, as they
/// travel, which they share ([`check_layouts_len`]).
fn change(text: &str, env: &Env, layouts: &mut usize) -> Result<ChangeRead, (Option<Id>, Failure)> {
    let unread = |error: &serde_json::Error| {
        Failure::new(
            Code::BadDocument,
            format!("the change does not read: {}", without_place(error)),
            PATCH_HINT,
        )
    };
    let ChangeGlance {
        put,
        remove,
        set,
        layout,
        title,
        state,
    } = serde_json::from_str(text).map_err(|error| (None, unread(&error)))?;
    let given: Vec<Key<'_>> = [
        put.map(Key::Put),
        remove.map(Key::Remove),
        set.map(Key::Set),
        layout.map(Key::Layout),
        title.map(Key::Title),
        state.map(|_| Key::State),
    ]
    .into_iter()
    .flatten()
    .collect();
    let [key] = given.as_slice() else {
        let has = if given.is_empty() {
            "none".to_owned()
        } else {
            given
                .iter()
                .map(|key| format!("`{}`", key.name()))
                .collect::<Vec<_>>()
                .join(" and ")
        };
        return Err((
            None,
            Failure::new(
                Code::BadDocument,
                format!(
                    "a change is an object of one key, one of {}, and this one has {has}",
                    Change::NAMES.join(", ")
                ),
                PATCH_HINT,
            ),
        ));
    };
    match *key {
        Key::Put(raw) => {
            let glance: Option<Glance> = serde_json::from_str(raw.get()).ok();
            let ItemRead { item, file } = item(raw.get(), glance.as_ref(), env)
                .map_err(|failure| (glanced_id(glance.as_ref()), failure))?;
            Ok((Change::Put(item), file))
        }
        Key::Remove(raw) => {
            let id = serde_json::from_str(raw.get()).map_err(|error| (None, unread(&error)))?;
            Ok((Change::Remove(id), None))
        }
        Key::Set(raw) => {
            let set: ItemSet = serde_json::from_str(raw.get()).map_err(|error| {
                let item = serde_json::from_str::<SetGlance>(raw.get())
                    .ok()
                    .and_then(|glance| Id::new(glance.item?).ok());
                (item, unread(&error))
            })?;
            match set.check() {
                Ok(()) => Ok((Change::Set(set), None)),
                Err(failure) => Err((Some(set.item), failure)),
            }
        }
        Key::Layout(raw) => {
            let layout: Option<Node> =
                serde_json::from_str(raw.get()).map_err(|error| (None, unread_layout(&error)))?;
            *layouts += travelling_len(layout.as_ref()).map_err(|failure| (None, failure))?;
            check_layouts_len(*layouts).map_err(|failure| (None, failure))?;
            if let Some(layout) = &layout {
                layout.check().map_err(|failure| (None, failure))?;
            }
            Ok((Change::Layout(layout), None))
        }
        Key::Title(raw) => {
            let title: String =
                serde_json::from_str(raw.get()).map_err(|error| (None, unread(&error)))?;
            check_label("title", &title).map_err(|failure| (None, failure))?;
            Ok((Change::Title(title), None))
        }
        // Read as the canvas reads it, which refuses a name given twice.
        Key::State => {
            let change: Change =
                serde_json::from_str(text).map_err(|error| (None, unread(&error)))?;
            if let Change::State(names) = &change {
                check_state_change(names).map_err(|failure| (None, failure))?;
            }
            Ok((change, None))
        }
    }
}

/// The key a change gives, with its text.
#[derive(Clone, Copy)]
enum Key<'a> {
    Put(&'a RawValue),
    Remove(&'a RawValue),
    Set(&'a RawValue),
    Layout(&'a RawValue),
    Title(&'a RawValue),
    /// Read with the whole change, as the canvas reads it.
    State,
}

impl Key<'_> {
    /// The key's name.
    fn name(self) -> &'static str {
        match self {
            Self::Put(_) => "put",
            Self::Remove(_) => "remove",
            Self::Set(_) => "set",
            Self::Layout(_) => "layout",
            Self::Title(_) => "title",
            Self::State => "state",
        }
    }
}

/// One item as it reads: the item, and when its content names a file, that file.
struct ItemRead {
    item: Item,
    /// The hash of the content read from the file, the kind it was read as, and the path.
    file: Option<(ContentHash, String, String)>,
}

/// The id a glance at an item found, where it reads as one.
fn glanced_id(glance: Option<&Glance>) -> Option<Id> {
    glance
        .and_then(|glance| glance.id.as_deref())
        .and_then(|id| Id::new(id).ok())
}

/// One item, read from its text, at which `glance` was had, and checked as the canvas checks it, but for what only
/// the canvas can check: an image's pixels, and a content named by its hash. As `item_put` carries it, or, when its
/// content names a file, with that file read as its kind and named by its content's hash, which comes with the
/// kind and the path.
fn item(text: &str, glance: Option<&Glance>, env: &Env) -> Result<ItemRead, Failure> {
    let unread = |error: &serde_json::Error| {
        table_cap_failure(error).unwrap_or_else(|| {
            Failure::new(
                Code::BadDocument,
                format!("the item does not read: {}", without_place(error)),
                UNREAD_HINT,
            )
        })
    };
    let file = glance
        .and_then(|glance| glance.content.as_ref())
        .and_then(|content| content.file.as_ref());
    let Some(file) = file else {
        let item: Item = serde_json::from_str(text).map_err(|error| unread(&error))?;
        item.check_labels()?;
        item.content.check()?;
        return Ok(ItemRead { item, file: None });
    };
    if !file.is_string() {
        return Err(Failure::new(
            Code::BadDocument,
            format!("an item's `file` is a path, as a string, not {file}"),
            UNREAD_HINT,
        ));
    }
    let FileItem {
        id,
        title,
        caption,
        content: FileContent { kind, file, alt },
    } = serde_json::from_str(text).map_err(|error| unread(&error))?;
    // The words first, as the canvas checks them, and before the file is read.
    for (what, label) in [("title", &title), ("caption", &caption), ("alt", &alt)] {
        if let Some(label) = label {
            check_label(what, label)?;
        }
    }
    // Said as a document says it: `load` would name the flag that `item put` takes.
    if alt.is_some() && kind != "image" && Content::KINDS.contains(&kind.as_str()) {
        return Err(Failure::new(
            Code::BadDocument,
            format!("`alt` is for an image, and this item is a {kind}"),
            "leave `alt` out of its content, or name an image",
        ));
    }
    let failed = |failure: Failure| {
        if failure.code == Code::BadArguments {
            Failure {
                code: Code::BadDocument,
                ..failure
            }
        } else {
            failure
        }
    };
    let loaded = content::load(&kind, Some(&file), alt.as_deref(), env).map_err(failed)?;
    let hash = ContentHash::of(&loaded.stored().map_err(failed)?);
    let named = Kind::named(&kind).ok_or_else(|| {
        Failure::new(
            Code::Internal,
            format!("this command line reads the kind `{kind}` and cannot name it"),
            "this is a bug in the command line: report it with the command",
        )
    })?;
    let item = Item {
        id,
        title,
        caption,
        content: Content::Stored {
            kind: named,
            hash: hash.clone(),
            alt,
        },
    };
    Ok(ItemRead {
        item,
        file: Some((hash, kind, file)),
    })
}

/// What `error` says, without where in its text it is: a document's item and its layout are read on their own, so
/// their line and column would not be the document's.
fn without_place(error: &serde_json::Error) -> String {
    let said = error.to_string();
    let place = format!(" at line {} column {}", error.line(), error.column());
    said.strip_suffix(&place)
        .map_or_else(|| said.clone(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::TestDir;

    /// What the command line takes for a PNG: its signature, which is all it looks at. The canvas decodes it.
    fn png() -> Vec<u8> {
        b"\x89PNG\r\n\x1a\nnot really".to_vec()
    }

    fn env() -> Env {
        Env::new([] as [(&str, &str); 0], None)
    }

    /// The document `json`, in a file of its own in `dir`, read.
    fn read_in(dir: &TestDir, json: &str) -> Result<Document, Failure> {
        let path = dir.join("board.json");
        std::fs::write(&path, json).unwrap();
        read(Some(path.to_str().unwrap()), &env())
    }

    #[test]
    fn a_document_reads_with_its_files_named_by_their_hashes_each_once() {
        let dir = TestDir::new("document-read");
        let figure = dir.join("figure.png");
        std::fs::write(&figure, png()).unwrap();
        let notes = dir.join("notes.csv");
        std::fs::write(&notes, "name,n\nleft,1\n").unwrap();
        let json = format!(
            r#"{{"title": "Review", "items": [
                {{"id": "intro", "content": {{"kind": "text", "text": "Hello"}}}},
                {{"id": "fig", "caption": "the figure", "content": {{"kind": "image", "file": "{figure}", "alt": "red"}}}},
                {{"id": "again", "content": {{"kind": "image", "file": "{figure}"}}}},
                {{"id": "numbers", "content": {{"kind": "table", "file": "{notes}"}}}}
            ], "layout": {{"row": [{{"item": "intro"}}, {{"item": "fig"}}]}}}}"#,
            figure = figure.display(),
            notes = notes.display(),
        );

        let document = read_in(&dir, &json).unwrap();

        assert_eq!(document.title.as_deref(), Some("Review"));
        let png_hash = ContentHash::of(&png());
        let Content::Stored { kind, hash, alt } = &document.items[1].content else {
            panic!("{:?}", document.items[1])
        };
        assert_eq!(
            (*kind, hash, alt.as_deref()),
            (Kind::Image, &png_hash, Some("red"))
        );
        assert_eq!(document.items[1].caption.as_deref(), Some("the figure"));
        assert_eq!(
            document.items[0].content,
            Content::Text {
                text: "Hello".into()
            }
        );
        let files: Vec<(&str, &str)> = document
            .files
            .iter()
            .map(|file| (file.at.as_str(), file.item.as_str()))
            .collect();
        assert_eq!(
            files,
            [("items[1]", "fig"), ("items[3]", "numbers")],
            "each file once"
        );
        // A table from CSV is named as `item put` keeps it: the JSON of its columns and rows.
        let table = Content::Table {
            columns: vec!["name".into(), "n".into()],
            rows: vec![vec![
                symbios_canvas_protocol::Cell::Text("left".into()),
                symbios_canvas_protocol::Cell::Text("1".into()),
            ]],
        };
        assert_eq!(
            document.files[1].hash,
            ContentHash::of(&table.stored().unwrap())
        );
        assert!(document.layout.is_some());
        assert_eq!(document.files[0].stored(&env()).unwrap(), png());
    }

    #[test]
    fn a_file_not_on_disk_read_again_to_be_sent_is_said_to_give_its_content_once() {
        let named = |kind: &str, path: &str| Named {
            hash: ContentHash::of(b"what it gave first"),
            kind: kind.into(),
            path: path.into(),
            at: "items[0]".into(),
            item: Id::new("piped").unwrap(),
        };
        let dir = TestDir::new("document-once");
        let changed = dir.join("changed.txt");
        std::fs::write(&changed, "what it holds now").unwrap();

        // A device gives nothing now, as a pipe read to its end does: as a text it reads and differs, and as an
        // image it does not read.
        let text = named("text", "/dev/null").stored(&env()).unwrap_err();
        let image = named("image", "/dev/null").stored(&env()).unwrap_err();
        let file = named("text", changed.to_str().unwrap())
            .stored(&env())
            .unwrap_err();

        for problem in [&text, &image] {
            assert_eq!(
                (
                    problem.at.as_str(),
                    problem.item.as_ref().map(Id::as_str),
                    problem.code
                ),
                ("items[0]", Some("piped"), Code::Io)
            );
            assert!(
                problem
                    .message
                    .starts_with("/dev/null is not a file on disk, and gave its content once"),
                "{}",
                problem.message
            );
            assert_eq!(problem.hint, "write it to a file first, and name that file");
        }
        assert!(
            file.message.ends_with("changed while the command read it"),
            "{}",
            file.message
        );
    }

    #[test]
    fn every_problem_of_a_document_is_found_each_at_its_place() {
        let dir = TestDir::new("document-problems");
        let bad = dir.join("bad.csv");
        std::fs::write(&bad, "a,b\n1\n").unwrap();
        let json = format!(
            r#"{{"items": [
                {{"id": "fine", "content": {{"kind": "text", "text": "ok"}}}},
                {{"id": "gone", "content": {{"kind": "image", "file": "{gone}"}}}},
                {{"id": "mixed", "content": {{"kind": "text", "file": "{bad}", "text": "both"}}}},
                {{"id": "csv", "content": {{"kind": "table", "file": "{bad}"}}}},
                {{"id": "shape", "content": {{"kind": "chart", "file": "{bad}"}}}},
                {{"id": "odd", "colour": "red", "content": {{"kind": "text", "text": "x"}}}},
                {{"id": "a b", "content": {{"kind": "text", "text": "x"}}}},
                {{"id": "number", "content": {{"kind": "text", "file": 7}}}}
            ], "layout": {{"row": []}}}}"#,
            gone = dir.join("gone.png").display(),
            bad = bad.display(),
        );

        let failure = read_in(&dir, &json).unwrap_err();

        assert_eq!(failure.code, Code::BadDocument);
        let found: Vec<(&str, Option<&str>, Code)> = failure
            .problems
            .iter()
            .map(|problem| {
                (
                    problem.at.as_str(),
                    problem.item.as_ref().map(Id::as_str),
                    problem.code,
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                ("items[1]", Some("gone"), Code::Io),
                ("items[2]", Some("mixed"), Code::BadDocument),
                ("items[3]", Some("csv"), Code::BadContent),
                ("items[4]", Some("shape"), Code::BadDocument),
                ("items[5]", Some("odd"), Code::BadDocument),
                ("items[6]", None, Code::BadDocument),
                ("items[7]", Some("number"), Code::BadDocument),
                ("layout", None, Code::BadLayout),
            ]
        );
        assert!(
            failure.problems[1].message.contains("unknown field `text`"),
            "{}",
            failure.problems[1].message
        );
        assert!(
            failure.problems[4].message.contains("colour"),
            "{}",
            failure.problems[4].message
        );
        assert!(
            !failure.problems[4].message.contains(" at line "),
            "{}",
            failure.problems[4].message
        );
    }

    #[test]
    fn a_document_is_checked_whole_as_the_canvas_checks_it() {
        let dir = TestDir::new("document-whole");
        let figure = dir.join("figure.png");
        std::fs::write(&figure, png()).unwrap();
        let long = "x".repeat(symbios_canvas_protocol::MAX_LABEL_BYTES + 1);
        let json = format!(
            r#"{{"title": "{long}", "items": [
                {{"id": "fig", "content": {{"kind": "image", "file": "{figure}"}}}},
                {{"id": "fig", "content": {{"kind": "text", "text": "twice"}}}},
                {{"id": "rows", "content": {{"kind": "table", "columns": ["a", "b"], "rows": [[1]]}}}},
                {{"id": "said", "caption": "{long}", "content": {{"kind": "image", "file": "{gone}"}}}},
                {{"id": "pic", "content": {{"kind": "image", "image": "aGVsbG8="}}}},
                {{"id": "words", "content": {{"kind": "image", "file": "{figure}", "alt": "{long}"}}}},
                {{"id": "note", "content": {{"kind": "text", "file": "{figure}", "alt": "a note"}}}}
            ], "layout": {{"row": [{{"item": "fig"}}, {{"item": "legend"}}]}}}}"#,
            figure = figure.display(),
            gone = dir.join("gone.png").display(),
        );

        let failure = read_in(&dir, &json).unwrap_err();

        let found: Vec<(&str, Option<&str>, Code)> = failure
            .problems
            .iter()
            .map(|problem| {
                (
                    problem.at.as_str(),
                    problem.item.as_ref().map(Id::as_str),
                    problem.code,
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                ("title", None, Code::TooLarge),
                ("items[1]", Some("fig"), Code::BadDocument),
                ("items[2]", Some("rows"), Code::BadContent),
                // The caption, before the file, which is not there either.
                ("items[3]", Some("said"), Code::TooLarge),
                ("items[4]", Some("pic"), Code::BadContent),
                ("items[5]", Some("words"), Code::TooLarge),
                ("items[6]", Some("note"), Code::BadDocument),
                ("layout", None, Code::BadLayout),
            ]
        );
        assert_eq!(
            failure.problems[1].message,
            "the id `fig` is given to items[0] already"
        );
        assert!(
            failure.problems[5].message.starts_with("the alt holds"),
            "{}",
            failure.problems[5].message
        );
        // A document's words, not the flags of `item put`.
        assert_eq!(
            (
                failure.problems[6].message.as_str(),
                failure.problems[6].hint.as_str()
            ),
            (
                "`alt` is for an image, and this item is a text",
                "leave `alt` out of its content, or name an image"
            )
        );
        assert!(
            failure.problems[7].message.contains("`legend`"),
            "{}",
            failure.problems[7].message
        );
    }

    #[test]
    fn the_tables_a_document_carries_share_the_canvass_budget_and_its_layout_keeps_to_a_layouts_length()
     {
        let dir = TestDir::new("document-caps");
        let csv = dir.join("big.csv");
        // A file's table travels by its hash, and takes nothing of the budget.
        std::fs::write(
            &csv,
            format!(
                "n\n{}",
                "1\n".repeat(symbios_canvas_protocol::MAX_TABLE_CELLS / 2 - 1)
            ),
        )
        .unwrap();
        let quarter = symbios_canvas_protocol::MAX_TABLE_CELLS / 4;
        let table = |id: &str, rows: usize| {
            format!(
                r#"{{"id": "{id}", "content": {{"kind": "table", "columns": ["n"], "rows": [{}]}}}}"#,
                vec!["[0]"; rows].join(",")
            )
        };
        // 90,000 items in a column: 1,170,012 bytes as the layout travels.
        let json = format!(
            r#"{{"items": [{{"id": "file", "content": {{"kind": "table", "file": "{csv}"}}}}, {}, {}, {}], "layout": {{"column": [{}]}}}}"#,
            table("a", quarter),
            table("b", quarter),
            table("c", 1),
            vec![r#"{"item":"a"}"#; 90_000].join(","),
            csv = csv.display(),
        );

        let failure = read_in(&dir, &json).unwrap_err();

        let found: Vec<(&str, Code)> = failure
            .problems
            .iter()
            .map(|problem| (problem.at.as_str(), problem.code))
            .collect();
        assert_eq!(
            found,
            [("items[3]", Code::TooLarge), ("layout", Code::TooLarge)]
        );
        assert!(
            failure.problems[0]
                .message
                .starts_with("the tables one call carries hold at most"),
            "{}",
            failure.problems[0].message
        );
        assert!(
            failure.problems[1].message.contains("holds 1170012 bytes")
                && failure.problems[1].hint.starts_with("lay out fewer items"),
            "{:?}",
            failure.problems[1]
        );
        // The budget is the document's alone: a document read after it has the whole of it.
        assert!(
            read_in(
                &dir,
                &format!(r#"{{"items": [{}]}}"#, table("a", quarter * 2))
            )
            .is_ok()
        );
    }

    #[test]
    fn a_document_that_does_not_read_says_where_and_one_that_is_not_json_or_too_large_is_refused() {
        let dir = TestDir::new("document-unread");

        let unread = read_in(&dir, "{\"title\": \"x\",\n \"colour\": 1}").unwrap_err();
        let not_utf8 = {
            let path = dir.join("latin.json");
            std::fs::write(&path, b"{\"title\": \"caf\xe9\"}").unwrap();
            read(Some(path.to_str().unwrap()), &env()).unwrap_err()
        };
        let empty = read_in(&dir, "{}").unwrap();
        let table = read_in(
            &dir,
            &format!(
                r#"{{"items": [{{"id": "t", "content": {{"kind": "table", "columns": ["n"], "rows": [{}]}}}}]}}"#,
                vec!["[0]"; symbios_canvas_protocol::MAX_TABLE_CELLS].join(",")
            ),
        )
        .unwrap_err();

        assert_eq!(unread.code, Code::BadDocument);
        assert_eq!(unread.problems[0].at, "line 2, column 9");
        assert!(
            unread.problems[0].message.contains("colour"),
            "{}",
            unread.problems[0].message
        );
        assert_eq!(not_utf8.code, Code::BadDocument);
        // Placed as a document that does not read is: the `é` written in Latin-1 is the 15th byte.
        assert_eq!(not_utf8.problems[0].at, "line 1, column 15");
        assert_eq!(not_utf8.problems.len(), 1);
        assert_eq!(
            empty,
            Document {
                title: None,
                items: vec![],
                layout: None,
                state: State::new(),
                files: vec![]
            }
        );
        assert_eq!(table.problems[0].code, Code::TooLarge);
    }

    #[test]
    fn a_documents_state_reads_with_its_starting_values_as_typed() {
        let dir = TestDir::new("document-state");

        let document = read_in(
            &dir,
            r#"{"title": "Song", "state": {"key": "Am", "bpm": 90, "swing": 0.5, "playing": false}}"#,
        )
        .unwrap();

        let id = |name: &str| Id::new(name).unwrap();
        assert_eq!(
            document.state,
            State::from([
                (id("bpm"), StateValue::Number(90.0)),
                (id("key"), StateValue::Text("Am".into())),
                (id("playing"), StateValue::Bool(false)),
                (id("swing"), StateValue::Number(0.5)),
            ])
        );
        assert_eq!(
            serde_json::to_value(&document.state).unwrap(),
            serde_json::json!({"bpm": 90, "key": "Am", "playing": false, "swing": 0.5}),
            "a whole number travels as it was written"
        );
        assert!(read_in(&dir, "{}").unwrap().state.is_empty());
    }

    #[test]
    fn every_problem_of_a_documents_state_is_found_each_at_its_place_after_the_rest() {
        let dir = TestDir::new("document-state-problems");
        let long = "w".repeat(symbios_canvas_protocol::MAX_STATE_TEXT_BYTES + 1);

        let failure = read_in(
            &dir,
            &format!(
                r#"{{"state": {{"bpm": 90, "a b": 1, "key": "{long}", "mode": null, "list": [1], "map": {{}},
                    "bpm": 120}}, "items": [{{"id": "a", "content": {{"kind": "text", "text": ""}}}},
                    {{"id": "a", "content": {{"kind": "text", "text": ""}}}}]}}"#
            ),
        )
        .unwrap_err();
        let not_an_object = read_in(&dir, r#"{"state": [["bpm", 90]]}"#).unwrap_err();
        let strings = read_in(&dir, r#"{"state": "bpm=90"}"#).unwrap_err();
        let names: Vec<String> = (0..=symbios_canvas_protocol::MAX_STATE_NAMES)
            .map(|n| format!(r#""n{n}": {n}"#))
            .collect();
        let too_many =
            read_in(&dir, &format!(r#"{{"state": {{{}}}}}"#, names.join(", "))).unwrap_err();

        assert_eq!(failure.code, Code::BadDocument);
        assert_eq!(
            places(&failure),
            [
                ("items[1]", Some("a"), Code::BadDocument),
                ("state", None, Code::BadId),
                ("state.key", None, Code::TooLarge),
                ("state.list", None, Code::BadDocument),
                ("state.map", None, Code::BadDocument),
                ("state.mode", None, Code::BadDocument),
                ("state.bpm", None, Code::BadDocument),
            ]
        );
        assert!(
            failure.problems[1].message.contains("`a b`"),
            "{}",
            failure.problems[1].message
        );
        assert!(
            failure.problems[5].message.starts_with("`mode` is null"),
            "{}",
            failure.problems[5].message
        );
        assert_eq!(
            failure.problems[6].message,
            "`bpm` is declared twice in `state`"
        );
        for refused in [&not_an_object, &strings] {
            assert_eq!(places(refused), [("state", None, Code::BadDocument)]);
        }
        // A state of null is none, as the canvas reads it.
        assert!(
            read_in(&dir, r#"{"state": null}"#)
                .unwrap()
                .state
                .is_empty()
        );
        assert_eq!(places(&too_many), [("state", None, Code::TooLarge)]);
    }

    #[test]
    fn a_documents_controls_show_values_its_state_declares_each_at_its_place_after_the_rest() {
        let dir = TestDir::new("document-controls");

        let failure = read_in(
            &dir,
            r#"{"state": {"bpm": 90, "on": "yes", "mode": null}, "items": [
                {"id": "tempo", "content": {"kind": "slider", "value": "bpm", "min": 40, "max": 200}},
                {"id": "loop", "content": {"kind": "toggle", "value": "on"}},
                {"id": "go", "content": {"kind": "button", "label": "Go", "value": "presses"}},
                {"id": "pick", "content": {"kind": "choice", "value": "mode", "options": ["a", "b"]}},
                {"id": "bad", "content": {"kind": "slider", "value": "nothing", "min": 1, "max": 0}},
                {"id": "key", "content": {"kind": "choice", "value": "bpm", "options": ["C", "D"]}}
            ]}"#,
        )
        .unwrap_err();
        let unread = read_in(
            &dir,
            r#"{"state": [1], "items": [{"id": "go", "content": {"kind": "button", "label": "Go", "value": "n"}}]}"#,
        )
        .unwrap_err();
        let read = read_in(
            &dir,
            r#"{"state": {"n": 0}, "items": [{"id": "go", "content": {"kind": "button", "label": "Go", "value": "n"}}]}"#,
        )
        .unwrap();

        // A control with a problem of its own, and one that shows a value whose starting value does not read, are
        // not checked against the state.
        assert_eq!(
            places(&failure),
            [
                ("items[4]", Some("bad"), Code::BadContent),
                ("state.mode", None, Code::BadDocument),
                ("items[1].content.value", Some("loop"), Code::BadDocument),
                ("items[2].content.value", Some("go"), Code::NoSuchState),
                ("items[5].content.value", Some("key"), Code::BadDocument),
            ]
        );
        assert_eq!(
            failure.problems[2].message,
            "the toggle control shows `on`, which is text, and a toggle control shows true or false"
        );
        assert!(
            failure.problems[4]
                .message
                .ends_with("this choice shows text, as its options are"),
            "{}",
            failure.problems[4].message
        );
        // A state that does not read says nothing of the names it declares.
        assert_eq!(places(&unread), [("state", None, Code::BadDocument)]);
        assert!(matches!(read.items[0].content, Content::Control(_)));
        assert!(read.files.is_empty());
    }

    /// The patch `json`, in a file of its own in `dir`, read.
    fn patch_in(dir: &TestDir, json: &str) -> Result<Patch, Failure> {
        let path = dir.join("patch.json");
        std::fs::write(&path, json).unwrap();
        read_patch(Some(path.to_str().unwrap()), &env())
    }

    /// A layout of one column of `leaves` items, each named by 64 digits, written without spaces, with each item's
    /// weight written as `weight` when one is given.
    fn column(leaves: usize, weight: Option<&str>) -> String {
        let leaf = |n: usize| match weight {
            Some(weight) => format!(r#"{{"item":"{n:064}","weight":{weight}}}"#),
            None => format!(r#"{{"item":"{n:064}"}}"#),
        };
        format!(
            r#"{{"column":[{}]}}"#,
            (0..leaves).map(leaf).collect::<Vec<_>>().join(",")
        )
    }

    #[test]
    fn a_layout_counts_as_it_travels_and_not_as_the_document_writes_it() {
        let dir = TestDir::new("layout-travels");
        let cap = symbios_canvas_protocol::MAX_SMALL_LINE_BYTES;
        // Spaces do not travel.
        let padded = format!(r#"{{"column": [{}{{"item": "a"}}]}}"#, " ".repeat(cap));
        let document = read_in(
            &dir,
            &format!(
                r#"{{"items": [{{"id": "a", "content": {{"kind": "text", "text": "x"}}}}], "layout": {padded}}}"#
            ),
        );
        let patch = patch_in(
            &dir,
            &format!(r#"[{{"layout": {padded}}}, {{"layout": {padded}}}]"#),
        );
        // A weight written `1e15` travels as `1000000000000000.0`: these layouts are within the cap together as the
        // file writes them, and past it as they travel.
        let weighted = column(3_500, Some("1e15"));
        let travels =
            travelling_len(Some(&serde_json::from_str::<Node>(&weighted).unwrap())).unwrap();
        let count = cap / travels + 1;
        assert!(
            count * weighted.len() <= cap && count * travels > cap,
            "{} bytes written and {travels} travelling",
            weighted.len()
        );
        let changes = vec![format!(r#"{{"layout": {weighted}}}"#); count].join(", ");
        let past = patch_in(&dir, &format!("[{changes}]")).unwrap_err();

        assert!(document.is_ok(), "{document:?}");
        assert!(patch.is_ok(), "{patch:?}");
        let last = format!("changes[{}]", count - 1);
        assert_eq!(places(&past), [(last.as_str(), None, Code::TooLarge)]);
    }

    fn places(failure: &Failure) -> Vec<(&str, Option<&str>, Code)> {
        failure
            .problems
            .iter()
            .map(|problem| {
                (
                    problem.at.as_str(),
                    problem.item.as_ref().map(Id::as_str),
                    problem.code,
                )
            })
            .collect()
    }

    #[test]
    fn a_patch_reads_as_its_list_or_as_its_request_with_its_files_named_by_their_hashes_each_once()
    {
        let dir = TestDir::new("patch-read");
        let figure = dir.join("figure.png");
        std::fs::write(&figure, png()).unwrap();
        let list = format!(
            r#"[
                {{"put": {{"id": "fig", "caption": "the figure", "content": {{"kind": "image", "file": "{figure}", "alt": "red"}}}}}},
                {{"put": {{"id": "again", "content": {{"kind": "image", "file": "{figure}"}}}}}},
                {{"put": {{"id": "note", "content": {{"kind": "text", "text": "hi"}}}}}},
                {{"remove": "old"}},
                {{"set": {{"item": "fig", "title": null, "caption": "now"}}}},
                {{"layout": {{"row": [{{"item": "fig"}}, {{"item": "note"}}]}}}},
                {{"layout": null}},
                {{"title": "Review"}}
            ]"#,
            figure = figure.display(),
        );

        let patch = patch_in(&dir, &list).unwrap();
        let request = patch_in(&dir, &format!(r#"{{"changes": {list}}}"#)).unwrap();

        assert_eq!(patch, request, "both shapes read alike");
        let id = |name: &str| Id::new(name).unwrap();
        let png_hash = ContentHash::of(&png());
        assert_eq!(
            patch.changes[0],
            Change::Put(Item {
                id: id("fig"),
                title: None,
                caption: Some("the figure".into()),
                content: Content::Stored {
                    kind: Kind::Image,
                    hash: png_hash.clone(),
                    alt: Some("red".into()),
                },
            })
        );
        assert_eq!(patch.changes[3], Change::Remove(id("old")));
        assert_eq!(
            patch.changes[4],
            Change::Set(ItemSet {
                item: id("fig"),
                title: Some(None),
                caption: Some(Some("now".into())),
                alt: None,
            })
        );
        assert_eq!(patch.changes[6], Change::Layout(None));
        assert_eq!(patch.changes[7], Change::Title("Review".into()));
        let files: Vec<(&str, &str)> = patch
            .files
            .iter()
            .map(|file| (file.at.as_str(), file.item.as_str()))
            .collect();
        assert_eq!(files, [("changes[0]", "fig")], "each file once");
        assert_eq!(patch.files[0].hash, png_hash);
    }

    #[test]
    fn every_problem_of_a_patch_is_found_each_at_its_change() {
        let dir = TestDir::new("patch-problems");
        let long = "x".repeat(symbios_canvas_protocol::MAX_LABEL_BYTES + 1);
        let json = format!(
            r#"[
                {{"put": {{"id": "gone", "content": {{"kind": "image", "file": "{gone}"}}}}}},
                {{"put": {{"id": "rows", "content": {{"kind": "table", "columns": ["a", "b"], "rows": [[1]]}}}}}},
                {{"remove": "a b"}},
                {{"set": {{"item": "fig"}}}},
                {{"set": {{"item": "fig", "caption": "{long}"}}}},
                {{"set": {{"item": "fig", "colour": "red"}}}},
                {{"layout": {{"row": []}}}},
                {{"layout": {{"rows": []}}}},
                {{"title": "{long}"}},
                {{"move": "fig"}},
                {{"remove": "a", "title": "b"}},
                {{}},
                "remove",
                {{"remove": "fine"}}
            ]"#,
            gone = dir.join("gone.png").display(),
        );

        let failure = patch_in(&dir, &json).unwrap_err();

        assert_eq!(failure.code, Code::BadDocument);
        assert!(
            failure.message.starts_with("the patch has 13 problems"),
            "{}",
            failure.message
        );
        assert_eq!(
            places(&failure),
            [
                ("changes[0]", Some("gone"), Code::Io),
                ("changes[1]", Some("rows"), Code::BadContent),
                ("changes[2]", None, Code::BadDocument),
                ("changes[3]", Some("fig"), Code::BadDocument),
                ("changes[4]", Some("fig"), Code::TooLarge),
                ("changes[5]", Some("fig"), Code::BadDocument),
                ("changes[6]", None, Code::BadLayout),
                ("changes[7]", None, Code::BadLayout),
                ("changes[8]", None, Code::TooLarge),
                ("changes[9]", None, Code::BadDocument),
                ("changes[10]", None, Code::BadDocument),
                ("changes[11]", None, Code::BadDocument),
                ("changes[12]", None, Code::BadDocument),
            ]
        );
        assert!(
            failure.problems[5].message.contains("colour"),
            "{}",
            failure.problems[5].message
        );
        assert_eq!(
            failure.problems[10].message,
            "a change is an object of one key, one of put, remove, set, layout, title, state, and this one has `remove` \
             and `title`"
        );
        assert!(
            failure.problems[11].message.ends_with("this one has none"),
            "{}",
            failure.problems[11].message
        );
    }

    #[test]
    fn a_patchs_state_change_reads_as_the_canvas_reads_it_and_names_a_value() {
        let dir = TestDir::new("patch-state");

        let patch = patch_in(&dir, r#"[{"state": {"bpm": 120, "swing": null}}]"#).unwrap();
        let failure = patch_in(
            &dir,
            &format!(
                r#"[{{"state": {{}}}}, {{"state": {{"bpm": 90, "bpm": 120}}}}, {{"state": {{"bpm": [90]}}}},
                    {{"state": {{"key": "{}"}}}}, {{"state": {{"a b": 1}}}}]"#,
                "w".repeat(symbios_canvas_protocol::MAX_STATE_TEXT_BYTES + 1)
            ),
        )
        .unwrap_err();

        let id = |name: &str| Id::new(name).unwrap();
        assert_eq!(
            patch.changes,
            [Change::State(BTreeMap::from([
                (id("bpm"), Some(StateValue::Number(120.0))),
                (id("swing"), None),
            ]))]
        );
        assert_eq!(
            places(&failure),
            [
                ("changes[0]", None, Code::BadDocument),
                ("changes[1]", None, Code::BadDocument),
                ("changes[2]", None, Code::BadDocument),
                ("changes[3]", None, Code::TooLarge),
                ("changes[4]", None, Code::BadDocument),
            ]
        );
        assert!(
            failure.problems[1]
                .message
                .contains("the name `bpm` is given twice"),
            "{}",
            failure.problems[1].message
        );
    }

    #[test]
    fn a_patch_past_its_changes_is_one_problem_and_its_layouts_and_tables_share_their_caps() {
        let dir = TestDir::new("patch-caps");
        let removes = |count: usize| vec![r#"{"remove": "a"}"#; count].join(",");
        // 304,012 bytes as it travels: three fit in a patch's layouts, and a fourth does not.
        let wide = format!(r#"{{"layout": {}}}"#, column(4_000, None));
        let quarter = symbios_canvas_protocol::MAX_TABLE_CELLS / 4;
        let table = |id: &str, rows: usize| {
            format!(
                r#"{{"put": {{"id": "{id}", "content": {{"kind": "table", "columns": ["n"], "rows": [{}]}}}}}}"#,
                vec!["[0]"; rows].join(",")
            )
        };

        let most = patch_in(&dir, &format!("[{}]", removes(MAX_PATCH_CHANGES)));
        let too_many =
            patch_in(&dir, &format!("[{}]", removes(MAX_PATCH_CHANGES + 1))).unwrap_err();
        let layouts = patch_in(&dir, &format!("[{}]", [wide.as_str(); 3].join(", ")));
        let past_layouts = patch_in(
            &dir,
            &format!(
                r#"[{}, {{"title": "fine"}}]"#,
                [wide.as_str(); 4].join(", ")
            ),
        )
        .unwrap_err();
        let tables = patch_in(
            &dir,
            &format!(
                "[{}, {}, {}]",
                table("a", quarter),
                table("b", quarter),
                table("c", 1)
            ),
        )
        .unwrap_err();
        let unread = patch_in(&dir, "[\n{\"remove\": \"a\"},\n]").unwrap_err();
        let not_a_patch = patch_in(&dir, r#"{"changes": [], "board": "x"}"#).unwrap_err();

        assert!(most.is_ok(), "{most:?}");
        assert_eq!(places(&too_many), [("changes", None, Code::TooLarge)]);
        assert!(layouts.is_ok(), "{layouts:?}");
        assert_eq!(
            places(&past_layouts),
            [("changes[3]", None, Code::TooLarge)]
        );
        assert_eq!(places(&tables), [("changes[2]", Some("c"), Code::TooLarge)]);
        assert!(
            unread.message.starts_with("the patch has a problem"),
            "{}",
            unread.message
        );
        assert_eq!(unread.problems[0].at, "line 3, column 1");
        assert!(
            unread.problems[0]
                .message
                .starts_with("the patch does not read"),
            "{}",
            unread.problems[0].message
        );
        assert!(
            not_a_patch.problems[0].message.contains("board"),
            "{}",
            not_a_patch.problems[0].message
        );
    }
}
