//! docs/protocol.md against the crate, so that the page cannot drift from the types it shows.
//!
//! In every `json` block, a call must be one the canvas reads, and the answer below it must fit that call's result,
//! field for field. Events must be ones the crate writes, and layout nodes must read as layouts. A call in a `text`
//! block may be refused, and then the answer below it must be the very failure the crate gives. A `json printed`
//! block holds what the command line prints in place of an answer. Every request must have an example, the tables
//! of codes, kinds and limits must say what the crate says, and each kind's fields must be those the crate describes.
//! A description shows the crate's limits and requests, and each field and kind it shows as the crate describes it.

use std::collections::BTreeSet;
use std::fmt::Display;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use symbios_canvas_protocol::{
    Answer, Board, BoardApplied, BoardCreated, BoardList, BoardPatched, BoardRemoved, BoardShown,
    Code, Content, ContentKept, ContentLacking, Event, EventKind, EventPage, Id, ItemRemoved,
    ItemWritten, LayoutWritten, MAX_ANSWER_SECS, MAX_BOARD_ITEMS, MAX_CONTENT_BYTES,
    MAX_IMAGE_PIXELS, MAX_IMAGE_SIDE, MAX_LABEL_BYTES, MAX_LAYOUT_DEPTH, MAX_LAYOUT_NODES,
    MAX_LINE_BYTES, MAX_PATCH_CHANGES, MAX_SMALL_LINE_BYTES, MAX_SOCKET_PATH_BYTES,
    MAX_STATE_BYTES, MAX_STATE_NAMES, MAX_STATE_TEXT_BYTES, MAX_STORE_BYTES, MAX_TABLE_CELLS,
    MAX_TABLE_COLUMNS, MAX_WAIT_SECS, Node, PROTOCOL_VERSION, Request, Size, SnapshotSaved,
    SnapshotTaken, StateRead, StateWritten, Status, describe, read_call,
};

const PAGE: &str = include_str!("../../../docs/protocol.md");

/// A fenced block of the page: its info string and its lines.
struct Block<'a> {
    language: &'a str,
    lines: Vec<&'a str>,
}

fn blocks(page: &str) -> Vec<Block<'_>> {
    let mut found = Vec::new();
    let mut open: Option<Block> = None;
    for line in page.lines() {
        match (open.take(), line.strip_prefix("```")) {
            (None, Some(language)) => {
                open = Some(Block {
                    language,
                    lines: Vec::new(),
                })
            }
            (Some(block), Some(_)) => found.push(block),
            (Some(mut block), None) => {
                block.lines.push(line);
                open = Some(block);
            }
            (None, None) => {}
        }
    }
    assert!(open.is_none(), "the page ends inside a code block");
    found
}

/// Whether two JSON values say the same, a number written `3` and one written `3.0` alike.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, a)| b.get(key).is_some_and(|b| same(a, b)))
        }
        _ => a == b,
    }
}

/// That `result` reads as a `T` and writes back the same, so that no field on the page is missing, extra or
/// misspelt.
fn fits<T: DeserializeOwned + Serialize>(result: &Value) {
    let typed: T = serde_json::from_value(result.clone()).unwrap_or_else(|error| {
        panic!("{result} is not a {}: {error}", std::any::type_name::<T>())
    });
    let back = serde_json::to_value(&typed).unwrap();
    assert!(same(&back, result), "{result} reads back as {back}");
}

fn check_result(command: &str, result: &Value) {
    match command {
        "status" => fits::<Status>(result),
        "stop" => assert_eq!(result, &Value::Null, "stop answers null"),
        "describe" => check_description(result),
        "board_new" => fits::<BoardCreated>(result),
        "board_apply" => fits::<BoardApplied>(result),
        "board_patch" => fits::<BoardPatched>(result),
        "board_list" => fits::<BoardList>(result),
        "board_get" => fits::<Board>(result),
        "board_remove" => fits::<BoardRemoved>(result),
        "board_show" => fits::<BoardShown>(result),
        "item_put" => fits::<ItemWritten>(result),
        "item_remove" => fits::<ItemRemoved>(result),
        "layout_set" => fits::<LayoutWritten>(result),
        "state_get" => fits::<StateRead>(result),
        "state_set" => fits::<StateWritten>(result),
        "content_put" => fits::<ContentKept>(result),
        "content_has" => fits::<ContentLacking>(result),
        "snapshot" => fits::<SnapshotTaken>(result),
        "stand_in" => fits::<StateRead>(result),
        "events" => {
            let events = result["events"]
                .as_array()
                .unwrap_or_else(|| panic!("{result} has no list of events"))
                .iter()
                .map(rebuild_event)
                .collect();
            let page = EventPage {
                events,
                next: whole(&result["next"]),
                dropped: whole(&result["dropped"]),
            };
            let back = serde_json::to_value(&page).unwrap();
            assert!(same(&back, result), "{result} is written {back}");
        }
        other => panic!("the page shows a result for `{other}`, which has no result type here"),
    }
}

/// That a description on the page fits [`describe::Description`] and says what the crate says: all of the crate's
/// limits, every request of the protocol in its order, and each field, kind, change and type of a value it shows, of
/// which the page shows a few, as the crate describes it.
fn check_description(result: &Value) {
    fits::<describe::Description>(result);
    let shown: describe::Description = serde_json::from_value(result.clone()).unwrap();
    assert_eq!(shown.protocol, PROTOCOL_VERSION);
    assert_eq!(shown.limits, describe::limits(), "a description's limits");
    // The page shows a canvas that answers every request.
    assert_eq!(
        shown.requests,
        Request::COMMANDS,
        "a description's requests"
    );
    let (item, layout, kinds) = (
        describe::item_fields(),
        describe::layout_fields(),
        describe::kinds(),
    );
    let (apply, changes, values) = (
        describe::apply_fields(),
        describe::change_fields(),
        describe::value_types(),
    );
    for (field, of) in shown
        .item
        .iter()
        .map(|field| (field, &item))
        .chain(shown.layout.iter().map(|field| (field, &layout)))
        .chain(shown.apply.iter().map(|field| (field, &apply)))
        .chain(shown.changes.iter().map(|field| (field, &changes)))
        .chain(shown.values.iter().map(|field| (field, &values)))
    {
        assert!(
            of.contains(field),
            "{field:?} is not as the crate describes it"
        );
    }
    for kind in &shown.kinds {
        assert!(
            kinds.contains(kind),
            "{kind:?} is not as the crate describes it"
        );
    }
    assert!(
        !shown.item.is_empty() && !shown.kinds.is_empty() && !shown.layout.is_empty(),
        "the page shows a field of an item, a kind and a field of a node"
    );
    assert!(
        !shown.apply.is_empty() && !shown.changes.is_empty() && !shown.values.is_empty(),
        "the page shows a field of an apply, a change of a patch and a type of a value"
    );
}

/// Events only serialize, so an event on the page is rebuilt from its fields and written back: a key that is
/// missing, extra, misspelt or of the wrong type shows.
fn rebuild_event(event: &Value) -> Event {
    let payload = &event["payload"];
    let what = match event["kind"].as_str() {
        Some("select") => EventKind::Select {
            item: id(&payload["item"]),
        },
        Some("point") => EventKind::Point {
            item: id(&payload["item"]),
            x: number(&payload["x"]),
            y: number(&payload["y"]),
        },
        Some("note") => EventKind::Note {
            item: payload.get("item").map(id),
            text: text(&payload["text"]),
        },
        Some("answer") => EventKind::Answer {
            question: id(&payload["question"]),
            answer: text(&payload["answer"]),
        },
        _ => panic!("an event of no kind the crate has: {event}"),
    };
    let rebuilt = Event {
        seq: whole(&event["seq"]),
        time: whole(&event["time"]),
        session: id(&event["session"]),
        board: id(&event["board"]),
        what,
    };
    let back = serde_json::to_value(&rebuilt).unwrap();
    assert!(same(&back, event), "{event} is written {back}");
    rebuilt
}

fn id(value: &Value) -> Id {
    serde_json::from_value(value.clone())
        .unwrap_or_else(|error| panic!("{value} is not an id: {error}"))
}

fn whole(value: &Value) -> u64 {
    value
        .as_u64()
        .unwrap_or_else(|| panic!("{value} is not a whole number"))
}

fn number(value: &Value) -> f64 {
    value
        .as_f64()
        .unwrap_or_else(|| panic!("{value} is not a number"))
}

fn text(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or_else(|| panic!("{value} is not a string"))
        .to_owned()
}

/// The kind of every event the crate has, as the crate writes it.
fn event_kinds() -> Vec<String> {
    let item = Id::new("a").unwrap();
    let every = [
        EventKind::Select { item: item.clone() },
        EventKind::Point {
            item: item.clone(),
            x: 0.0,
            y: 0.0,
        },
        EventKind::Note {
            item: None,
            text: String::new(),
        },
        EventKind::Answer {
            question: item,
            answer: String::new(),
        },
    ];
    for kind in &every {
        // No wildcard: a kind added to the crate stops this compiling until the list above has it.
        match kind {
            EventKind::Select { .. }
            | EventKind::Point { .. }
            | EventKind::Note { .. }
            | EventKind::Answer { .. } => {}
        }
    }
    every
        .iter()
        .map(|kind| text(&serde_json::to_value(kind).unwrap()["kind"]))
        .collect()
}

/// The rows of the table whose header row starts with `header`, each as its cells.
fn table(header: &str) -> Vec<Vec<String>> {
    let mut lines = PAGE.lines().skip_while(|line| !line.starts_with(header));
    assert!(
        lines.next().is_some(),
        "the page has no table headed `{header}`"
    );
    lines
        .skip(1)
        .take_while(|line| line.starts_with('|'))
        .map(|line| {
            line.trim()
                .trim_matches('|')
                .split('|')
                .map(|cell| cell.trim().to_owned())
                .collect()
        })
        .collect()
}

/// The first cell of every row of the table headed `header`, without its backticks.
fn first_column(header: &str) -> Vec<String> {
    table(header)
        .into_iter()
        .map(|row| row[0].trim_matches('`').to_owned())
        .collect()
}

/// The fields a cell of the page's kinds table names, in its order: each name in backticks that a colon follows, or
/// `, optional`, which marks it optional. Other words in backticks, such as `null`, are not fields.
fn fields_named(cell: &str) -> Vec<(String, bool)> {
    let mut named = Vec::new();
    let mut rest = cell;
    while let Some((_, opened)) = rest.split_once('`') {
        let Some((name, after)) = opened.split_once('`') else {
            break;
        };
        if after.starts_with(':') {
            named.push((name.to_owned(), false));
        } else if after.starts_with(", optional") {
            named.push((name.to_owned(), true));
        }
        rest = after;
    }
    named
}

/// A number as the page writes it: `23,418,200`.
fn thousands(number: impl Display) -> String {
    let digits = number.to_string();
    let mut written = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            written.push(',');
        }
        written.push(digit);
    }
    written
}

#[test]
fn every_example_on_the_page_is_one_the_crate_reads_and_answers_so() {
    let mut shown = BTreeSet::new();
    let mut pairs = 0;
    let mut printed = 0;
    for block in blocks(PAGE) {
        match block.language {
            "json" | "text" => {}
            "json printed" => {
                for line in block.lines {
                    let answer: Answer = serde_json::from_str(line)
                        .unwrap_or_else(|error| panic!("{line}: {error}"));
                    // The one result the command line writes itself.
                    if let Answer::Done(result) = answer {
                        fits::<SnapshotSaved>(&result);
                    }
                    printed += 1;
                }
                continue;
            }
            _ => continue,
        }
        let mut call = None;
        for line in block.lines {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                assert_ne!(
                    block.language, "json",
                    "a line in a json block is not JSON: {line}"
                );
                continue;
            };
            if value.get("protocol").is_some() {
                let read = read_call(line);
                if block.language == "json" {
                    let read = read
                        .as_ref()
                        .unwrap_or_else(|failure| panic!("{line}: {failure:?}"));
                    shown.insert(read.request.command());
                }
                call = Some(read);
            } else if value.get("ok").is_some() {
                let answer: Answer =
                    serde_json::from_str(line).unwrap_or_else(|error| panic!("{line}: {error}"));
                let read = call
                    .take()
                    .unwrap_or_else(|| panic!("an answer with no call above it: {line}"));
                pairs += 1;
                match (read, answer) {
                    (Ok(read), Answer::Done(result)) => {
                        check_result(read.request.command(), &result)
                    }
                    // Where the crate decides the failure, the page must show it word for word.
                    (Ok(read), Answer::Failed(failure))
                        if failure.code == Code::SessionRequired =>
                    {
                        assert_eq!(Some(failure), read.require_session().err(), "{line}");
                    }
                    (Ok(_), Answer::Failed(_)) => {}
                    (Err(refused), answer) => assert_eq!(answer, Answer::Failed(refused), "{line}"),
                }
            } else if value.get("seq").is_some() {
                rebuild_event(&value);
            } else {
                let node: Node =
                    serde_json::from_value(value).unwrap_or_else(|error| panic!("{line}: {error}"));
                node.check()
                    .unwrap_or_else(|failure| panic!("{line}: {failure:?}"));
            }
        }
        assert!(
            call.is_none(),
            "a call with no answer below it in a {} block",
            block.language
        );
    }
    assert!(pairs >= Request::COMMANDS.len(), "only {pairs} examples");
    for command in Request::COMMANDS {
        assert!(
            shown.contains(command),
            "the page has no example of `{command}`"
        );
    }
    assert!(
        printed > 0,
        "the page does not show what the command line prints for a snapshot"
    );
}

#[test]
fn the_codes_and_kinds_on_the_page_are_the_crates() {
    let codes: Vec<&str> = Code::ALL.iter().map(|code| code.name()).collect();
    assert_eq!(first_column("| Code |"), codes);
    assert_eq!(first_column("| Kind | Fields |"), Content::KINDS);
    // Each kind's row names the fields the crate describes for it, in its order, and no other, and says which of
    // them are optional.
    for (row, info) in table("| Kind | Fields |").iter().zip(describe::kinds()) {
        let described: Vec<(String, bool)> = info
            .fields
            .iter()
            .map(|field| (field.name.clone(), !field.required))
            .collect();
        assert_eq!(
            fields_named(&row[1]),
            described,
            "the page's `{}` row, as (field, optional)",
            info.kind
        );
    }
    let items = PAGE
        .split_once("## Items")
        .and_then(|(_, after)| after.split_once("| Kind | Fields |"))
        .expect("the page has an Items section with its table of kinds")
        .0;
    for field in describe::item_fields() {
        assert!(
            items.contains(&format!("`{}`", field.name)),
            "the page's Items section does not name an item's `{}`",
            field.name
        );
    }
    assert_eq!(
        first_column("| Kind | Fields in `board_get` |"),
        Content::KINDS
    );
    assert_eq!(first_column("| Kind | Payload |"), event_kinds());
}

#[test]
fn the_limits_on_the_page_are_the_crates() {
    let mib = |bytes: usize| format!("{} MiB", bytes / (1024 * 1024));
    let expected = [
        ("One piece of content", mib(MAX_CONTENT_BYTES)),
        ("A table's columns", thousands(MAX_TABLE_COLUMNS)),
        ("A table's cells", thousands(MAX_TABLE_CELLS)),
        (
            "An image",
            format!(
                "{} pixels a side, {} pixels in all",
                thousands(usize::try_from(MAX_IMAGE_SIDE).unwrap()),
                thousands(usize::try_from(MAX_IMAGE_PIXELS).unwrap())
            ),
        ),
        (
            "A title, a caption",
            format!("{} bytes", thousands(MAX_LABEL_BYTES)),
        ),
        ("A board's items", thousands(MAX_BOARD_ITEMS)),
        ("A layout's nodes", thousands(MAX_LAYOUT_NODES)),
        ("A layout's depth", thousands(MAX_LAYOUT_DEPTH)),
        ("A patch's changes", thousands(MAX_PATCH_CHANGES)),
        ("A board's state", thousands(MAX_STATE_NAMES)),
        (
            "A text value of a board's state",
            format!("{} bytes", thousands(MAX_STATE_TEXT_BYTES)),
        ),
        (
            "The text of a board's state",
            format!("{} bytes", thousands(MAX_STATE_BYTES)),
        ),
        (
            "An `item_put`, `content_put`, `board_apply`, `board_patch` or `state_set` line",
            format!("{} bytes", thousands(MAX_LINE_BYTES)),
        ),
        (
            "The line of any other call",
            format!("{} bytes", thousands(MAX_SMALL_LINE_BYTES)),
        ),
        ("An id", format!("{} bytes", Id::MAX_LEN)),
        (
            "A snapshot's side",
            format!("{} to {} pixels", Size::MIN, thousands(Size::MAX)),
        ),
        ("A snapshot's PNG", mib(MAX_CONTENT_BYTES)),
        (
            "Everything the canvas's store keeps",
            format!("{} GiB", MAX_STORE_BYTES / (1024 * 1024 * 1024)),
        ),
        (
            "How long `events` waits",
            format!("{MAX_WAIT_SECS} seconds"),
        ),
        (
            "How long the canvas takes to answer",
            format!("{MAX_ANSWER_SECS} seconds"),
        ),
        (
            "The socket's path",
            format!("{MAX_SOCKET_PATH_BYTES} bytes"),
        ),
    ];
    let rows = table("| Limit |");
    assert_eq!(
        rows.len(),
        expected.len(),
        "the limits table has a row this test does not check"
    );
    for (label, value) in expected {
        let row = rows
            .iter()
            .find(|row| row[0].starts_with(label))
            .unwrap_or_else(|| panic!("the limits table has no row `{label}`"));
        assert_eq!(row[1], value, "{label}");
    }
    assert_eq!(thousands(1_000), "1,000");
    assert_eq!(thousands(64), "64");
}
