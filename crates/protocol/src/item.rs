//! Items: what a board shows, as an agent puts it and as the board holds it.

use std::fmt;

use serde::de::{self, DeserializeSeed, Deserializer, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};

use crate::{Bytes, Code, Failure, Id, MAX_CONTENT_BYTES, MAX_TABLE_CELLS, MAX_TABLE_COLUMNS};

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

/// What an item shows, by its `kind`.
///
/// It is read through a flat shape of every kind's fields, so that serde reads a large table straight into place
/// rather than copying it into a tree first, as it does for an enum whose tag decides its shape. A table's columns
/// and cells are counted as they are read, and reading stops past [`MAX_TABLE_COLUMNS`] or [`MAX_TABLE_CELLS`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", try_from = "ContentWire")]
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
}

impl Content {
    /// Every kind's name, as `kind` carries it.
    pub const KINDS: [&'static str; 4] = ["text", "markdown", "image", "table"];

    /// The kind's name, as `kind` carries it.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Text { .. } => "text",
            Self::Markdown { .. } => "markdown",
            Self::Image { .. } => "image",
            Self::Table { .. } => "table",
        }
    }

    /// Whether the canvas can show this: no content past [`MAX_CONTENT_BYTES`], an image in a format it reads, a
    /// table whose rows and columns agree and that keeps to [`MAX_TABLE_COLUMNS`] and [`MAX_TABLE_CELLS`].
    pub fn check(&self) -> Result<(), Failure> {
        let size = match self {
            Self::Text { text } => text.len(),
            Self::Markdown { markdown } => markdown.len(),
            Self::Image { image, .. } => {
                if ImageFormat::sniff(image.as_slice()).is_none() {
                    return Err(Failure::new(
                        Code::BadContent,
                        "the image is neither a PNG nor a JPEG",
                        "convert it to PNG or JPEG first",
                    ));
                }
                image.len()
            }
            Self::Table { columns, rows } => {
                check_table(columns, rows)?;
                // The whole table as it is written, column names and all.
                serde_json::to_vec(&(columns, rows)).map_or(usize::MAX, |json| json.len())
            }
        };
        if size > MAX_CONTENT_BYTES {
            return Err(Failure::new(
                Code::TooLarge,
                format!(
                    "the {} holds {size} bytes, past the cap of {MAX_CONTENT_BYTES}",
                    self.kind()
                ),
                "show less at once: scale an image down, or split a text or a table over several items",
            ));
        }
        Ok(())
    }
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

/// The failure for a read that stopped where a table passed its caps, when `error` is that; `None` for any other
/// fault, which is one of shape. The caps are the one fault reading finds that is not a shape, and they keep the
/// code [`Code::TooLarge`] that [`Content::check`] gives them.
pub(crate) fn table_cap_failure(error: &serde_json::Error) -> Option<Failure> {
    let failure = table_too_large();
    let message = error.to_string();
    message
        .starts_with(&failure.message)
        .then_some(Failure { message, ..failure })
}

/// The flat shape [`Content`] is read through: the kind, and every kind's fields, of which the kind's own must be
/// there and no other.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ContentWire {
    kind: KindName,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum KindName {
    Text,
    Markdown,
    Image,
    Table,
}

impl TryFrom<ContentWire> for Content {
    type Error = String;

    fn try_from(wire: ContentWire) -> Result<Self, Self::Error> {
        let name = match wire.kind {
            KindName::Text => "text",
            KindName::Markdown => "markdown",
            KindName::Image => "image",
            KindName::Table => "table",
        };
        let present = [
            ("text", wire.text.is_some()),
            ("markdown", wire.markdown.is_some()),
            ("image", wire.image.is_some()),
            ("alt", wire.alt.is_some()),
            ("columns", wire.columns.is_some()),
            ("rows", wire.rows.is_some()),
        ];
        let own: &[&str] = match wire.kind {
            KindName::Text => &["text"],
            KindName::Markdown => &["markdown"],
            KindName::Image => &["image", "alt"],
            KindName::Table => &["columns", "rows"],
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
        let missing = |field: &str| format!("a {name} item needs `{field}`");
        Ok(match wire.kind {
            KindName::Text => Self::Text {
                text: wire.text.ok_or_else(|| missing("text"))?,
            },
            KindName::Markdown => Self::Markdown {
                markdown: wire.markdown.ok_or_else(|| missing("markdown"))?,
            },
            KindName::Image => Self::Image {
                image: wire.image.ok_or_else(|| missing("image"))?,
                alt: wire.alt,
            },
            KindName::Table => Self::Table {
                columns: wire.columns.ok_or_else(|| missing("columns"))?,
                rows: wire.rows.ok_or_else(|| missing("rows"))?,
            },
        })
    }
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

/// A table's rows, read with their cells counted against [`MAX_TABLE_CELLS`], each row as one cell more.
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
            let mut budget = MAX_TABLE_CELLS;
            let mut rows = Vec::new();
            while let Some(row) = seq.next_element_seed(Row {
                budget: &mut budget,
            })? {
                rows.push(row);
            }
            Ok(rows)
        }
    }

    /// One row, taking one unit of the table's budget for itself and one for each cell, as they are read.
    struct Row<'b> {
        budget: &'b mut usize,
    }

    fn spend<E: de::Error>(budget: &mut usize) -> Result<(), E> {
        *budget = budget
            .checked_sub(1)
            .ok_or_else(|| E::custom(table_too_large().message))?;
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
            spend(self.budget)?;
            let mut row = Vec::new();
            while let Some(cell) = seq.next_element::<Cell>()? {
                spend(self.budget)?;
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
/// and what else describes it.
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
        ];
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
