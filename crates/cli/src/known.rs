//! What the running canvas knows, from its answer to `describe`, against what this command line knows and sends: so
//! that a call the canvas refuses for something it lacks is answered with what it lacks and how to get a canvas that
//! has it, and so that `canvas kinds` can say what only the command line knows.
//!
//! The command line is often newer than the canvas that runs, as the kit grows while the canvas stays up. An
//! addition never raises the protocol number, so such a canvas reads every call it knows the shape of, and refuses
//! one that uses what it lacks as it refuses any call it cannot read, or a request it does not answer yet; and a long
//! call of a request that carries content, which it does not know, as too large.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;
use symbios_canvas_protocol::describe::{self, Description, FieldInfo};
use symbios_canvas_protocol::{Answer, Call, Change, Code, Failure, Item, Node, Request};

use crate::client;

/// What the running canvas says it knows.
#[derive(Debug, Clone, PartialEq)]
pub enum Described {
    /// Its answer to `describe`.
    Canvas(Description),
    /// No canvas answers on the socket.
    NoCanvas,
    /// A canvas that cannot read `describe`: one of a build from before it, older than this command line.
    Older,
    /// Asking failed otherwise: the failure.
    Failed(Failure),
}

/// The longest the command line waits for a description. A canvas answers `describe` within a frame; one that keeps
/// it waiting longer is stuck, and after a refusal it has just made the command line wait for that.
const ASK_WITHIN: Duration = Duration::from_secs(5);

/// What the canvas on `socket` knows, as it answers `describe`, waited for at most a few seconds.
pub fn describe(socket: &Path) -> Described {
    describe_within(socket, ASK_WITHIN)
}

/// What the canvas on `socket` knows, waiting for its answer at most `within`.
fn describe_within(socket: &Path, within: Duration) -> Described {
    let reply = match client::call_within(socket, &Call::new(None, Request::Describe), within) {
        Ok(reply) => reply,
        Err(failure) if failure.code == Code::NotRunning => return Described::NoCanvas,
        Err(failure) => return Described::Failed(failure),
    };
    match reply.answer {
        Answer::Done(result) => match serde_json::from_value(result) {
            Ok(description) => Described::Canvas(description),
            Err(error) => Described::Failed(Failure::new(
                Code::Internal,
                format!("the canvas's description does not read: {error}"),
                "this is a bug in the canvas or in this command line: report it with the command",
            )),
        },
        // A canvas refuses a request it does not know as a call it cannot read.
        Answer::Failed(failure) if failure.code == Code::BadRequest => Described::Older,
        Answer::Failed(failure) => Described::Failed(failure),
    }
}

/// What `call` uses that `canvas` does not have, each named once for a message: its request; for an `item_put`, the
/// item's fields, its content's kind and that kind's fields; for a `board_apply`, the same of each item, and the keys
/// its layout's nodes use; for a `board_patch`, the same of each item it puts and each layout it sets; for a
/// `layout_set`, the keys its nodes use. Each is read from the call as it goes out, so
/// nothing the canvas reads goes unchecked. A list the description leaves empty says nothing, as a description of
/// another build may lack it, and is not checked against.
pub fn missing(call: &Call, canvas: &Description) -> Vec<String> {
    let command = call.request.command();
    if !canvas.requests.is_empty() && !canvas.requests.iter().any(|known| known == command) {
        return vec![format!("the request `{command}`")];
    }
    let mut lacks = Vec::new();
    match &call.request {
        Request::ItemPut { item, .. } => item_lacks(item, canvas, &mut lacks),
        Request::BoardApply { items, layout, .. } => {
            for item in items {
                item_lacks(item, canvas, &mut lacks);
            }
            if let Some(layout) = layout {
                layout_lacks(layout, canvas, &mut lacks);
            }
        }
        Request::BoardPatch { changes, .. } => {
            for change in changes {
                match change {
                    Change::Put(item) => item_lacks(item, canvas, &mut lacks),
                    Change::Layout(Some(layout)) => layout_lacks(layout, canvas, &mut lacks),
                    _ => {}
                }
            }
        }
        Request::LayoutSet {
            layout: Some(layout),
            ..
        } => layout_lacks(layout, canvas, &mut lacks),
        _ => {}
    }
    lacks
}

/// What `item` uses that `canvas` lacks, added to `lacks`: its fields, its content's kind and that kind's fields.
fn item_lacks(item: &Item, canvas: &Description, lacks: &mut Vec<String>) {
    let Ok(Value::Object(sent)) = serde_json::to_value(item) else {
        return;
    };
    for key in sent.keys().filter(|key| *key != "content") {
        if lacks_field(&canvas.item, key) {
            push_once(lacks, format!("the item's field `{key}`"));
        }
    }
    let Some(Value::Object(content)) = sent.get("content") else {
        return;
    };
    let kind = content
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match canvas.kinds.iter().find(|info| info.kind == kind) {
        Some(info) => {
            for key in content.keys().filter(|key| *key != "kind") {
                if lacks_field(&info.fields, key) {
                    push_once(lacks, format!("the field `{key}` of the kind `{kind}`"));
                }
            }
        }
        None if !canvas.kinds.is_empty() => push_once(lacks, format!("the kind `{kind}`")),
        None => {}
    }
}

/// The keys of `layout`'s nodes that `canvas` lacks, added to `lacks`.
fn layout_lacks(layout: &Node, canvas: &Description, lacks: &mut Vec<String>) {
    let Ok(sent) = serde_json::to_value(layout) else {
        return;
    };
    let mut keys = BTreeSet::new();
    node_keys(&sent, &mut keys);
    for key in keys {
        if lacks_field(&canvas.layout, &key) {
            push_once(lacks, format!("the layout's key `{key}`"));
        }
    }
}

/// Adds `lack` to `lacks` unless it is there: a document of many items names what they lack once.
fn push_once(lacks: &mut Vec<String>, lack: String) {
    if !lacks.contains(&lack) {
        lacks.push(lack);
    }
}

/// What this command line's build knows that `canvas` lacks, each named as [`missing`] names it: the requests its
/// canvas answers, the fields of an item, the kinds and each kind's fields, and the keys of a layout's node. A list
/// the description leaves empty is not checked against, as there.
pub fn known_only_here(canvas: &Description) -> Vec<String> {
    let own = describe::description();
    let mut lacks = Vec::new();
    if !canvas.requests.is_empty() {
        for command in own
            .requests
            .iter()
            .filter(|command| !canvas.requests.contains(command))
        {
            lacks.push(format!("the request `{command}`"));
        }
    }
    for field in &own.item {
        if lacks_field(&canvas.item, &field.name) {
            lacks.push(format!("the item's field `{}`", field.name));
        }
    }
    for info in &own.kinds {
        match canvas.kinds.iter().find(|known| known.kind == info.kind) {
            Some(known) => {
                for field in &info.fields {
                    if lacks_field(&known.fields, &field.name) {
                        lacks.push(format!(
                            "the field `{}` of the kind `{}`",
                            field.name, info.kind
                        ));
                    }
                }
            }
            None if !canvas.kinds.is_empty() => lacks.push(format!("the kind `{}`", info.kind)),
            None => {}
        }
    }
    for field in &own.layout {
        if lacks_field(&canvas.layout, &field.name) {
            lacks.push(format!("the layout's key `{}`", field.name));
        }
    }
    lacks
}

/// Whether `fields` says something and has no field named `name`.
fn lacks_field(fields: &[FieldInfo], name: &str) -> bool {
    !fields.is_empty() && !fields.iter().any(|field| field.name == name)
}

/// Every key that `node`, and each node inside it, uses.
fn node_keys(node: &Value, keys: &mut BTreeSet<String>) {
    let Value::Object(fields) = node else {
        return;
    };
    for (key, value) in fields {
        keys.insert(key.clone());
        if let Value::Array(children) = value {
            for child in children {
                node_keys(child, keys);
            }
        }
    }
}

/// When the canvas on `socket` refused `call` with `refusal`, as a call it could not read or a request it does not
/// answer (`bad_request` or `internal`), or as a long call it did not read ([`too_long_for_an_older`]), the failure
/// that says that the canvas is older than this command line: with what the call uses that the canvas lacks, where
/// its description shows it, the canvas's own refusal, and how to get a canvas that has it. `None` when the canvas
/// has all the call uses and is not older, or cannot say, and its refusal stands.
///
/// A canvas reads every call that a command line of its own build or an older one writes. So one that could not read
/// this call, with nothing missing that its description shows, such as a request's own new field, which it does not
/// describe, may still lack something when its build is older; and so may a canvas from before `describe`, which
/// cannot say. The description is waited for at most a few seconds.
pub fn lacking(socket: &Path, call: &Call, refusal: &Failure) -> Option<Failure> {
    lacking_within(socket, call, refusal, ASK_WITHIN)
}

/// [`lacking`], waiting for the description at most `within`.
fn lacking_within(
    socket: &Path,
    call: &Call,
    refusal: &Failure,
    within: Duration,
) -> Option<Failure> {
    let unread = match refusal.code {
        Code::BadRequest => true,
        Code::Internal => false,
        Code::TooLarge if too_long_for_an_older(call.request.command()) => true,
        _ => return None,
    };
    let said = match describe_within(socket, within) {
        Described::Canvas(canvas) => {
            let lacks = missing(call, &canvas);
            if !lacks.is_empty() {
                format!(
                    "the running canvas, build {}, lacks what this call uses: {}",
                    canvas.build,
                    lacks.join(", ")
                )
            } else if unread && older(&canvas.build, describe::BUILD) {
                format!(
                    "the running canvas, build {}, is older than this command line and may lack what this call uses",
                    canvas.build
                )
            } else {
                return None;
            }
        }
        Described::Older if unread => {
            "the running canvas is of a build from before `describe`, older than this \
                                       command line, and may lack what this call uses"
                .to_owned()
        }
        _ => return None,
    };
    Some(Failure::new(
        Code::OlderCanvas,
        format!("{said}; it answered: {}", refusal.message),
        restart_hint(),
    ))
}

/// Whether a canvas from before the request `command` refuses a long call of it as too large, without reading it: a
/// canvas reads a call past the small line cap only for a request it knows to carry content, and every canvas knows
/// `item_put`, so this is a request that carries content other than that one.
fn too_long_for_an_older(command: &str) -> bool {
    Request::carries_content(command) && command != "item_put"
}

/// One part of a version's pre-release, as versions order them: a number before a word.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Ident {
    Number(u64),
    Word(String),
}

/// A build's version, which orders as versions do: by its three numbers, then a pre-release such as `0.2.0-dev`
/// before its release, then by the parts of its pre-release. Build metadata, after a `+`, does not count.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version {
    numbers: (u64, u64, u64),
    release: bool,
    pre: Vec<Ident>,
}

/// The version `text` names, or `None` when it names none.
fn version(text: &str) -> Option<Version> {
    let text = text.split('+').next().unwrap_or_default();
    let (release, pre) = match text.split_once('-') {
        Some((release, pre)) => (release, Some(pre)),
        None => (text, None),
    };
    let numbers: Vec<u64> = release
        .split('.')
        .map(|number| {
            number
                .bytes()
                .all(|byte| byte.is_ascii_digit())
                .then(|| number.parse().ok())
                .flatten()
        })
        .collect::<Option<_>>()?;
    let [major, minor, patch] = numbers[..] else {
        return None;
    };
    let parts = pre
        .map(|pre| {
            pre.split('.')
                .map(|part| {
                    part.parse()
                        .map_or_else(|_| Ident::Word(part.to_owned()), Ident::Number)
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Version {
        numbers: (major, minor, patch),
        release: pre.is_none(),
        pre: parts,
    })
}

/// Whether the build `canvas` is older than the build `own`. A build that is no version is not older.
fn older(canvas: &str, own: &str) -> bool {
    matches!((version(canvas), version(own)), (Some(canvas), Some(own)) if canvas < own)
}

/// What to do about a canvas older than this command line.
pub fn restart_hint() -> String {
    format!(
        "`canvas restart` starts the canvas that came with this command line, build {}, which has all it sends; \
         while boards are in use, a restart is the person's call: ask them first",
        describe::BUILD
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::os::unix::net::UnixListener;
    use std::thread;

    use serde_json::json;
    use symbios_canvas_protocol::{Content, Id, Item, Node, Part};

    use super::*;
    use crate::client::tests::{TestDir, accept};

    /// A stand-in canvas on `socket` that answers `connections` calls, one a connection, each with what `answer`
    /// gives for it, and hands back the calls it read. A call that does not come fails the test ([`accept`]).
    pub(crate) fn canvas_by_command(
        socket: &Path,
        connections: usize,
        answer: impl Fn(&Value) -> String + Send + 'static,
    ) -> thread::JoinHandle<Vec<Value>> {
        let listener = UnixListener::bind(socket).unwrap();
        thread::spawn(move || {
            let mut calls = Vec::new();
            for _ in 0..connections {
                let stream = accept(&listener);
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                let call: Value = serde_json::from_str(&line).unwrap();
                let reply = format!("{}\n", answer(&call));
                (&stream).write_all(reply.as_bytes()).unwrap();
                calls.push(call);
            }
            calls
        })
    }

    /// The description of a canvas that knows less than this build: without the kind `table`, the field `alt` of
    /// an image, the key `weight` of a layout's node, and the request `board_show`.
    pub(crate) fn lesser() -> Description {
        let mut canvas = describe::description();
        canvas.build = "0.0.9".into();
        canvas.requests.retain(|command| command != "board_show");
        canvas.kinds.retain(|info| info.kind != "table");
        for info in &mut canvas.kinds {
            info.fields.retain(|field| field.name != "alt");
        }
        canvas.layout.retain(|field| field.name != "weight");
        canvas
    }

    /// The line a canvas answers `description` with.
    pub(crate) fn described(description: &Description) -> String {
        serde_json::to_string(&Answer::done(description)).unwrap()
    }

    fn put(content: Content, title: Option<&str>) -> Call {
        Call::new(
            Some(Id::new("s1").unwrap()),
            Request::ItemPut {
                board: Id::new("plan").unwrap(),
                item: Item {
                    id: Id::new("intro").unwrap(),
                    title: title.map(str::to_owned),
                    caption: None,
                    content,
                },
            },
        )
    }

    fn item(name: &str, weight: f64) -> Node {
        Node {
            weight,
            part: Part::Item(Id::new(name).unwrap()),
        }
    }

    #[test]
    fn what_a_call_uses_that_the_canvas_lacks_is_named_from_the_call_as_it_goes_out() {
        let canvas = lesser();
        let table = put(
            Content::Table {
                columns: vec!["a".into()],
                rows: vec![],
            },
            None,
        );
        let image = put(
            Content::Image {
                image: vec![1, 2, 3].into(),
                alt: Some("a bridge".into()),
            },
            Some("Before"),
        );
        let text = put(Content::Text { text: "t".into() }, Some("Intro"));
        let layout = |weight| {
            Call::new(
                Some(Id::new("s1").unwrap()),
                Request::LayoutSet {
                    board: Id::new("plan").unwrap(),
                    layout: Some(Node::new(Part::Row(vec![
                        item("a", 1.0),
                        item("b", weight),
                    ]))),
                },
            )
        };
        let show = Call::new(
            Some(Id::new("s1").unwrap()),
            Request::BoardShow {
                board: Id::new("plan").unwrap(),
            },
        );

        assert_eq!(missing(&table, &canvas), ["the kind `table`"]);
        assert_eq!(
            missing(&image, &canvas),
            ["the field `alt` of the kind `image`"]
        );
        assert!(missing(&text, &canvas).is_empty());
        assert_eq!(
            missing(&layout(2.0), &canvas),
            ["the layout's key `weight`"]
        );
        // A weight of 1 is what an absent one means, and does not go out.
        assert!(missing(&layout(1.0), &canvas).is_empty());
        assert_eq!(missing(&show, &canvas), ["the request `board_show`"]);
        // This build's own canvas has all of it.
        let own = describe::description();
        for call in [&table, &image, &text, &layout(2.0), &show] {
            assert!(missing(call, &own).is_empty(), "{call:?}");
        }
    }

    #[test]
    fn a_content_named_by_its_hash_or_put_to_a_canvas_from_before_them_is_named_as_lacking() {
        // A canvas from before content by hash: no `hash` in any kind, no `content_put` nor `content_has`.
        let mut before = describe::description();
        before.build = "0.0.9".into();
        before
            .requests
            .retain(|command| !command.starts_with("content_"));
        for info in &mut before.kinds {
            info.fields.retain(|field| field.name != "hash");
        }
        let hash = symbios_canvas_protocol::ContentHash::of(b"a bridge");
        let named = put(
            Content::Stored {
                kind: symbios_canvas_protocol::Kind::Image,
                hash: hash.clone(),
                alt: Some("a bridge".into()),
            },
            None,
        );
        let content_put = Call::new(
            None,
            Request::ContentPut {
                bytes: vec![1, 2, 3].into(),
            },
        );
        let content_has = Call::new(None, Request::ContentHas { hashes: vec![hash] });

        assert_eq!(
            missing(&named, &before),
            ["the field `hash` of the kind `image`"]
        );
        assert_eq!(
            missing(&content_put, &before),
            ["the request `content_put`"]
        );
        assert_eq!(
            missing(&content_has, &before),
            ["the request `content_has`"]
        );
        let own = describe::description();
        for call in [&named, &content_put, &content_has] {
            assert!(missing(call, &own).is_empty(), "{call:?}");
        }
        assert_eq!(
            known_only_here(&before),
            [
                "the request `content_put`",
                "the request `content_has`",
                "the field `hash` of the kind `text`",
                "the field `hash` of the kind `markdown`",
                "the field `hash` of the kind `image`",
                "the field `hash` of the kind `table`"
            ]
        );
    }

    #[test]
    fn a_document_names_once_what_its_items_and_its_layout_use_that_the_canvas_lacks() {
        let table = |id: &str| Item {
            id: Id::new(id).unwrap(),
            title: None,
            caption: None,
            content: Content::Table {
                columns: vec!["a".into()],
                rows: vec![],
            },
        };
        let image = Item {
            id: Id::new("fig").unwrap(),
            title: None,
            caption: None,
            content: Content::Image {
                image: vec![1u8].into(),
                alt: Some("red".into()),
            },
        };
        let layout: Node = serde_json::from_value(json!(
            {"row": [{"item": "one", "weight": 2}, {"item": "two"}]}
        ))
        .unwrap();
        let apply = Call::new(
            Some(Id::new("s1").unwrap()),
            Request::BoardApply {
                board: Id::new("plan").unwrap(),
                title: None,
                items: vec![table("one"), image, table("two")],
                layout: Some(layout),
                show: false,
            },
        );

        assert_eq!(
            missing(&apply, &lesser()),
            [
                "the kind `table`",
                "the field `alt` of the kind `image`",
                "the layout's key `weight`"
            ]
        );
        assert!(missing(&apply, &describe::description()).is_empty());

        // A patch names so what its puts and its layouts use, and a canvas without the request names that alone.
        let Request::BoardApply { items, layout, .. } = apply.request else {
            unreachable!()
        };
        let mut changes: Vec<Change> = items.into_iter().map(Change::Put).collect();
        changes.push(Change::Remove(Id::new("one").unwrap()));
        changes.push(Change::Layout(layout));
        let patch = Call::new(
            Some(Id::new("s1").unwrap()),
            Request::BoardPatch {
                board: Id::new("plan").unwrap(),
                changes,
                show: false,
            },
        );
        assert_eq!(
            missing(&patch, &lesser()),
            [
                "the kind `table`",
                "the field `alt` of the kind `image`",
                "the layout's key `weight`"
            ]
        );
        let mut older = lesser();
        older.requests.retain(|command| command != "board_patch");
        assert_eq!(missing(&patch, &older), ["the request `board_patch`"]);
        assert!(missing(&patch, &describe::description()).is_empty());
    }

    #[test]
    fn a_description_without_a_list_says_nothing_of_what_it_would_list() {
        let silent: Description = serde_json::from_value(json!({"build": "0.0.9"})).unwrap();
        let table = put(
            Content::Table {
                columns: vec![],
                rows: vec![],
            },
            Some("t"),
        );
        assert!(missing(&table, &silent).is_empty());
        assert!(known_only_here(&silent).is_empty());
    }

    #[test]
    fn what_only_this_build_knows_is_what_the_lesser_canvas_lacks() {
        assert_eq!(
            known_only_here(&lesser()),
            [
                "the request `board_show`",
                "the field `alt` of the kind `image`",
                "the kind `table`",
                "the layout's key `weight`",
            ]
        );
        assert!(known_only_here(&describe::description()).is_empty());
    }

    /// What [`lacking`] makes of `refusal` of `call` from a stand-in canvas, in a directory `name` of its own, that
    /// describes itself as `canvas`: asked once, for its description without a session.
    fn lacking_from(
        name: &str,
        canvas: &Description,
        call: &Call,
        refusal: &Failure,
    ) -> Option<Failure> {
        let dir = TestDir::new(name);
        let socket = dir.join("c.sock");
        let line = described(canvas);
        let stand_in = canvas_by_command(&socket, 1, move |_| line.clone());
        let made = lacking(&socket, call, refusal);
        let calls = stand_in.join().unwrap();
        assert_eq!(calls[0]["request"], json!({"command": "describe"}));
        assert_eq!(calls[0].get("session"), None);
        made
    }

    #[test]
    fn a_refusal_an_older_canvas_can_explain_becomes_older_canvas_with_its_own_words() {
        let table = put(
            Content::Table {
                columns: vec!["a".into()],
                rows: vec![],
            },
            None,
        );
        let unread = Failure::new(Code::BadRequest, "unknown variant `table`", "h");

        let older = lacking_from("lacks-kind", &lesser(), &table, &unread).unwrap();

        assert_eq!(older.code, Code::OlderCanvas);
        assert!(
            older.message.contains("build 0.0.9")
                && older.message.contains("the kind `table`")
                && older
                    .message
                    .ends_with("; it answered: unknown variant `table`"),
            "{}",
            older.message
        );
        assert!(
            older.hint.contains("canvas restart")
                && older.hint.contains(describe::BUILD)
                && older.hint.contains("person's call"),
            "{}",
            older.hint
        );
    }

    /// A call that puts a content in the store, and the refusal of a canvas from before `content_put`, which reads a
    /// call past the small line cap for an `item_put` alone.
    fn long_content_put() -> (Call, Failure) {
        let call = Call::new(
            None,
            Request::ContentPut {
                bytes: vec![1, 2, 3].into(),
            },
        );
        let refusal = Failure::new(
            Code::TooLarge,
            "the request holds 2000000 bytes, past the cap of 1048576 for a request that carries no content",
            "send less at once: only item_put carries content, and any other request is short",
        );
        (call, refusal)
    }

    #[test]
    fn a_long_content_put_that_an_older_canvas_refuses_as_too_large_becomes_older_canvas() {
        let mut before = describe::description();
        before.build = "0.0.9".into();
        before
            .requests
            .retain(|command| !command.starts_with("content_"));
        let (content_put, too_long) = long_content_put();

        let older = lacking_from("long-put", &before, &content_put, &too_long).unwrap();

        assert_eq!(older.code, Code::OlderCanvas);
        assert!(
            older
                .message
                .contains("build 0.0.9, lacks what this call uses: the request `content_put`")
                && older
                    .message
                    .ends_with("; it answered: the request holds 2000000 bytes, past the cap of 1048576 for a request that carries no content"),
            "{}",
            older.message
        );
        // A canvas that has the request refuses a content past its own caps as too large, and that stands.
        assert_eq!(
            lacking_from(
                "long-put-same",
                &describe::description(),
                &content_put,
                &too_long
            ),
            None
        );
    }

    #[test]
    fn an_older_canvas_that_cannot_read_a_call_may_lack_what_it_does_not_describe() {
        // A request's own new field is nothing a description shows: the canvas only fails to read the call.
        let text = put(Content::Text { text: "t".into() }, None);
        let unread = Failure::new(Code::BadRequest, "unknown field `wrap`", "h");

        let older = lacking_from("may-lack", &lesser(), &text, &unread).unwrap();

        assert_eq!(older.code, Code::OlderCanvas);
        assert!(
            older
                .message
                .contains("build 0.0.9, is older than this command line and may lack")
                && older.message.ends_with("it answered: unknown field `wrap`"),
            "{}",
            older.message
        );
    }

    #[test]
    fn a_refusal_stands_when_the_canvas_is_not_older_or_did_not_fail_to_read_the_call() {
        let text = put(Content::Text { text: "t".into() }, None);
        let unread = Failure::new(Code::BadRequest, "unknown field `wrap`", "h");
        let fault = Failure::new(Code::Internal, "a fault of its own", "h");
        let mut newer = describe::description();
        newer.build = "99.0.0".into();

        assert_eq!(
            lacking_from("same", &describe::description(), &text, &unread),
            None
        );
        assert_eq!(lacking_from("newer", &newer, &text, &unread), None);
        // A request it answers, refused as a fault: nothing it lacks.
        assert_eq!(lacking_from("fault", &lesser(), &text, &fault), None);
    }

    #[test]
    fn only_a_refusal_of_reading_or_answering_asks_the_canvas_and_a_canvas_that_is_gone_says_nothing()
     {
        let dir = TestDir::new("filter");
        let socket = dir.join("c.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let table = put(
            Content::Table {
                columns: vec!["a".into()],
                rows: vec![],
            },
            None,
        );

        for code in [Code::NoSuchBoard, Code::BadId, Code::TooLarge] {
            assert_eq!(
                lacking(&socket, &table, &Failure::new(code, "m", "h")),
                None,
                "{code:?}"
            );
        }

        assert_eq!(
            listener.accept().map(drop).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock,
            "a refusal of another kind asked the canvas"
        );
        let unread = Failure::new(Code::BadRequest, "m", "h");
        assert_eq!(lacking(&dir.join("gone.sock"), &table, &unread), None);
    }

    #[test]
    fn builds_order_as_versions_do() {
        assert!(older("0.1.0", "0.2.0"));
        assert!(older("0.2.0-dev", "0.2.0"));
        assert!(older("0.2.0-dev.2", "0.2.0-dev.10"));
        assert!(older("0.2.0-dev.9", "0.2.0-rc"));
        assert!(older("0.9.9", "0.10.0"));
        assert!(!older("0.2.0", "0.2.0"));
        assert!(!older("0.2.0+a", "0.2.0+b"));
        assert!(!older("0.3.0", "0.2.0"));
        assert!(!older("0.2.0", "0.2.0-dev"));
        for not_a_version in ["", "0.2", "0.2.0.1", "x.2.0", "+1.2.0", "0.-2.0"] {
            assert!(!older(not_a_version, "9.0.0"), "`{not_a_version}`");
            assert!(!older("0.0.1", not_a_version), "`{not_a_version}`");
        }
    }

    #[test]
    fn a_canvas_from_before_describe_may_lack_what_it_refuses_to_read() {
        let dir = TestDir::new("before");
        let socket = dir.join("c.sock");
        let unknown = r#"{"ok": false, "error": {"code": "bad_request", "message": "the canvas could not read the request: unknown variant `describe`", "hint": "h"}}"#;
        let canvas = canvas_by_command(&socket, 3, move |_| unknown.to_owned());
        let table = put(
            Content::Table {
                columns: vec!["a".into()],
                rows: vec![],
            },
            None,
        );
        let refused = Failure::new(Code::BadRequest, "unknown variant `table`", "h");
        let (content_put, too_long) = long_content_put();

        let older = lacking(&socket, &table, &refused).unwrap();
        let internal = Failure::new(Code::Internal, "m", "h");
        let stands = lacking(&socket, &table, &internal);
        let long = lacking(&socket, &content_put, &too_long).unwrap();

        canvas.join().unwrap();
        assert_eq!(older.code, Code::OlderCanvas);
        assert!(
            older.message.contains("before `describe`")
                && older.message.contains("unknown variant `table`"),
            "{}",
            older.message
        );
        assert_eq!(
            stands, None,
            "an internal failure of an older canvas stands"
        );
        assert_eq!(long.code, Code::OlderCanvas);
        assert!(
            long.message.contains("before `describe`")
                && long
                    .message
                    .ends_with("for a request that carries no content"),
            "{}",
            long.message
        );
    }

    #[test]
    fn a_canvas_that_keeps_the_description_waiting_is_not_waited_for_long() {
        let dir = TestDir::new("hung");
        let socket = dir.join("c.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        // The stand-in takes the call and answers nothing, as a canvas stuck in a frame does.
        let canvas = thread::spawn(move || {
            let stream = accept(&listener);
            thread::sleep(Duration::from_secs(2));
            drop(stream);
        });
        let timed_out = Failure::new(Code::Internal, "did not answer within 30 s", "h");
        let text = put(Content::Text { text: "t".into() }, None);

        let started = std::time::Instant::now();
        let stands = lacking_within(&socket, &text, &timed_out, Duration::from_millis(200));

        assert_eq!(stands, None);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        assert!(ASK_WITHIN < Request::Describe.answer_within());
        canvas.join().unwrap();
    }
}
