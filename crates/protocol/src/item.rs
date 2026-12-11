//! Items: what a board shows, as an agent puts it and as the board holds it.

use std::borrow::Cow;
use std::fmt;

use serde::de::{self, DeserializeSeed, Deserializer, SeqAccess, Visitor};
use serde::{Deserialize, Serialize, Serializer};

use crate::control::{Button, ChoiceOption, ChoiceStyle, Control, Field, Number, Slider, Toggle};
use crate::{
    Bytes, Code, ContentHash, Failure, Id, MAX_CONTENT_BYTES, MAX_LABEL_BYTES, MAX_TABLE_CELLS,
    MAX_TABLE_COLUMNS,
};

/// An item as an agent puts it on a board: `item_put`. A put on an id the board already has replaces that item in
/// place, where it stands in the layout and in the board's order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    /// The item's id on its board.
    pub id: Id,
    /// A heading shown above the item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// A line shown below the item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    /// What the item shows.
    pub content: Content,
}

impl Item {
    /// Whether its words keep to [`MAX_LABEL_BYTES`]: its title, its caption, an image's `alt`, and a control's
    /// words ([`Control::check_labels`]).
    pub fn check_labels(&self) -> Result<(), Failure> {
        let alt = match &self.content {
            Content::Image { alt, .. } | Content::Stored { alt, .. } => alt.as_deref(),
            _ => None,
        };
        for (what, label) in [
            ("title", self.title.as_deref()),
            ("caption", self.caption.as_deref()),
            ("alt", alt),
        ] {
            if let Some(label) = label {
                check_label(what, label)?;
            }
        }
        if let Content::Control(control) = &self.content {
            control.check_labels()?;
        }
        Ok(())
    }
}

/// Whether a title, a caption or an image's words, which `what` names, keep to [`MAX_LABEL_BYTES`].
pub fn check_label(what: &str, label: &str) -> Result<(), Failure> {
    if label.len() <= MAX_LABEL_BYTES {
        return Ok(());
    }
    Err(Failure::new(
        Code::TooLarge,
        format!(
            "the {what} holds {} bytes, past the cap of {MAX_LABEL_BYTES}",
            label.len()
        ),
        format!(
            "keep the {what} to words read at a glance, and put longer text in an item of its own"
        ),
    ))
}

/// What an item shows, by its `kind`: the content itself, or, in place of the kind's own field, the `hash` of a
/// content the canvas's store holds ([`Content::Stored`]); or a control the person operates ([`Control`]).
///
/// It is read through a flat shape of every kind's fields, so that serde reads a large table straight into place
/// rather than copying it into a tree first, as it does for an enum whose tag decides its shape. A table's columns
/// and cells are counted as they are read, and reading stops past [`MAX_TABLE_COLUMNS`] or [`MAX_TABLE_CELLS`]. It
/// is written as the same flat object: `kind`, and the fields it has.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(try_from = "ContentWire")]
pub enum Content {
    /// Plain text, shown as written.
    Text {
        /// The text.
        text: String,
    },
    /// Markdown, rendered.
    Markdown {
        /// The Markdown source.
        markdown: String,
    },
    /// A PNG or JPEG image.
    Image {
        /// The image file's bytes.
        image: Bytes,
        /// Words that stand in for the image where it cannot be seen.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alt: Option<String>,
    },
    /// A table.
    Table {
        /// The columns' names, left to right.
        columns: Vec<String>,
        /// The rows, top to bottom, each with one cell per column.
        rows: Vec<Vec<Cell>>,
    },
    /// A content the canvas's store holds already, named by its hash in place of the kind's own field, so that it
    /// travels once: `content_put` keeps one and answers its hash. Its bytes are what [`Content::stored`] gives for
    /// the kind: a text's UTF-8, an image's file, a table as the JSON object of its columns and rows. The canvas
    /// checks them as the kind when an item names them.
    Stored {
        /// The kind it shows as.
        kind: Kind,
        /// The content's hash.
        hash: ContentHash,
        /// For an image, words that stand in for it where it cannot be seen.
        alt: Option<String>,
    },
    /// A control the person operates, which shows a value of the board's state and changes it. It has no content
    /// for the store: the board holds it as it is put.
    Control(Control),
}

impl Serialize for Content {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut flat = ContentOut {
            kind: self.kind(),
            ..ContentOut::default()
        };
        match self {
            Self::Text { text } => flat.text = Some(text),
            Self::Markdown { markdown } => flat.markdown = Some(markdown),
            Self::Image { image, alt } => {
                flat.image = Some(image);
                flat.alt = alt.as_deref();
            }
            Self::Table { columns, rows } => {
                flat.columns = Some(columns);
                flat.rows = Some(rows);
            }
            Self::Stored { hash, alt, .. } => {
                flat.hash = Some(hash);
                flat.alt = alt.as_deref();
            }
            Self::Control(control) => return control.serialize(serializer),
        }
        flat.serialize(serializer)
    }
}

/// The flat shape a [`Content`] is written in: `kind`, and the fields it has.
#[derive(Default, Serialize)]
struct ContentOut<'a> {
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    markdown: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    image: Option<&'a Bytes>,
    #[serde(skip_serializing_if = "Option::is_none")]
    columns: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rows: Option<&'a [Vec<Cell>]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hash: Option<&'a ContentHash>,
    #[serde(skip_serializing_if = "Option::is_none")]
    alt: Option<&'a str>,
}

/// The kinds an item can be, as `kind` names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Plain text.
    Text,
    /// Markdown.
    Markdown,
    /// A PNG or JPEG image.
    Image,
    /// A table.
    Table,
    /// A button, a control.
    Button,
    /// A toggle, a control.
    Toggle,
    /// A choice, a control.
    Choice,
    /// A slider, a control.
    Slider,
    /// A number, a control.
    Number,
    /// A text field, a control.
    Field,
}

impl Kind {
    /// Every kind, in the order of [`Content::KINDS`].
    pub const ALL: [Self; 10] = [
        Self::Text,
        Self::Markdown,
        Self::Image,
        Self::Table,
        Self::Button,
        Self::Toggle,
        Self::Choice,
        Self::Slider,
        Self::Number,
        Self::Field,
    ];

    /// The kind's name, as `kind` carries it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Markdown => "markdown",
            Self::Image => "image",
            Self::Table => "table",
            Self::Button => "button",
            Self::Toggle => "toggle",
            Self::Choice => "choice",
            Self::Slider => "slider",
            Self::Number => "number",
            Self::Field => "field",
        }
    }

    /// The kind named `name`, if there is one.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// Whether it is a control, which the person operates and the store holds no content of
    /// ([`Control::KINDS`]).
    pub fn is_control(self) -> bool {
        Control::KINDS.contains(&self.name())
    }
}

impl Content {
    /// Every kind's name, as `kind` carries it: the four kinds of content, then the controls ([`Control::KINDS`]).
    pub const KINDS: [&'static str; 10] = [
        "text", "markdown", "image", "table", "button", "toggle", "choice", "slider", "number",
        "field",
    ];

    /// The kind's name, as `kind` carries it.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Text { .. } => "text",
            Self::Markdown { .. } => "markdown",
            Self::Image { .. } => "image",
            Self::Table { .. } => "table",
            Self::Stored { kind, .. } => kind.name(),
            Self::Control(control) => control.kind(),
        }
    }

    /// Whether the canvas can show this: no content past [`MAX_CONTENT_BYTES`], an image in a format it reads, a
    /// table whose rows and columns agree and that keeps to [`MAX_TABLE_COLUMNS`] and [`MAX_TABLE_CELLS`], a control
    /// as [`Control::check`] checks it. A content named by its hash is checked by the canvas, from its store, when an
    /// item names it.
    pub fn check(&self) -> Result<(), Failure> {
        match self {
            Self::Stored { .. } => Ok(()),
            Self::Control(control) => control.check(),
            _ => self.stored().map(drop),
        }
    }

    /// The content as the canvas keeps it, once [checked](Content::check): the bytes a held item's `hash` names
    /// and its `size` counts. A text's or a Markdown source's UTF-8, an image's file, and a table as the JSON object
    /// of its `columns` and `rows` ([`StoredTable`]). A content named by its hash carries no bytes: the store holds
    /// them, and asking for them here is a bug; and so is asking for a control's, which has none.
    pub fn stored(&self) -> Result<Cow<'_, [u8]>, Failure> {
        let stored = match self {
            Self::Text { text } => Cow::Borrowed(text.as_bytes()),
            Self::Markdown { markdown } => Cow::Borrowed(markdown.as_bytes()),
            Self::Image { image, .. } => {
                if ImageFormat::sniff(image.as_slice()).is_none() {
                    return Err(Failure::new(
                        Code::BadContent,
                        "the image is neither a PNG nor a JPEG",
                        "convert it to PNG or JPEG first",
                    ));
                }
                Cow::Borrowed(image.as_slice())
            }
            Self::Table { columns, rows } => {
                check_table(columns, rows)?;
                Cow::Owned(
                    serde_json::to_vec(&StoredTable { columns, rows }).map_err(|error| {
                        Failure::new(
                            Code::Internal,
                            format!("the table could not be written as JSON: {error}"),
                            "this is a bug in the canvas: report it with the table",
                        )
                    })?,
                )
            }
            Self::Stored { hash, .. } => {
                return Err(Failure::new(
                    Code::Internal,
                    format!(
                        "the content `{hash}` is named by its hash, and its bytes are in the canvas's store"
                    ),
                    "this is a bug: report it with the call",
                ));
            }
            Self::Control(control) => {
                return Err(Failure::new(
                    Code::Internal,
                    format!(
                        "a {} is a control, which the board holds as it is put, and has no content for the store",
                        control.kind()
                    ),
                    "this is a bug: report it with the call",
                ));
            }
        };
        if stored.len() > MAX_CONTENT_BYTES {
            return Err(Failure::new(
                Code::TooLarge,
                format!(
                    "the {} holds {} bytes, past the cap of {MAX_CONTENT_BYTES}",
                    self.kind(),
                    stored.len()
                ),
                "show less at once: scale an image down, or split a text or a table over several items",
            ));
        }
        Ok(stored)
    }
}

/// A table as the canvas keeps it, and reads it back: `{"columns": [...], "rows": [[...], ...]}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredTable<C = Vec<String>, R = Vec<Vec<Cell>>> {
    /// The columns' names, left to right.
    pub columns: C,
    /// The rows, top to bottom, each with one cell per column.
    pub rows: R,
}

/// Whether a table's rows and columns agree, and the table keeps to its caps.
fn check_table(columns: &[String], rows: &[Vec<Cell>]) -> Result<(), Failure> {
    let hint = "give the table at least one column, and every row one cell per column; an empty cell is null";
    if columns.is_empty() {
        return Err(Failure::new(
            Code::BadContent,
            "the table has no columns",
            hint,
        ));
    }
    if let Some((index, row)) = rows
        .iter()
        .enumerate()
        .find(|(_, row)| row.len() != columns.len())
    {
        return Err(Failure::new(
            Code::BadContent,
            format!(
                "row {} has {} cells and the table {} columns",
                index + 1,
                row.len(),
                columns.len()
            ),
            hint,
        ));
    }
    let cells = rows.len().saturating_mul(columns.len() + 1);
    if columns.len() > MAX_TABLE_COLUMNS || cells > MAX_TABLE_CELLS {
        return Err(table_too_large());
    }
    Ok(())
}

fn table_too_large() -> Failure {
    Failure::new(
        Code::TooLarge,
        format!(
            "a table holds at most {MAX_TABLE_COLUMNS} columns and {MAX_TABLE_CELLS} cells, each row counting as one \
             cell more"
        ),
        "show the part that matters, or split the table over several items",
    )
}

/// The failure for the tables of one call that hold more cells together than one table may ([`SharedCells`]).
fn tables_too_large() -> Failure {
    Failure::new(
        Code::TooLarge,
        format!(
            "the tables one call carries hold at most {MAX_TABLE_CELLS} cells together, each row counting as one \
             cell more"
        ),
        "name a large table by its hash: keep it with `content_put` first, as `canvas board apply` does with a \
         table it reads from a file",
    )
}

thread_local! {
    /// The cells the tables read on this thread may still hold together, while a [`SharedCells`] lives; none
    /// otherwise, when each table has [`MAX_TABLE_CELLS`] of its own.
    static SHARED_CELLS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// While it lives, the tables read on this thread take their cells from one budget of [`MAX_TABLE_CELLS`], so that
/// the tables of one call hold no more together than one table may: the canvas reads a `board_apply` or a
/// `board_patch` so, which may carry many, and a client reads a document or a patch so before it sends one. A table read past what is left is refused as
/// one past its caps is ([`table_cap_failure`]). It belongs to the thread it began on.
pub struct SharedCells {
    /// What was left when it began, given back when it ends.
    before: Option<usize>,
    /// Not sent to another thread, whose budget it is not.
    _here: std::marker::PhantomData<*const ()>,
}

impl SharedCells {
    /// Begins one budget for the tables read on this thread from now on.
    pub fn begin() -> Self {
        Self {
            before: SHARED_CELLS.replace(Some(MAX_TABLE_CELLS)),
            _here: std::marker::PhantomData,
        }
    }
}

impl Drop for SharedCells {
    fn drop(&mut self) {
        SHARED_CELLS.set(self.before);
    }
}

/// A table as the canvas's store keeps it, the JSON object of its `columns` and `rows` ([`StoredTable`]), read with
/// its columns and cells counted as they are read, and checked as a put of the table is. A content named by its hash
/// as a table is read so, as nothing but its hash says what the bytes are.
pub fn read_table(bytes: &[u8]) -> Result<StoredTable, Failure> {
    let read: CappedTable = serde_json::from_slice(bytes).map_err(|error| {
        table_cap_failure(&error).unwrap_or_else(|| {
            Failure::new(
                Code::BadContent,
                format!("the content is not a table as the canvas keeps one: {error}"),
                "a table in the store is the JSON object of its columns and rows, which `canvas content put --kind \
                 table` writes from CSV or JSON",
            )
        })
    })?;
    let (columns, rows) = (
        read.columns.unwrap_or_default(),
        read.rows.unwrap_or_default(),
    );
    check_table(&columns, &rows)?;
    Ok(StoredTable { columns, rows })
}

/// A stored table as [`read_table`] reads it: both fields must be there, each counted against the caps.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CappedTable {
    #[serde(deserialize_with = "capped_columns")]
    columns: Option<Vec<String>>,
    #[serde(deserialize_with = "capped_rows")]
    rows: Option<Vec<Vec<Cell>>>,
}

/// The failure for a read that stopped where a table passed its caps, when `error` is that; `None` for any other
/// fault, which is one of shape. The caps are the one fault reading finds that is not a shape, and they keep the
/// code [`Code::TooLarge`] that [`Content::check`] gives them, wherever an item is read: in a call, or in a
/// document a client reads.
pub fn table_cap_failure(error: &serde_json::Error) -> Option<Failure> {
    let message = error.to_string();
    [table_too_large(), tables_too_large()]
        .into_iter()
        .find(|failure| message.starts_with(&failure.message))
        .map(|failure| Failure { message, ..failure })
}

/// The flat shape [`Content`] is read through: the kind, and every kind's fields, of which the kind's own must be
/// there and no other: its content, or `hash` in its place; or a control's fields.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ContentWire {
    kind: Kind,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    markdown: Option<String>,
    #[serde(default)]
    image: Option<Bytes>,
    #[serde(default)]
    alt: Option<String>,
    #[serde(default, deserialize_with = "capped_columns")]
    columns: Option<Vec<String>>,
    #[serde(default, deserialize_with = "capped_rows")]
    rows: Option<Vec<Vec<Cell>>>,
    #[serde(default)]
    hash: Option<ContentHash>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    value: Option<Id>,
    #[serde(default)]
    options: Option<Vec<ChoiceOption>>,
    #[serde(default)]
    style: Option<ChoiceStyle>,
    #[serde(default)]
    min: Option<f64>,
    #[serde(default)]
    max: Option<f64>,
    #[serde(default)]
    step: Option<f64>,
    #[serde(default)]
    lines: Option<u32>,
    #[serde(default)]
    placeholder: Option<String>,
}

impl TryFrom<ContentWire> for Content {
    type Error = String;

    fn try_from(wire: ContentWire) -> Result<Self, Self::Error> {
        let name = wire.kind.name();
        let present = [
            ("text", wire.text.is_some()),
            ("markdown", wire.markdown.is_some()),
            ("image", wire.image.is_some()),
            ("columns", wire.columns.is_some()),
            ("rows", wire.rows.is_some()),
            ("hash", wire.hash.is_some()),
            ("alt", wire.alt.is_some()),
            ("label", wire.label.is_some()),
            ("value", wire.value.is_some()),
            ("options", wire.options.is_some()),
            ("style", wire.style.is_some()),
            ("min", wire.min.is_some()),
            ("max", wire.max.is_some()),
            ("step", wire.step.is_some()),
            ("lines", wire.lines.is_some()),
            ("placeholder", wire.placeholder.is_some()),
        ];
        // The kind's own fields, those that carry its content first, in the order `describe` lists them. A control
        // carries no content: its fields are all its own.
        let (carry, own): (&[&str], &[&str]) = match wire.kind {
            Kind::Text => (&["text"], &["text", "hash"]),
            Kind::Markdown => (&["markdown"], &["markdown", "hash"]),
            Kind::Image => (&["image"], &["image", "hash", "alt"]),
            Kind::Table => (&["columns", "rows"], &["columns", "rows", "hash"]),
            Kind::Button | Kind::Toggle => (&[], &["label", "value"]),
            Kind::Choice => (&[], &["label", "value", "options", "style"]),
            Kind::Slider | Kind::Number => (&[], &["label", "value", "min", "max", "step"]),
            Kind::Field => (&[], &["label", "value", "lines", "placeholder"]),
        };
        if let Some((field, _)) = present
            .iter()
            .find(|(field, here)| *here && !own.contains(field))
        {
            return Err(format!(
                "a {name} item has no `{field}`; its fields are {}",
                own.join(", ")
            ));
        }
        if wire.kind.is_control() {
            return control(wire).map(Self::Control);
        }
        let carried = carry
            .iter()
            .any(|field| present.iter().any(|(given, here)| given == field && *here));
        let carries = carry
            .iter()
            .map(|field| format!("`{field}`"))
            .collect::<Vec<_>>()
            .join(" and ");
        if let Some(hash) = wire.hash {
            if carried {
                let place = if carry.len() == 1 { "its" } else { "their" };
                return Err(format!(
                    "a {name} item gives {carries}, or `hash` in {place} place, not both"
                ));
            }
            return Ok(Self::Stored {
                kind: wire.kind,
                hash,
                alt: wire.alt,
            });
        }
        if !carried {
            return Err(format!(
                "a {name} item needs {carries}, or `hash` for a content the canvas's store holds"
            ));
        }
        let missing = |field: &str| format!("a {name} item needs `{field}`");
        Ok(match wire.kind {
            Kind::Text => Self::Text {
                text: wire.text.ok_or_else(|| missing("text"))?,
            },
            Kind::Markdown => Self::Markdown {
                markdown: wire.markdown.ok_or_else(|| missing("markdown"))?,
            },
            Kind::Image => Self::Image {
                image: wire.image.ok_or_else(|| missing("image"))?,
                alt: wire.alt,
            },
            Kind::Table => Self::Table {
                columns: wire.columns.ok_or_else(|| missing("columns"))?,
                rows: wire.rows.ok_or_else(|| missing("rows"))?,
            },
            // Read above, as a control.
            Kind::Button
            | Kind::Toggle
            | Kind::Choice
            | Kind::Slider
            | Kind::Number
            | Kind::Field => {
                return Err(format!("a {name} item is a control, and has no content"));
            }
        })
    }
}

/// A control read from the flat shape, its own fields checked already: each it needs must be there.
fn control(wire: ContentWire) -> Result<Control, String> {
    let name = wire.kind.name();
    let missing = |field: &str| format!("a {name} item needs `{field}`");
    let label = wire.label;
    if wire.kind == Kind::Button && label.is_none() {
        return Err(missing("label"));
    }
    let value = wire.value.ok_or_else(|| missing("value"))?;
    Ok(match wire.kind {
        Kind::Button => Control::Button(Button {
            label: label.unwrap_or_default(),
            value,
        }),
        Kind::Toggle => Control::Toggle(Toggle { label, value }),
        Kind::Choice => Control::Choice(crate::control::Choice {
            label,
            value,
            options: wire.options.ok_or_else(|| missing("options"))?,
            style: wire.style,
        }),
        Kind::Slider => Control::Slider(Slider {
            label,
            value,
            min: wire.min.ok_or_else(|| missing("min"))?,
            max: wire.max.ok_or_else(|| missing("max"))?,
            step: wire.step,
        }),
        Kind::Number => Control::Number(Number {
            label,
            value,
            min: wire.min,
            max: wire.max,
            step: wire.step,
        }),
        Kind::Field => Control::Field(Field {
            label,
            value,
            lines: wire.lines,
            placeholder: wire.placeholder,
        }),
        Kind::Text | Kind::Markdown | Kind::Image | Kind::Table => {
            return Err(format!("a {name} item is no control"));
        }
    })
}

/// A table's columns, read with their count capped.
fn capped_columns<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<String>>, D::Error> {
    struct Columns;

    impl<'de> Visitor<'de> for Columns {
        type Value = Vec<String>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a list of column names")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<String>, A::Error> {
            let mut columns = Vec::new();
            while let Some(column) = seq.next_element::<String>()? {
                if columns.len() == MAX_TABLE_COLUMNS {
                    return Err(de::Error::custom(table_too_large().message));
                }
                columns.push(column);
            }
            Ok(columns)
        }
    }

    deserializer.deserialize_seq(Columns).map(Some)
}

/// A table's rows, read with their cells counted against [`MAX_TABLE_CELLS`], each row as one cell more, and while a
/// [`SharedCells`] lives, against what the tables read before it left of their budget.
fn capped_rows<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<Vec<Cell>>>, D::Error> {
    struct Rows;

    impl<'de> Visitor<'de> for Rows {
        type Value = Vec<Vec<Cell>>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a list of rows, each a list of cells")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<Vec<Cell>>, A::Error> {
            let shared = SHARED_CELLS.get();
            let start = shared.map_or(MAX_TABLE_CELLS, |left| left.min(MAX_TABLE_CELLS));
            // Where what the tables before left binds tighter than a table's own cap, running out is theirs.
            let past = if start < MAX_TABLE_CELLS {
                tables_too_large
            } else {
                table_too_large
            };
            let mut budget = start;
            let mut rows = Vec::new();
            while let Some(row) = seq.next_element_seed(Row {
                budget: &mut budget,
                past,
            })? {
                rows.push(row);
            }
            if let Some(left) = shared {
                SHARED_CELLS.set(Some(left - (start - budget)));
            }
            Ok(rows)
        }
    }

    /// One row, taking one unit of the table's budget for itself and one for each cell, as they are read, and
    /// failing with `past` where the budget runs out.
    struct Row<'b> {
        budget: &'b mut usize,
        past: fn() -> Failure,
    }

    fn spend<E: de::Error>(budget: &mut usize, past: fn() -> Failure) -> Result<(), E> {
        *budget = budget
            .checked_sub(1)
            .ok_or_else(|| E::custom(past().message))?;
        Ok(())
    }

    impl<'de> DeserializeSeed<'de> for Row<'_> {
        type Value = Vec<Cell>;

        fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Vec<Cell>, D::Error> {
            deserializer.deserialize_seq(self)
        }
    }

    impl<'de> Visitor<'de> for Row<'_> {
        type Value = Vec<Cell>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a row: a list of cells")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<Cell>, A::Error> {
            spend(self.budget, self.past)?;
            let mut row = Vec::new();
            while let Some(cell) = seq.next_element::<Cell>()? {
                spend(self.budget, self.past)?;
                row.push(cell);
            }
            Ok(row)
        }
    }

    deserializer.deserialize_seq(Rows).map(Some)
}

/// One cell of a table: empty, a truth value, a number or text. On the wire it is plain JSON: `null`, `true`,
/// `3.5`, `"text"`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Cell {
    /// Nothing: `null`.
    Empty,
    /// `true` or `false`.
    Bool(bool),
    /// A number. A whole number that fits in 64 bits is kept exactly; any other number is kept as the nearest
    /// 64-bit floating-point value, so `1.50` reads back as `1.5`.
    Number(serde_json::Number),
    /// Text.
    Text(String),
}

/// Read by what the value is, with no copy first, as a table may hold many cells.
impl<'de> Deserialize<'de> for Cell {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct CellVisitor;

        impl Visitor<'_> for CellVisitor {
            type Value = Cell;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a cell: null, true or false, a number, or a string")
            }

            fn visit_unit<E: de::Error>(self) -> Result<Cell, E> {
                Ok(Cell::Empty)
            }

            fn visit_none<E: de::Error>(self) -> Result<Cell, E> {
                Ok(Cell::Empty)
            }

            fn visit_bool<E: de::Error>(self, value: bool) -> Result<Cell, E> {
                Ok(Cell::Bool(value))
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Cell, E> {
                Ok(Cell::Number(value.into()))
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Cell, E> {
                Ok(Cell::Number(value.into()))
            }

            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Cell, E> {
                serde_json::Number::from_f64(value)
                    .map(Cell::Number)
                    .ok_or_else(|| E::custom("a cell's number is finite"))
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Cell, E> {
                Ok(Cell::Text(value.to_owned()))
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Cell, E> {
                Ok(Cell::Text(value))
            }
        }

        deserializer.deserialize_any(CellVisitor)
    }
}

/// The image formats the canvas reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageFormat {
    /// PNG.
    Png,
    /// JPEG.
    Jpeg,
}

impl ImageFormat {
    /// The format a file's first bytes announce, if it is one the canvas reads.
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            Some(Self::Jpeg)
        } else {
            None
        }
    }
}

/// An item as a board holds it: what `board_get` answers. It describes its content rather than carrying it, so
/// that a board's answer stays short however much the board shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeldItem {
    /// The item's id on its board.
    pub id: Id,
    /// The heading shown above the item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The line shown below the item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    /// What the item shows, described.
    pub content: HeldContent,
}

/// What a held item shows, by its `kind`: the canvas's copy of the content, named by a hash of it, with its size,
/// and what else describes it; or a control, as it was put.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum HeldContent {
    /// Plain text.
    Text {
        /// The name of the canvas's copy: a hash of the text.
        hash: String,
        /// The text's length in bytes.
        size: u64,
    },
    /// Markdown.
    Markdown {
        /// The name of the canvas's copy: a hash of the source.
        hash: String,
        /// The source's length in bytes.
        size: u64,
    },
    /// An image.
    Image {
        /// The name of the canvas's copy: a hash of the file.
        hash: String,
        /// The file's format.
        format: ImageFormat,
        /// The file's length in bytes.
        size: u64,
        /// The image's width in pixels.
        width: u32,
        /// The image's height in pixels.
        height: u32,
        /// The words that stand in for the image.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alt: Option<String>,
    },
    /// A table.
    Table {
        /// The name of the canvas's copy: a hash of the table.
        hash: String,
        /// The table's length in bytes, written as JSON.
        size: u64,
        /// The columns' names, left to right.
        columns: Vec<String>,
        /// How many rows it has.
        rows: u64,
    },
    /// A control, held as it was put, its `kind` its own: read when the content is of none of the kinds above.
    #[serde(untagged)]
    Control(Control),
}

impl HeldContent {
    /// The kind's name, as `kind` carries it.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Text { .. } => "text",
            Self::Markdown { .. } => "markdown",
            Self::Image { .. } => "image",
            Self::Table { .. } => "table",
            Self::Control(control) => control.kind(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

    fn id(name: &str) -> Id {
        Id::new(name).unwrap()
    }

    fn round_trip(item: &Item, wire: serde_json::Value) {
        assert_eq!(serde_json::to_value(item).unwrap(), wire);
        assert_eq!(&serde_json::from_value::<Item>(wire.clone()).unwrap(), item);
        // From text as well as from a value: the flat shape reads either way.
        assert_eq!(
            &serde_json::from_str::<Item>(&wire.to_string()).unwrap(),
            item
        );
    }

    #[test]
    fn every_kind_is_one_tagged_object_and_reads_back_the_same() {
        round_trip(
            &Item {
                id: id("intro"),
                title: None,
                caption: None,
                content: Content::Text {
                    text: "Two ways to go.".into(),
                },
            },
            json!({ "id": "intro", "content": { "kind": "text", "text": "Two ways to go." } }),
        );
        round_trip(
            &Item {
                id: id("notes"),
                title: Some("Notes".into()),
                caption: None,
                content: Content::Markdown {
                    markdown: "# A\n\n- b".into(),
                },
            },
            json!({ "id": "notes", "title": "Notes", "content": { "kind": "markdown", "markdown": "# A\n\n- b" } }),
        );
        round_trip(
            &Item {
                id: id("before"),
                title: None,
                caption: Some("Before the change".into()),
                content: Content::Image {
                    image: Bytes(PNG.to_vec()),
                    alt: Some("the old hair".into()),
                },
            },
            json!({
                "id": "before",
                "caption": "Before the change",
                "content": { "kind": "image", "image": "iVBORw0KGgoAAAANSUhEUg==", "alt": "the old hair" }
            }),
        );
        round_trip(
            &Item {
                id: id("times"),
                title: None,
                caption: None,
                content: Content::Table {
                    columns: vec!["build".into(), "seconds".into(), "ok".into(), "note".into()],
                    rows: vec![vec![
                        Cell::Text("0.26.1".into()),
                        Cell::Number(serde_json::Number::from_f64(0.42).unwrap()),
                        Cell::Bool(true),
                        Cell::Empty,
                    ]],
                },
            },
            json!({
                "id": "times",
                "content": {
                    "kind": "table",
                    "columns": ["build", "seconds", "ok", "note"],
                    "rows": [["0.26.1", 0.42, true, null]]
                }
            }),
        );
    }

    #[test]
    fn the_kind_may_come_after_its_fields() {
        let content: Content = serde_json::from_str(r#"{"text": "x", "kind": "text"}"#).unwrap();
        assert_eq!(content, Content::Text { text: "x".into() });
    }

    #[test]
    fn a_content_the_store_holds_is_named_by_its_hash_in_place_of_its_own_field() {
        let hash = ContentHash::of(b"the plan");
        for (content, wire) in [
            (
                Content::Stored {
                    kind: Kind::Text,
                    hash: hash.clone(),
                    alt: None,
                },
                json!({ "kind": "text", "hash": hash }),
            ),
            (
                Content::Stored {
                    kind: Kind::Image,
                    hash: hash.clone(),
                    alt: Some("a red patch".into()),
                },
                json!({ "kind": "image", "hash": hash, "alt": "a red patch" }),
            ),
            (
                Content::Stored {
                    kind: Kind::Table,
                    hash: hash.clone(),
                    alt: None,
                },
                json!({ "kind": "table", "hash": hash }),
            ),
        ] {
            assert_eq!(serde_json::to_value(&content).unwrap(), wire);
            assert_eq!(
                serde_json::from_value::<Content>(wire.clone()).unwrap(),
                content
            );
            assert_eq!(
                serde_json::from_str::<Content>(&wire.to_string()).unwrap(),
                content
            );
            assert!(
                content.check().is_ok(),
                "the canvas checks it from its store"
            );
            assert_eq!(content.stored().unwrap_err().code, Code::Internal);
        }
        let stored_alt = Item {
            id: id("figure"),
            title: None,
            caption: None,
            content: Content::Stored {
                kind: Kind::Image,
                hash: hash.clone(),
                alt: Some("a".repeat(MAX_LABEL_BYTES + 1)),
            },
        };
        assert_eq!(stored_alt.check_labels().unwrap_err().code, Code::TooLarge);
    }

    #[test]
    fn a_hash_beside_the_content_it_stands_for_or_a_hash_that_is_none_is_refused() {
        let hash = ContentHash::of(b"x").to_string();
        for (wrong, reason) in [
            (
                json!({"kind": "text", "text": "x", "hash": hash}),
                "`text`, or `hash` in its place, not both",
            ),
            (
                json!({"kind": "image", "image": "iVBORw0KGgo=", "hash": hash}),
                "not both",
            ),
            (
                json!({"kind": "table", "columns": ["a"], "hash": hash}),
                "`columns` and `rows`, or `hash` in their place",
            ),
            (
                json!({"kind": "table", "rows": [], "hash": hash}),
                "not both",
            ),
            (json!({"kind": "text", "hash": "5e1f"}), "32 lowercase"),
            (
                json!({"kind": "text", "hash": hash, "alt": "y"}),
                "no `alt`",
            ),
            (json!({"kind": "markdown"}), "needs `markdown`, or `hash`"),
            (
                json!({"kind": "table"}),
                "needs `columns` and `rows`, or `hash`",
            ),
        ] {
            let error = serde_json::from_value::<Content>(wrong.clone()).unwrap_err();
            assert!(error.to_string().contains(reason), "{wrong}: {error}");
        }
    }

    #[test]
    fn a_stored_table_reads_with_its_caps_and_checks_and_anything_else_does_not() {
        let table = Content::Table {
            columns: vec!["build".into()],
            rows: vec![vec![Cell::Text("0.26.2".into())], vec![Cell::Empty]],
        };
        let kept = table.stored().unwrap();

        let read = read_table(&kept).unwrap();

        let Content::Table { columns, rows } = table else {
            unreachable!()
        };
        assert_eq!(read, StoredTable { columns, rows });
        for (bytes, code, reason) in [
            (
                &b"build,seconds\n0.26.2,41\n"[..],
                Code::BadContent,
                "not a table",
            ),
            (
                &br#"{"columns": ["a", "b"], "rows": [[1]]}"#[..],
                Code::BadContent,
                "row 1 has 1 cells",
            ),
            (
                &br#"{"columns": [], "rows": []}"#[..],
                Code::BadContent,
                "no columns",
            ),
            (&br#"{"columns": ["a"]}"#[..], Code::BadContent, "rows"),
            (
                &br#"{"columns": ["a"], "rows": [], "colour": 1}"#[..],
                Code::BadContent,
                "colour",
            ),
        ] {
            let failure = read_table(bytes).unwrap_err();
            assert_eq!(failure.code, code, "{}", failure.message);
            assert!(failure.message.contains(reason), "{}", failure.message);
        }
        let empty_rows = format!(
            r#"{{"columns": ["n"], "rows": [{}]}}"#,
            vec!["[]"; MAX_TABLE_CELLS + 1].join(",")
        );
        assert_eq!(
            read_table(empty_rows.as_bytes()).unwrap_err().code,
            Code::TooLarge
        );
    }

    #[test]
    fn every_kind_is_named_as_content_names_it() {
        let names: Vec<&str> = Kind::ALL.iter().map(|kind| kind.name()).collect();
        assert_eq!(names, Content::KINDS);
        for kind in Kind::ALL {
            assert_eq!(Kind::named(kind.name()), Some(kind));
            assert_eq!(serde_json::to_value(kind).unwrap(), kind.name());
        }
        assert_eq!(Kind::named("video"), None);
    }

    #[test]
    fn whole_numbers_within_64_bits_are_exact_and_others_become_floats() {
        for (written, read_back) in [
            ("12345678901234567890", "12345678901234567890"),
            ("-9223372036854775808", "-9223372036854775808"),
            ("1.50", "1.5"),
            ("1e3", "1000.0"),
            ("123456789012345678901234567890", "1.2345678901234568e+29"),
        ] {
            let cell: Cell = serde_json::from_str(written).unwrap();
            assert_eq!(
                serde_json::to_string(&cell).unwrap(),
                read_back,
                "{written}"
            );
        }
    }

    /// Written as strings, since the order of the keys decides which of two faults is named first: a field no kind
    /// has is refused where it stands, before a kind that comes after it is read.
    #[test]
    fn an_unknown_kind_a_field_of_another_kind_or_a_missing_field_is_refused_with_the_reason() {
        for (wrong, reason) in [
            (
                r#"{"id": "a", "content": {"kind": "video", "file": "x"}}"#,
                "video",
            ),
            (
                r#"{"id": "a", "content": {"file": "x", "kind": "video"}}"#,
                "`file`",
            ),
            (
                r#"{"id": "a", "content": {"kind": "text", "text": "x", "colour": "red"}}"#,
                "colour",
            ),
            (
                r#"{"id": "a", "content": {"kind": "text", "text": "x", "alt": "y"}}"#,
                "no `alt`",
            ),
            (
                r#"{"id": "a", "content": {"kind": "table", "columns": ["a"]}}"#,
                "needs `rows`",
            ),
            (r#"{"id": "a", "content": {"text": "x"}}"#, "kind"),
            (
                r#"{"id": "a", "titel": "typo", "content": {"kind": "text", "text": "x"}}"#,
                "titel",
            ),
            (
                r#"{"id": "a/b", "content": {"kind": "text", "text": "x"}}"#,
                "not '/'",
            ),
            (
                r#"{"id": "a", "content": {"kind": "table", "columns": ["a"], "rows": [[[1]]]}}"#,
                "cell",
            ),
        ] {
            let error = serde_json::from_str::<Item>(wrong).unwrap_err();
            assert!(error.to_string().contains(reason), "{wrong}: {error}");
        }
    }

    #[test]
    fn a_table_past_its_caps_stops_reading_where_it_passes_them() {
        let columns: Vec<String> = (0..=MAX_TABLE_COLUMNS).map(|n| format!("c{n}")).collect();
        let wide = json!({ "kind": "table", "columns": columns, "rows": [] });
        let error = serde_json::from_value::<Content>(wide).unwrap_err();
        assert!(error.to_string().contains("at most"), "{error}");

        // Rows of one cell each: two units of the budget a row.
        let fits = "[0],".repeat(MAX_TABLE_CELLS / 2);
        let fits = format!(
            r#"{{"kind": "table", "columns": ["n"], "rows": [{}]}}"#,
            fits.trim_end_matches(',')
        );
        assert!(serde_json::from_str::<Content>(&fits).is_ok());
        let past = "[0],".repeat(MAX_TABLE_CELLS / 2 + 1);
        let past = format!(
            r#"{{"kind": "table", "columns": ["n"], "rows": [{}]}}"#,
            past.trim_end_matches(',')
        );
        let error = serde_json::from_str::<Content>(&past).unwrap_err();
        assert!(error.to_string().contains("cells"), "{error}");

        // Empty rows count too, so a flood of them stops as well.
        let empty = "[],".repeat(MAX_TABLE_CELLS + 1);
        let empty = format!(
            r#"{{"kind": "table", "columns": ["n"], "rows": [{}]}}"#,
            empty.trim_end_matches(',')
        );
        assert!(serde_json::from_str::<Content>(&empty).is_err());
    }

    #[test]
    fn only_png_and_jpeg_are_images_the_canvas_reads() {
        assert_eq!(ImageFormat::sniff(PNG), Some(ImageFormat::Png));
        assert_eq!(
            ImageFormat::sniff(&[0xff, 0xd8, 0xff, 0xe0]),
            Some(ImageFormat::Jpeg)
        );
        for other in [&b"GIF89a"[..], b"<svg", b"", b"\x89PN"] {
            assert_eq!(ImageFormat::sniff(other), None);
        }
        let gif = Content::Image {
            image: Bytes(b"GIF89a".to_vec()),
            alt: None,
        };
        assert_eq!(gif.check().unwrap_err().code, Code::BadContent);
        let png = Content::Image {
            image: Bytes(PNG.to_vec()),
            alt: None,
        };
        assert!(png.check().is_ok());
    }

    #[test]
    fn content_is_kept_as_its_bytes_and_a_table_as_the_json_of_its_columns_and_rows() {
        let text = Content::Text {
            text: "the plan".into(),
        };
        let png = Content::Image {
            image: Bytes(PNG.to_vec()),
            alt: Some("a figure".into()),
        };
        let table = Content::Table {
            columns: vec!["build".into(), "seconds".into()],
            rows: vec![vec![Cell::Text("0.26.2".into()), Cell::Number(41.into())]],
        };

        let kept = table.stored().unwrap();

        assert_eq!(text.stored().unwrap().as_ref(), b"the plan");
        assert_eq!(
            png.stored().unwrap().as_ref(),
            PNG,
            "the file alone, without its alt"
        );
        assert_eq!(
            std::str::from_utf8(&kept).unwrap(),
            r#"{"columns":["build","seconds"],"rows":[["0.26.2",41]]}"#
        );
        let read: StoredTable = serde_json::from_slice(&kept).unwrap();
        let Content::Table { columns, rows } = table else {
            unreachable!()
        };
        assert_eq!(read, StoredTable { columns, rows });
    }

    #[test]
    fn a_table_whose_rows_and_columns_disagree_is_refused_with_the_row() {
        let ragged = Content::Table {
            columns: vec!["a".into(), "b".into()],
            rows: vec![vec![Cell::Empty, Cell::Empty], vec![Cell::Empty]],
        };
        let failure = ragged.check().unwrap_err();
        assert_eq!(failure.code, Code::BadContent);
        assert!(
            failure.message.contains("row 2 has 1 cells"),
            "{}",
            failure.message
        );
        let no_columns = Content::Table {
            columns: vec![],
            rows: vec![],
        };
        assert_eq!(no_columns.check().unwrap_err().code, Code::BadContent);
    }

    #[test]
    fn content_past_the_cap_is_refused_as_too_large_column_names_included() {
        let text = Content::Text {
            text: "x".repeat(MAX_CONTENT_BYTES + 1),
        };
        assert_eq!(text.check().unwrap_err().code, Code::TooLarge);
        assert!(
            Content::Text {
                text: "x".repeat(MAX_CONTENT_BYTES)
            }
            .check()
            .is_ok()
        );
        let long_name = Content::Table {
            columns: vec!["x".repeat(MAX_CONTENT_BYTES)],
            rows: vec![],
        };
        assert_eq!(long_name.check().unwrap_err().code, Code::TooLarge);
    }

    #[test]
    fn a_title_caption_or_alt_past_its_cap_is_refused_and_one_at_the_cap_is_not() {
        let item = |title: usize, caption: usize, alt: usize| Item {
            id: Id::new("figure").unwrap(),
            title: Some("t".repeat(title)),
            caption: Some("c".repeat(caption)),
            content: Content::Image {
                image: Bytes(b"\x89PNG\r\n\x1a\n".to_vec()),
                alt: Some("a".repeat(alt)),
            },
        };
        let most = MAX_LABEL_BYTES;

        let at_the_cap = item(most, most, most).check_labels();
        let refused: Vec<Failure> = [
            item(most + 1, 0, 0),
            item(0, most + 1, 0),
            item(0, 0, most + 1),
        ]
        .iter()
        .map(|item| item.check_labels().unwrap_err())
        .collect();

        assert!(at_the_cap.is_ok());
        for (failure, what) in refused.iter().zip(["title", "caption", "alt"]) {
            assert_eq!(failure.code, Code::TooLarge);
            assert!(
                failure.message.starts_with(&format!("the {what} holds")),
                "{}",
                failure.message
            );
        }
        assert!(
            check_label("title", &"é".repeat(most / 2)).is_ok(),
            "counted in bytes"
        );
        assert!(check_label("title", &"é".repeat(most / 2 + 1)).is_err());
    }

    #[test]
    fn every_kind_is_listed() {
        let samples = [
            Content::Text {
                text: String::new(),
            },
            Content::Markdown {
                markdown: String::new(),
            },
            Content::Image {
                image: Bytes::default(),
                alt: None,
            },
            Content::Table {
                columns: vec![],
                rows: vec![],
            },
        ]
        .into_iter()
        .chain(
            [
                json!({"kind": "button", "label": "Go", "value": "n"}),
                json!({"kind": "toggle", "value": "on"}),
                json!({"kind": "choice", "value": "k", "options": ["A"]}),
                json!({"kind": "slider", "value": "v", "min": 0, "max": 1}),
                json!({"kind": "number", "value": "v"}),
                json!({"kind": "field", "value": "t"}),
            ]
            .map(|wire| serde_json::from_value::<Content>(wire).unwrap()),
        )
        .collect::<Vec<_>>();
        let kinds: Vec<&str> = samples.iter().map(Content::kind).collect();
        assert_eq!(kinds, Content::KINDS);
        for sample in samples {
            assert_eq!(
                serde_json::to_value(&sample).unwrap()["kind"],
                sample.kind()
            );
        }
    }

    #[test]
    fn a_held_item_is_described_rather_than_carried() {
        for (content, wire) in [
            (
                HeldContent::Text {
                    hash: "5e1f".into(),
                    size: 42,
                },
                json!({ "kind": "text", "hash": "5e1f", "size": 42 }),
            ),
            (
                HeldContent::Image {
                    hash: "9f2c".into(),
                    format: ImageFormat::Png,
                    size: 48213,
                    width: 1280,
                    height: 800,
                    alt: None,
                },
                json!({ "kind": "image", "hash": "9f2c", "format": "png", "size": 48213, "width": 1280, "height": 800 }),
            ),
            (
                HeldContent::Table {
                    hash: "77ab".into(),
                    size: 96,
                    columns: vec!["build".into(), "seconds".into()],
                    rows: 2,
                },
                json!({ "kind": "table", "hash": "77ab", "size": 96, "columns": ["build", "seconds"], "rows": 2 }),
            ),
        ] {
            let held = HeldItem {
                id: id("a"),
                title: None,
                caption: None,
                content,
            };
            let wire = json!({ "id": "a", "content": wire });
            assert_eq!(serde_json::to_value(&held).unwrap(), wire);
            assert_eq!(serde_json::from_value::<HeldItem>(wire).unwrap(), held);
        }
    }
}
