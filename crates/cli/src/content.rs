//! What `canvas item put` and `canvas content put` send: a content, read from a file or stdin, as its kind takes it,
//! or for an item one the canvas's store holds, named by its hash; what `canvas kinds` prints, the canvas's
//! description with how the command line reads each kind; and what `canvas layout set` sends: a board's layout, read
//! the same way.

use std::fs::File;
use std::io::Read as _;
use std::path::Path;

use serde_json::{Value, json};
use symbios_canvas_protocol::{
    Bytes, Cell, Code, Content, ContentHash, Control, Failure, Kind, MAX_CONTENT_BYTES,
    MAX_SMALL_LINE_BYTES, Node, StoredTable, describe,
};

use crate::Env;
use crate::known::{self, Described};

/// What `canvas item put` reads each kind from, and the options it takes for it besides `--title` and `--caption`,
/// in the order of [`Content::KINDS`], but the controls, which no file holds ([`CONTROL_FROM`]). `canvas content
/// put` reads a kind from the same, and `--hash` names one the canvas's store holds in place of any ([`NAMED`]).
/// The rest of what `canvas kinds` says comes from the protocol crate.
const KINDS: [(&str, &str, &[&str]); 4] = [
    ("text", "a UTF-8 text file, or stdin", &[]),
    ("markdown", "a UTF-8 Markdown file, or stdin", &[]),
    ("image", "a PNG or JPEG file, or stdin", &["--alt"]),
    (
        "table",
        "CSV with a header row, or the JSON object {\"columns\": [...], \"rows\": [[...], ...]}, as a file or stdin",
        &[],
    ),
];

/// What `canvas kinds` gives as the `from` of a control, which has no `options`: no file holds one, and only a
/// document or a patch puts one.
const CONTROL_FROM: &str = "its fields, in an item's content, in a document (`canvas board apply`) or a patch's `put` \
                            (`canvas board patch`): no file holds a control, and `canvas item put` puts none";

/// What `canvas kinds` adds to the `from` of each kind that has the field `hash`: the content can be one the store
/// holds.
const NAMED: &str = "; or, with --hash, a content of the kind that the canvas's store holds, as `canvas content put` \
                     keeps it from the same";

/// `canvas kinds`: what the canvas knows, as `described` gives it: the running canvas's description, or, when none
/// describes itself, that of the canvas that came with this command line, with a note that says why. A description
/// holds the requests the canvas answers, the fields of an item, every kind an item can be with what it shows, its
/// fields and their types, its limits and the first build that has it, the fields of a layout's node, the fields of
/// a `board_apply`, the changes of a `board_patch`, the types of a value of a board's state, and the canvas's
/// limits. The command line adds to each kind what `canvas item put` reads it from and the options it
/// takes, joined by the kind's name, so that a kind it has no reading of, as a newer canvas's may be, comes without
/// them; and to the running canvas's description, what only the command line knows ([`known::known_only_here`]).
pub fn kinds(described: &Described) -> Value {
    let own = "this is what the canvas that came with this command line knows";
    let (description, note) = match described {
        Described::Canvas(canvas) => (canvas.clone(), None),
        Described::NoCanvas => (
            describe::description(),
            Some(format!("no canvas runs: {own}; `canvas start` starts it")),
        ),
        Described::Older => (
            describe::description(),
            Some(format!(
                "the running canvas does not answer `describe`: it is of a build from before it, older than this \
                 command line, and may lack some of what this lists. {}",
                known::restart_hint()
            )),
        ),
        Described::Failed(failure) => (
            describe::description(),
            Some(format!(
                "the canvas's description could not be had: {}; {own}",
                failure.message
            )),
        ),
    };
    let kinds: Vec<Value> = description
        .kinds
        .iter()
        .map(|info| {
            let own = KINDS.iter().find(|(kind, ..)| *kind == info.kind);
            let mut described = json!(info);
            if let Some((_, from, own)) = own {
                let options: Vec<&str> = ["--title", "--caption"]
                    .into_iter()
                    .chain(own.iter().copied())
                    .collect();
                // A canvas from before content by hash has no `hash` to name one by.
                let named = if info.fields.iter().any(|field| field.name == "hash") {
                    NAMED
                } else {
                    ""
                };
                described["from"] = json!(format!("{from}{named}"));
                described["options"] = json!(options);
            } else if Control::KINDS.contains(&info.kind.as_str()) {
                described["from"] = json!(CONTROL_FROM);
            }
            described
        })
        .collect();
    let mut printed = json!({
        "described_by": if note.is_none() { "canvas" } else { "command line" },
        "build": description.build,
        "command_line_build": describe::BUILD,
        "protocol": description.protocol,
        "about": "what the canvas knows: the running one's, as it describes itself, or the one's that came with this \
                  command line when none does, as `described_by` says, with a `note` that says why. `requests` are \
                  the requests it answers; `item` and each kind's `fields` are the JSON of an `item_put` call, \
                  `layout` the keys of a layout's node, `apply` the fields of a `board_apply` beside its board, \
                  `changes` the changes of a `board_patch`, and `values` the types of a value of a board's state; \
                  `limits` are its caps by name. `from` says what the command line reads a kind from, and `options` \
                  what `canvas item put` takes for it; a control has no `options`, as only a document or a patch puts \
                  one, and a kind with neither is one this command line cannot put. A kind or a field is in a canvas \
                  from the build its `since` names on. `only_command_line_knows` lists what this command line has \
                  that the running canvas lacks: `canvas restart` starts the canvas that came with this command line, \
                  which has it, and while boards are in use, a restart is the person's call",
        "requests": description.requests,
        "item": description.item,
        "kinds": kinds,
        "layout": description.layout,
        "apply": description.apply,
        "changes": description.changes,
        "values": description.values,
        "limits": description.limits,
    });
    match note {
        None => printed["only_command_line_knows"] = json!(known::known_only_here(&description)),
        Some(note) => printed["note"] = json!(note),
    }
    printed
}

/// The bytes of the file at `path`, or of stdin when there is none, and where they came from. Reading stops one byte
/// past `most`, so that a caller refuses what is too large without reading it all.
pub(crate) fn read_up_to(
    path: Option<&str>,
    most: usize,
    env: &Env,
) -> Result<(Vec<u8>, String), Failure> {
    let most = u64::try_from(most).unwrap_or(u64::MAX).saturating_add(1);
    match path {
        Some(path) => {
            let unreadable = |error: std::io::Error| {
                Failure::new(
                    Code::Io,
                    format!("could not read {path}: {error}"),
                    "check the path; a relative one starts in the directory the command runs in",
                )
            };
            let mut bytes = Vec::new();
            File::open(Path::new(path))
                .and_then(|file| file.take(most).read_to_end(&mut bytes))
                .map_err(unreadable)?;
            Ok((bytes, path.to_owned()))
        }
        None => {
            let bytes = env.read_input(most).map_err(|error| {
                Failure::new(
                    Code::Io,
                    format!("could not read stdin: {error}"),
                    "pass it with --file instead",
                )
            })?;
            Ok((bytes, "stdin".to_owned()))
        }
    }
}

/// The bytes of a content: the file at `path`, or stdin when there is none. Reading stops past
/// [`MAX_CONTENT_BYTES`], which a content of any kind keeps to, so that a file too large is refused without
/// reading it all.
pub fn read(path: Option<&str>, env: &Env) -> Result<Vec<u8>, Failure> {
    let (bytes, from) = read_up_to(path, MAX_CONTENT_BYTES, env)?;
    if bytes.len() > MAX_CONTENT_BYTES {
        return Err(Failure::new(
            Code::TooLarge,
            format!("{from} holds more than the {MAX_CONTENT_BYTES} bytes one content may hold"),
            "show less at once: scale an image down, or split a text or a table over several items",
        ));
    }
    Ok(bytes)
}

/// A board's layout, read from the file at `path` or from stdin: the JSON of its outermost node, or `null` for the
/// default, one column. Its shape is checked as the canvas checks it ([`Node::check`]); whether the items it names
/// are on the board, the canvas checks. Reading stops past [`MAX_SMALL_LINE_BYTES`], the most the call may carry.
pub fn layout(path: Option<&str>, env: &Env) -> Result<Option<Node>, Failure> {
    let (bytes, from) = read_up_to(path, MAX_SMALL_LINE_BYTES, env)?;
    if bytes.len() > MAX_SMALL_LINE_BYTES {
        return Err(Failure::new(
            Code::TooLarge,
            format!(
                "{from} holds more than the {MAX_SMALL_LINE_BYTES} bytes a layout's call may carry"
            ),
            "lay out fewer items one by one: the items a layout does not name follow below it",
        ));
    }
    let json = bytes.strip_prefix("\u{feff}".as_bytes()).unwrap_or(&bytes);
    let layout: Option<Node> = serde_json::from_slice(json).map_err(|error| {
        Failure::new(
            Code::BadLayout,
            format!("the layout in {from} does not read: {error}"),
            "write it as JSON: each node an object with one of `row`, `column` or `item`, and a `weight` if it \
             needs one, such as {\"row\": [{\"item\": \"before\"}, {\"item\": \"after\"}]}; `canvas help \
             layout set` says more",
        )
    })?;
    if let Some(layout) = &layout {
        layout.check()?;
    }
    Ok(layout)
}

/// The content of `kind`, read from the file at `path` or from stdin, and checked as the canvas will check it, so
/// that a content it would refuse is not sent. The kind and `alt` are checked before anything is read.
pub fn load(
    kind: &str,
    path: Option<&str>,
    alt: Option<&str>,
    env: &Env,
) -> Result<Content, Failure> {
    check_kind(kind, alt)?;
    content(kind, read(path, env)?, alt)
}

/// An item's content of `kind` named by its hash, `hash`, as one the canvas's store holds, which the canvas checks as
/// the kind. The kind, `alt` and the hash are checked here.
pub fn named(kind: &str, hash: &str, alt: Option<&str>) -> Result<Content, Failure> {
    check_kind(kind, alt)?;
    let hash = hash.parse::<ContentHash>().map_err(|error| {
        let mut failure = Failure::from(error);
        failure.message = format!("`{hash}` is not a hash: {}", failure.message);
        failure
    })?;
    let kind = Kind::named(kind).ok_or_else(|| {
        Failure::new(
            Code::Internal,
            format!("this command line knows the kind `{kind}` and cannot name it"),
            "this is a bug in the command line: report it with the command",
        )
    })?;
    Ok(Content::Stored {
        kind,
        hash,
        alt: alt.map(str::to_owned),
    })
}

/// Whether `kind` is one that a file holds, and `alt`, which is for an image only, fits it: a control is in no file.
fn check_kind(kind: &str, alt: Option<&str>) -> Result<(), Failure> {
    if Control::KINDS.contains(&kind) {
        return Err(Failure::new(
            Code::BadArguments,
            format!("a {kind} is a control, which no file holds"),
            "give a control its fields in an item's content, in a document (`canvas board apply`) or a patch \
             (`canvas board patch`); `canvas kinds` lists them",
        ));
    }
    if !Content::KINDS.contains(&kind) {
        return Err(Failure::new(
            Code::BadArguments,
            format!(
                "there is no kind `{kind}`: an item is one of {}",
                Content::KINDS.join(", ")
            ),
            "run `canvas kinds` for what each kind shows and takes",
        ));
    }
    if alt.is_some() && kind != "image" {
        return Err(Failure::new(
            Code::BadArguments,
            format!("`--alt` is for an image, and this item is a {kind}"),
            "leave --alt out, or put an image",
        ));
    }
    Ok(())
}

/// The content of `kind` made from `bytes`, and checked as the canvas will check it.
fn content(kind: &str, bytes: Vec<u8>, alt: Option<&str>) -> Result<Content, Failure> {
    check_kind(kind, alt)?;
    let text = |bytes: Vec<u8>| {
        String::from_utf8(bytes).map_err(|error| {
            Failure::new(
                Code::BadContent,
                format!("the {kind} is not UTF-8: {error}; a {kind} is text in UTF-8"),
                "convert it to UTF-8 first, such as with iconv",
            )
        })
    };
    let content = match kind {
        "text" => Content::Text { text: text(bytes)? },
        "markdown" => Content::Markdown {
            markdown: text(bytes)?,
        },
        "image" => Content::Image {
            image: Bytes(bytes),
            alt: alt.map(str::to_owned),
        },
        "table" => table(&text(bytes)?)?,
        other => {
            return Err(Failure::new(
                Code::Internal,
                format!("this command line knows the kind `{other}` and cannot read it"),
                "this is a bug in the command line: report it with the command",
            ));
        }
    };
    content.check()?;
    Ok(content)
}

/// A table from the JSON object of its columns and rows, or else from CSV whose first record names the columns.
/// In CSV every cell is the text it holds, and an empty one is empty: nothing is read as a number, so the table
/// shows what the file says.
fn table(text: &str) -> Result<Content, Failure> {
    // A byte order mark at the start, which some editors write, is passed over before the format is told.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim_start().starts_with('{') {
        let table: StoredTable = serde_json::from_str(text).map_err(|error| {
            Failure::new(
                Code::BadContent,
                format!("the table is not the JSON object of its columns and rows: {error}"),
                "write it as {\"columns\": [\"a\", \"b\"], \"rows\": [[1, \"x\"], [2, null]]}, or as CSV with a \
                 header row",
            )
        })?;
        return Ok(Content::Table {
            columns: table.columns,
            rows: table.rows,
        });
    }
    let mut records = csv(text)?.into_iter();
    let Some(columns) = records.next() else {
        return Err(Failure::new(
            Code::BadContent,
            "the table is empty: CSV needs a header row that names the columns",
            "put the columns' names on the first line, such as `build,seconds`",
        ));
    };
    let rows = records
        .map(|record| {
            record
                .into_iter()
                .map(|field| {
                    if field.is_empty() {
                        Cell::Empty
                    } else {
                        Cell::Text(field)
                    }
                })
                .collect()
        })
        .collect();
    Ok(Content::Table { columns, rows })
}

/// The records of CSV, as RFC 4180 writes them: fields split by commas, records by line ends (`\n` or `\r\n`), and a
/// field in double quotes may hold commas, line ends and doubled quotes. A line with nothing on it is no record, and
/// a byte order mark at the start is passed over.
fn csv(text: &str) -> Result<Vec<Vec<String>>, Failure> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut records = Vec::new();
    let mut record = Vec::new();
    let mut field = String::new();
    // Whether the record has begun: a line with nothing on it is no record.
    let mut begun = false;
    let mut quoted_from = None;
    let mut line = 1;
    let mut chars = text.chars().peekable();
    while let Some(char) = chars.next() {
        if quoted_from.is_some() {
            match char {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    field.push('"');
                }
                '"' => quoted_from = None,
                _ => {
                    if char == '\n' {
                        line += 1;
                    }
                    field.push(char);
                }
            }
            continue;
        }
        match char {
            '"' if field.is_empty() => {
                quoted_from = Some(line);
                begun = true;
            }
            ',' => {
                record.push(std::mem::take(&mut field));
                begun = true;
            }
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' => {
                if begun {
                    record.push(std::mem::take(&mut field));
                    records.push(std::mem::take(&mut record));
                }
                begun = false;
                line += 1;
            }
            _ => {
                field.push(char);
                begun = true;
            }
        }
    }
    if let Some(from) = quoted_from {
        return Err(Failure::new(
            Code::BadContent,
            format!("the CSV has a quoted field that does not end, from line {from}"),
            "close the field with a double quote, and write a quote inside a field as two",
        ));
    }
    if begun {
        record.push(field);
        records.push(record);
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn records(expected: &[&[&str]]) -> Vec<Vec<String>> {
        expected
            .iter()
            .map(|record| record.iter().map(|field| (*field).to_owned()).collect())
            .collect()
    }

    #[test]
    fn csv_is_read_as_rfc_4180_writes_it() {
        assert_eq!(
            csv("build,seconds\r\n0.26.1,48\r\n0.26.2,41\r\n").unwrap(),
            records(&[&["build", "seconds"], &["0.26.1", "48"], &["0.26.2", "41"]])
        );
        assert_eq!(
            csv("\u{feff}a,b\n\"one, two\",\"say \"\"hi\"\"\"\n\"two\nlines\",\n\nlast,x").unwrap(),
            records(&[
                &["a", "b"],
                &["one, two", "say \"hi\""],
                &["two\nlines", ""],
                &["last", "x"]
            ])
        );
        let unended = csv("a,b\n\"open,1\n").unwrap_err();
        assert_eq!(unended.code, Code::BadContent);
        assert!(
            unended.message.contains("from line 2"),
            "{}",
            unended.message
        );
    }

    #[test]
    fn a_table_comes_from_csv_or_from_the_json_of_its_columns_and_rows() {
        let from_csv = content("table", b"build,note\n0.26.2,\n".to_vec(), None).unwrap();
        let from_json = content(
            "table",
            br#" {"columns": ["build", "note"], "rows": [["0.26.2", null]]}"#.to_vec(),
            None,
        )
        .unwrap();
        let marked = [
            "\u{feff}".as_bytes(),
            br#"{"columns": ["build", "note"], "rows": [["0.26.2", null]]}"#,
        ]
        .concat();
        let from_marked_json = content("table", marked, None).unwrap();

        let expected = Content::Table {
            columns: vec!["build".into(), "note".into()],
            rows: vec![vec![Cell::Text("0.26.2".into()), Cell::Empty]],
        };
        assert_eq!(from_csv, expected);
        assert_eq!(from_json, expected);
        assert_eq!(
            from_marked_json, expected,
            "a byte order mark does not make JSON into CSV"
        );
        let ragged = content("table", b"a,b\n1\n".to_vec(), None).unwrap_err();
        assert_eq!(ragged.code, Code::BadContent);
        assert!(
            ragged.message.contains("row 1 has 1 cells"),
            "{}",
            ragged.message
        );
    }

    #[test]
    fn a_content_the_canvas_would_refuse_is_refused_before_it_is_sent() {
        for (kind, bytes, alt, code, says) in [
            ("text", &b"caf\xe9"[..], None, Code::BadContent, "not UTF-8"),
            (
                "image",
                b"GIF89a",
                None,
                Code::BadContent,
                "neither a PNG nor a JPEG",
            ),
            (
                "text",
                b"x",
                Some("words"),
                Code::BadArguments,
                "`--alt` is for an image",
            ),
            (
                "chart",
                b"x",
                None,
                Code::BadArguments,
                "there is no kind `chart`",
            ),
            ("table", b"", None, Code::BadContent, "the table is empty"),
            (
                "table",
                b"{\"columns\": 1}",
                None,
                Code::BadContent,
                "not the JSON object",
            ),
        ] {
            let failure = content(kind, bytes.to_vec(), alt).unwrap_err();
            assert_eq!(failure.code, code, "{kind}: {}", failure.message);
            assert!(
                failure.message.contains(says),
                "{kind}: {}",
                failure.message
            );
        }
    }

    #[test]
    fn content_is_read_from_a_file_or_stdin_and_never_past_the_cap() {
        let dir = std::env::temp_dir().join(format!("scc-content-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("note.txt");
        std::fs::write(&file, b"from the file").unwrap();
        let big = dir.join("big.txt");
        std::fs::write(&big, vec![b'x'; MAX_CONTENT_BYTES + 1]).unwrap();

        let from_file = read(file.to_str(), &Env::default());
        let from_stdin = read(None, &Env::default().with_input(&b"from stdin"[..]));
        let too_big = read(big.to_str(), &Env::default()).unwrap_err();
        let missing = read(dir.join("none.txt").to_str(), &Env::default()).unwrap_err();
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(from_file.unwrap(), b"from the file");
        assert_eq!(from_stdin.unwrap(), b"from stdin");
        assert_eq!(too_big.code, Code::TooLarge);
        assert_eq!(missing.code, Code::Io);
    }

    #[test]
    fn kinds_lists_every_kind_with_its_options() {
        let listed = kinds(&Described::NoCanvas);
        let names: Vec<&str> = listed["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|kind| kind["kind"].as_str().unwrap())
            .collect();

        assert_eq!(names, Content::KINDS);
        // The command line reads every kind the protocol has from a file but the controls, and no other.
        let own: Vec<&str> = KINDS.iter().map(|(kind, ..)| *kind).collect();
        let files: Vec<&str> = Content::KINDS
            .into_iter()
            .filter(|kind| !Control::KINDS.contains(kind))
            .collect();
        assert_eq!(own, files);
        for kind in listed["kinds"].as_array().unwrap() {
            let control = Control::KINDS.contains(&kind["kind"].as_str().unwrap());
            assert!(kind["from"].is_string(), "{kind}");
            assert_eq!(kind["options"].is_array(), !control, "{kind}");
        }
        assert_eq!(
            listed["kinds"][2]["options"],
            json!(["--title", "--caption", "--alt"])
        );
    }

    #[test]
    fn kinds_offers_a_content_by_its_hash_only_where_the_canvas_has_the_field() {
        let mut before = describe::description();
        for info in &mut before.kinds {
            info.fields.retain(|field| field.name != "hash");
        }
        let froms = |listed: &Value| -> Vec<String> {
            listed["kinds"]
                .as_array()
                .unwrap()
                .iter()
                .map(|kind| kind["from"].as_str().unwrap().to_owned())
                .collect()
        };

        let old = froms(&kinds(&Described::Canvas(before)));
        let own = froms(&kinds(&Described::NoCanvas));

        assert_eq!(old.len(), Content::KINDS.len());
        assert!(old.iter().all(|from| !from.contains("--hash")), "{old:?}");
        assert!(
            own.iter()
                .all(|from| from.ends_with(NAMED) || from == CONTROL_FROM),
            "{own:?}"
        );
        assert_eq!(own.iter().filter(|from| *from == CONTROL_FROM).count(), 6);
    }

    #[test]
    fn a_control_is_put_by_a_document_or_a_patch_and_no_file_or_hash_holds_one() {
        let env = Env::default();
        for kind in Control::KINDS {
            let from_file = load(kind, Some("/nowhere/at/all"), None, &env).unwrap_err();
            let by_hash = named(kind, "4a7d1ed414474e40c3b2a19f0e5d6c7b", None).unwrap_err();
            for failure in [from_file, by_hash] {
                assert_eq!(failure.code, Code::BadArguments, "{kind}");
                assert!(failure.message.contains("control"), "{}", failure.message);
                assert!(
                    failure.hint.contains("canvas board apply"),
                    "{}",
                    failure.hint
                );
            }
        }
    }
}
