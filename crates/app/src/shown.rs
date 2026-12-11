//! What the window shows of a board's items: their contents, read from the store and made ready to draw by threads
//! of their own ([`Loader`]), so that reading a file, parsing a document or decoding an image never holds up a frame,
//! and kept ready while there is room ([`Shown`]).
//!
//! A content is asked for the first time a board in front shows it. Its item says "loading" until a loader has it
//! ready and wakes the loop; nothing polls in between, so a canvas that waits for a content draws nothing meanwhile.
//! An image takes its place on the board before it is ready, as its item gives its size, and is asked for, and kept
//! as drawn, only while that place is in sight: a long board of images holds those on screen, and as many of the
//! rest as there is room for ([`KEPT_BYTES`]).
//!
//! What an item shows is capped, as a content may be large: the first [`SHOWN_CHARS`] characters of a text or a
//! document, and a table's first rows, up to [`SHOWN_CELLS`] cells of at most [`SHOWN_CELL_CHARS`] characters each.
//! The caps apply as a content is made ready, so that no frame lays out more than they allow. The store keeps the
//! whole content, and the item says how much more there is.
//!
//! A control has no content to make ready: it is drawn at once, with the board's values ([`Controls`]).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use bevy::log::warn;
use bevy::prelude::Resource;
use bevy_egui::egui;
use symbios_canvas_protocol::{Cell, HeldContent, HeldItem, Id, Node, Part, StoredTable};

use crate::control::Waker;
use crate::controls::Controls;
use crate::items;
use crate::markdown::{self, Block};
use crate::store::Store;

/// The longest side of an image as the window keeps it ready, in pixels: one scaled down to it still fills a large
/// board, and the store keeps the file whole.
pub const DISPLAY_SIDE: u32 = 2048;

/// How many characters of a text or of a Markdown document an item shows.
const SHOWN_CHARS: usize = 100_000;

/// How many blocks of a Markdown document an item shows.
const SHOWN_BLOCKS: usize = 2_000;

/// How many cells of a table an item shows, its columns' names among them.
const SHOWN_CELLS: usize = 2_000;

/// How many rows of a table an item shows at most, however few its columns.
const SHOWN_ROWS: usize = 500;

/// How many characters of a cell, or of a column's name, a table shows.
const SHOWN_CELL_CHARS: usize = 200;

/// How many characters of an item's title, of its caption, and of an image's words an item shows.
pub(crate) const SHOWN_LABEL_CHARS: usize = 500;

/// How many bytes of contents the window keeps ready besides those of the board in front, which it always keeps.
const KEPT_BYTES: usize = 512 * 1024 * 1024;

/// How many threads make contents ready: one can decode a large image while another reads the rest.
const LOADERS: usize = 2;

/// How long a content that could not be made ready waits before its board, drawn again, asks for it again: a put of
/// the same content mends a copy the disk spoiled.
const RETRY_AFTER: Duration = Duration::from_secs(10);

/// A content made ready to draw, as a loader hands it over.
pub enum Ready {
    /// A text's first characters, and how many bytes follow them.
    Text {
        shown: String,
        more: usize,
    },
    /// The blocks of a document's first characters, and how many bytes follow them.
    Markdown {
        blocks: Vec<Block>,
        more: usize,
    },
    Image(egui::ColorImage),
    Table(ShownTable),
}

/// A table as an item shows it: its columns' names and its first rows, each cell as its text, cut when long.
pub struct ShownTable {
    columns: Vec<String>,
    rows: Vec<Vec<String>>,
    /// How many rows follow those shown.
    more: usize,
}

impl ShownTable {
    /// As many of the table's first rows as [`SHOWN_CELLS`] and [`SHOWN_ROWS`] allow, and always one.
    fn of(table: &StoredTable) -> Self {
        let width = table.columns.len().max(1);
        let shown = (SHOWN_CELLS.saturating_sub(width) / width).clamp(1, SHOWN_ROWS);
        Self {
            columns: table
                .columns
                .iter()
                .map(|name| cut(name, SHOWN_CELL_CHARS).into_owned())
                .collect(),
            rows: table
                .rows
                .iter()
                .take(shown)
                .map(|row| row.iter().map(cell_text).collect())
                .collect(),
            more: table.rows.len().saturating_sub(shown),
        }
    }

    fn bytes(&self) -> usize {
        let text = |text: &String| size_of::<String>() + text.len();
        self.columns.iter().map(text).sum::<usize>()
            + self.rows.iter().flatten().map(text).sum::<usize>()
    }
}

/// A cell as a table shows it.
fn cell_text(cell: &Cell) -> String {
    match cell {
        Cell::Empty => String::new(),
        Cell::Bool(value) => value.to_string(),
        Cell::Number(number) => number.to_string(),
        Cell::Text(text) => cut(text, SHOWN_CELL_CHARS).into_owned(),
    }
}

/// `text` cut after `most` characters, with "…" to say so.
pub fn cut(text: &str, most: usize) -> Cow<'_, str> {
    match text.char_indices().nth(most) {
        Some((end, _)) => Cow::Owned(format!("{}…", &text[..end])),
        None => Cow::Borrowed(text),
    }
}

/// What the window has of a content.
enum Entry {
    /// Asked for, and on its way.
    Loading,
    Text {
        shown: String,
        more: usize,
    },
    Markdown {
        blocks: Vec<Block>,
        more: usize,
    },
    Image(egui::TextureHandle),
    Table(ShownTable),
    /// It could not be made ready: why, and when that was.
    Failed {
        why: String,
        at: Instant,
    },
}

impl Entry {
    /// About how many bytes it holds.
    fn bytes(&self) -> usize {
        match self {
            Self::Loading => 0,
            Self::Text { shown, .. } => shown.len(),
            Self::Markdown { blocks, .. } => blocks.iter().map(Block::bytes).sum(),
            Self::Image(texture) => texture.size()[0] * texture.size()[1] * 4,
            Self::Table(table) => table.bytes(),
            Self::Failed { why, .. } => why.len(),
        }
    }
}

/// What a content is, which says how to make it ready. One file may be two kinds, as a text and a document of the
/// same bytes share a hash, and is kept ready as each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Text,
    Markdown,
    Image,
    Table,
}

impl Kind {
    /// The hash and the kind of a content to make ready; none for a control, which has none.
    fn of(content: &HeldContent) -> Option<(&str, Self)> {
        Some(match content {
            HeldContent::Text { hash, .. } => (hash, Self::Text),
            HeldContent::Markdown { hash, .. } => (hash, Self::Markdown),
            HeldContent::Image { hash, .. } => (hash, Self::Image),
            HeldContent::Table { hash, .. } => (hash, Self::Table),
            HeldContent::Control(_) => return None,
        })
    }
}

/// A content as the window keeps it: its hash and its kind.
type Key = (String, Kind);

/// The loaders: threads that read contents from the store and make them ready to draw, and wake the app's loop as
/// each is ready.
#[derive(Resource)]
pub struct Loader {
    asks: mpsc::Sender<Key>,
    ready: Mutex<mpsc::Receiver<(Key, Result<Ready, String>)>>,
}

impl Loader {
    /// Starts the loaders' threads, which read from `store` and wake the loop with `waker`.
    pub fn start(store: Store, waker: Waker) -> Result<Self, String> {
        let (asks, asked) = mpsc::channel::<Key>();
        let asked = Arc::new(Mutex::new(asked));
        let (done, ready) = mpsc::channel();
        for number in 0..LOADERS {
            let (asked, done, store, waker) = (
                Arc::clone(&asked),
                done.clone(),
                store.clone(),
                waker.clone(),
            );
            thread::Builder::new()
                .name(format!("canvas-loader-{number}"))
                .spawn(move || {
                    loop {
                        // The lock is held while waiting for an ask, and let go before the content is made ready.
                        let next = asked.lock().unwrap_or_else(PoisonError::into_inner).recv();
                        let Ok((hash, kind)) = next else {
                            return;
                        };
                        let made = make_ready(&store, &hash, kind);
                        if done.send(((hash, kind), made)).is_err() {
                            return;
                        }
                        waker.wake();
                    }
                })
                .map_err(|error| format!("starting the loaders' threads: {error}"))?;
        }
        Ok(Self {
            asks,
            ready: Mutex::new(ready),
        })
    }

    /// Asks for a content.
    fn ask(&self, hash: &str, kind: Kind) {
        // INTENTIONAL: loaders that have stopped leave the item saying "loading"; the log says why.
        let _ = self.asks.send((hash.to_owned(), kind));
    }
}

/// Reads a content from the store and makes it ready to draw, within the caps of what an item shows.
pub fn make_ready(store: &Store, hash: &str, kind: Kind) -> Result<Ready, String> {
    let bytes = store
        .get(hash)
        .map_err(|error| format!("the canvas's copy could not be read: {error}"))?;
    let text = |bytes: Vec<u8>| {
        String::from_utf8(bytes).map_err(|error| format!("the canvas's copy is not UTF-8: {error}"))
    };
    Ok(match kind {
        Kind::Text => {
            let (shown, more) = first_chars(text(bytes)?, SHOWN_CHARS);
            Ready::Text { shown, more }
        }
        Kind::Markdown => {
            let (source, more) = first_chars(text(bytes)?, SHOWN_CHARS);
            Ready::Markdown {
                blocks: markdown::parse(&source),
                more,
            }
        }
        Kind::Image => {
            let (_, image) = items::decode(&bytes).map_err(|failure| failure.message)?;
            let image = if image.width().max(image.height()) > DISPLAY_SIDE {
                image.thumbnail(DISPLAY_SIDE, DISPLAY_SIDE)
            } else {
                image
            };
            let size = [image.width() as usize, image.height() as usize];
            Ready::Image(egui::ColorImage::from_rgba_unmultiplied(
                size,
                image.into_rgba8().as_raw(),
            ))
        }
        Kind::Table => {
            let table: StoredTable = serde_json::from_slice(&bytes)
                .map_err(|error| format!("the canvas's copy is not a table: {error}"))?;
            Ready::Table(ShownTable::of(&table))
        }
    })
}

/// The first `most` characters of `text`, and how many bytes follow them.
fn first_chars(mut text: String, most: usize) -> (String, usize) {
    let Some((end, _)) = text.char_indices().nth(most) else {
        return (text, 0);
    };
    let more = text.len() - end;
    text.truncate(end);
    text.shrink_to_fit();
    (text, more)
}

/// A content as the window has it, about how many bytes it holds, and the frame that last drew it.
struct Kept {
    entry: Entry,
    bytes: usize,
    drawn: u64,
}

/// The contents the window has ready, by hash and kind.
#[derive(Resource, Default)]
pub struct Shown {
    entries: HashMap<Key, Kept>,
    frame: u64,
}

impl Shown {
    /// Takes in what the loaders have made ready since the last frame: an image becomes a texture of `ctx`.
    pub fn take_ready(&mut self, loader: &Loader, ctx: &egui::Context) {
        let ready: Vec<_> = loader
            .ready
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .try_iter()
            .collect();
        for ((hash, kind), made) in ready {
            let entry = match made {
                Ok(Ready::Text { shown, more }) => Entry::Text { shown, more },
                Ok(Ready::Markdown { blocks, more }) => Entry::Markdown { blocks, more },
                Ok(Ready::Image(image)) => Entry::Image(ctx.load_texture(
                    format!("content-{hash}"),
                    image,
                    egui::TextureOptions::LINEAR,
                )),
                Ok(Ready::Table(table)) => Entry::Table(table),
                Err(why) => {
                    warn!("content {hash} cannot be shown: {why}");
                    Entry::Failed {
                        why,
                        at: Instant::now(),
                    }
                }
            };
            let bytes = entry.bytes();
            self.entries.insert(
                (hash, kind),
                Kept {
                    entry,
                    bytes,
                    drawn: self.frame,
                },
            );
        }
    }

    /// Whether a content it was asked to draw is still being made ready.
    pub fn waiting(&self) -> bool {
        self.entries
            .values()
            .any(|kept| matches!(kept.entry, Entry::Loading))
    }

    /// Draws a board's items as its layout places them, or one under another when it has none; the items a layout
    /// does not name follow below it, in the order they were put. Each content not yet asked for is asked for, and
    /// again one that failed [`RETRY_AFTER`] ago or more; an image only while its place is in sight. Each control is
    /// drawn by `controls`, with the board's values, which takes what the person changes through it.
    pub fn draw(
        &mut self,
        ui: &mut egui::Ui,
        items: &[HeldItem],
        layout: Option<&Node>,
        loader: &Loader,
        controls: &mut Controls<'_>,
    ) {
        self.frame += 1;
        match layout {
            Some(layout) => {
                let by_id: HashMap<&Id, &HeldItem> =
                    items.iter().map(|item| (&item.id, item)).collect();
                self.draw_node(ui, layout, &by_id, loader, controls);
                let named: HashSet<&Id> = layout.items().into_iter().collect();
                for item in items.iter().filter(|item| !named.contains(&item.id)) {
                    self.draw_item(ui, item, loader, controls);
                }
            }
            None => {
                for item in items {
                    self.draw_item(ui, item, loader, controls);
                }
            }
        }
        self.trim();
    }

    /// Draws one node of a layout: a column's nodes one under another, each at the height its content needs, a
    /// row's side by side, each its share of the width by weight, and an item where it stands. The `ui` a node is
    /// drawn in lays out top down: the board, or the place of one node of a row.
    fn draw_node(
        &mut self,
        ui: &mut egui::Ui,
        node: &Node,
        items: &HashMap<&Id, &HeldItem>,
        loader: &Loader,
        controls: &mut Controls<'_>,
    ) {
        match &node.part {
            // The board checks a layout as it is set, and removing an item takes it out of the layout; a layout read
            // back from disk is not checked again, so an item it names that the board lacks is passed over.
            Part::Item(id) => {
                if let Some(item) = items.get(id) {
                    self.draw_item(ui, item, loader, controls);
                }
            }
            Part::Column(children) => {
                for child in children {
                    self.draw_node(ui, child, items, loader, controls);
                }
            }
            Part::Row(children) => self.draw_row(ui, children, items, loader, controls),
        }
    }

    /// Draws a row: each node in a cell of its share of the width, side by side, as egui's own columns are laid out.
    /// A cell's place follows from the shares alone, and what is wider than its cell is cut at the cell's sides, so
    /// that it never pushes the next cell over the board's edge.
    fn draw_row(
        &mut self,
        ui: &mut egui::Ui,
        children: &[Node],
        items: &HashMap<&Id, &HeldItem>,
        loader: &Loader,
        controls: &mut Controls<'_>,
    ) {
        let gap = ui.spacing().item_spacing.x;
        let gaps = gap * children.len().saturating_sub(1) as f32;
        let full = ui.available_width().max(0.0);
        let room = (full - gaps).max(0.0);
        let top_left = ui.cursor().min;
        let bottom = ui.max_rect().bottom().max(top_left.y);
        let clip = ui.clip_rect();
        let (mut left, mut lowest) = (top_left.x, top_left.y);
        for (child, share) in children.iter().zip(row_shares(children)) {
            let width = (f64::from(room) * share) as f32;
            let cell = egui::Rect::from_min_max(
                egui::pos2(left, top_left.y),
                egui::pos2(left + width, bottom),
            );
            let mut cell_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(cell)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            cell_ui.set_clip_rect(
                egui::Rect::from_x_y_ranges(cell.x_range(), clip.y_range()).intersect(clip),
            );
            cell_ui.set_width(width);
            self.draw_node(&mut cell_ui, child, items, loader, controls);
            lowest = lowest.max(cell_ui.min_rect().bottom());
            left += width + gap;
        }
        // A row whose gaps alone are wider than the board has cells of no width past its edge; the row still takes
        // no more than the board's width, so that what follows it keeps that width.
        ui.advance_cursor_after_rect(egui::Rect::from_min_max(
            top_left,
            egui::pos2(top_left.x + full, lowest),
        ));
    }

    /// Draws one item: its title, its content or its control, and its caption, one under another.
    fn draw_item(
        &mut self,
        ui: &mut egui::Ui,
        item: &HeldItem,
        loader: &Loader,
        controls: &mut Controls<'_>,
    ) {
        ui.add_space(8.0);
        if let Some(title) = &item.title {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(cut(title, SHOWN_LABEL_CHARS))
                        .strong()
                        .size(egui::TextStyle::Body.resolve(ui.style()).size * 1.2),
                )
                .wrap(),
            );
        }
        match &item.content {
            HeldContent::Image {
                width, height, alt, ..
            } => {
                let size = image_size(*width, *height, ui.available_width());
                let (place, response) = ui.allocate_exact_size(size, egui::Sense::hover());
                // In sight means at least a point of the place shows. egui counts a rect that only touches the clip
                // as visible: a place of no size, or one that overflows a cell of no width, would be decoded and
                // never seen.
                let seen = place.intersect(ui.clip_rect());
                if ui.is_visible() && seen.width() >= 1.0 && seen.height() >= 1.0 {
                    draw_image(ui, self.kept(&item.content, loader), place);
                    if let Some(alt) = alt.as_deref().filter(|alt| !alt.is_empty()) {
                        response.on_hover_text(egui::RichText::from(cut(alt, SHOWN_LABEL_CHARS)));
                    }
                }
            }
            HeldContent::Control(control) => controls.draw(ui, &item.id, control),
            _ => draw_entry(ui, self.kept(&item.content, loader), item),
        }
        if let Some(caption) = &item.caption {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(cut(caption, SHOWN_LABEL_CHARS))
                        .small()
                        .weak(),
                )
                .wrap(),
            );
        }
    }

    /// A content as the window has it, now drawn: asked for when it was not yet, or when it failed [`RETRY_AFTER`]
    /// ago or more. A control has none, and is never asked for: [`Shown::draw_item`] draws it with its values.
    fn kept(&mut self, content: &HeldContent, loader: &Loader) -> &Entry {
        let Some((hash, kind)) = Kind::of(content) else {
            return &Entry::Loading;
        };
        let frame = self.frame;
        let kept = self
            .entries
            .entry((hash.to_owned(), kind))
            .or_insert_with(|| {
                loader.ask(hash, kind);
                Kept {
                    entry: Entry::Loading,
                    bytes: 0,
                    drawn: frame,
                }
            });
        if matches!(kept.entry, Entry::Failed { at, .. } if at.elapsed() >= RETRY_AFTER) {
            loader.ask(hash, kind);
            kept.entry = Entry::Loading;
            kept.bytes = 0;
        }
        kept.drawn = frame;
        &kept.entry
    }

    /// Lets go of the contents drawn longest ago, past [`KEPT_BYTES`], but never one this frame drew.
    fn trim(&mut self) {
        let frame = self.frame;
        let old = |kept: &Kept| kept.drawn < frame && !matches!(kept.entry, Entry::Loading);
        let mut held: usize = self
            .entries
            .values()
            .filter(|kept| old(kept))
            .map(|kept| kept.bytes)
            .sum();
        if held <= KEPT_BYTES {
            return;
        }
        let mut oldest: Vec<(u64, usize, Key)> = self
            .entries
            .iter()
            .filter(|(_, kept)| old(kept))
            .map(|(key, kept)| (kept.drawn, kept.bytes, key.clone()))
            .collect();
        oldest.sort_unstable_by_key(|(drawn, ..)| *drawn);
        for (_, bytes, key) in oldest {
            if held <= KEPT_BYTES {
                break;
            }
            self.entries.remove(&key);
            held -= bytes;
        }
    }
}

/// Each node's share of its row's width, by weight, each at most 1. A layout read back from disk is not checked
/// again, so a weight that is not a positive number counts as none, and a row with no weight to go by, or with more
/// than a number holds, is shared evenly.
fn row_shares(children: &[Node]) -> Vec<f64> {
    let weight = |node: &Node| {
        if node.weight.is_finite() && node.weight > 0.0 {
            node.weight
        } else {
            0.0
        }
    };
    let total: f64 = children.iter().map(weight).sum();
    if total.is_finite() && total > 0.0 {
        children.iter().map(|child| weight(child) / total).collect()
    } else {
        vec![1.0 / children.len().max(1) as f64; children.len()]
    }
}

/// The size, in points, that an image of `width` by `height` pixels takes on a board `room` points wide: its size as
/// the window keeps it ready, at most [`DISPLAY_SIDE`] a side, narrowed to the board, keeping its shape.
fn image_size(width: u32, height: u32, room: f32) -> egui::Vec2 {
    let size = egui::vec2(width.max(1) as f32, height.max(1) as f32);
    let size = size * (DISPLAY_SIDE as f32 / size.max_elem()).min(1.0);
    size * (room.max(0.0) / size.x).min(1.0)
}

/// Draws an image's content in its place: the picture once it is ready, and until then a plain patch of its size
/// that says it is loading. One that cannot be shown says why under its place.
fn draw_image(ui: &mut egui::Ui, entry: &Entry, place: egui::Rect) {
    match entry {
        Entry::Image(texture) => egui::Image::from_texture(texture).paint_at(ui, place),
        Entry::Loading => {
            ui.painter()
                .rect_filled(place, 0.0, ui.visuals().faint_bg_color);
            ui.painter().with_clip_rect(place).text(
                place.left_top() + egui::vec2(4.0, 2.0),
                egui::Align2::LEFT_TOP,
                "loading…",
                egui::TextStyle::Small.resolve(ui.style()),
                ui.visuals().weak_text_color(),
            );
        }
        Entry::Failed { why, .. } => {
            ui.painter()
                .rect_filled(place, 0.0, ui.visuals().faint_bg_color);
            ui.colored_label(
                ui.visuals().error_fg_color,
                format!("this content cannot be shown: {why}"),
            );
        }
        // A content asked for as an image is made ready as nothing else.
        Entry::Text { .. } | Entry::Markdown { .. } | Entry::Table(_) => {}
    }
}

/// Draws the content of an item that is not an image ([`draw_image`]) as the window has it.
fn draw_entry(ui: &mut egui::Ui, entry: &Entry, item: &HeldItem) {
    match entry {
        Entry::Loading => {
            ui.weak("loading…");
        }
        Entry::Failed { why, .. } => {
            ui.colored_label(
                ui.visuals().error_fg_color,
                format!("this content cannot be shown: {why}"),
            );
        }
        Entry::Text { shown, more } => {
            ui.add(egui::Label::new(egui::RichText::new(shown).monospace()).wrap());
            if *more > 0 {
                ui.weak(format!("… {more} more bytes; the whole text is kept"));
            }
        }
        Entry::Markdown { blocks, more } => {
            markdown::draw(ui, blocks, SHOWN_BLOCKS);
            if *more > 0 {
                ui.weak(format!("… {more} more bytes; the whole document is kept"));
            }
        }
        Entry::Table(table) => draw_table(ui, table, item.id.as_str()),
        // Only an image is made ready as one, and it draws in its place.
        Entry::Image(_) => {}
    }
}

/// Draws a table: its columns' names, then its rows as the item shows them, striped, in a grid that scrolls sideways
/// when it is wider than the board. `salt`, the item's id, keeps two tables on one board apart.
fn draw_table(ui: &mut egui::Ui, table: &ShownTable, salt: &str) {
    egui::ScrollArea::horizontal()
        .id_salt(("table-scroll", salt))
        .show(ui, |ui| {
            egui::Grid::new(("table", salt))
                .striped(true)
                .num_columns(table.columns.len())
                .show(ui, |ui| {
                    for column in &table.columns {
                        ui.strong(column);
                    }
                    ui.end_row();
                    for row in &table.rows {
                        for cell in row {
                            ui.label(cell);
                        }
                        ui.end_row();
                    }
                });
        });
    if table.more > 0 {
        ui.weak(format!(
            "… {} more rows; the whole table is kept",
            table.more
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::tests::TestDir;
    use crate::items::tests::png;
    use symbios_canvas_protocol::{Id, MAX_STORE_BYTES, State};

    fn held(
        store: &Store,
        id: &str,
        content: impl FnOnce(String, u64) -> HeldContent,
        bytes: &[u8],
    ) -> HeldItem {
        HeldItem {
            id: Id::new(id).unwrap(),
            title: Some(format!("The {id}")),
            caption: Some("a caption".into()),
            content: content(store.put(bytes).unwrap().into(), bytes.len() as u64),
        }
    }

    /// Draws `items` until every content is ready, and gives back what the window keeps.
    fn draw_until_ready(store: Store, items: &[HeldItem]) -> Shown {
        let (wake, wakes) = mpsc::channel();
        let loader = Loader::start(store, Waker::Headless(wake)).unwrap();
        let mut shown = Shown::default();
        let ctx = egui::Context::default();
        // No renderer takes the frames' textures; egui wants that said.
        ctx.run_ui(egui::RawInput::default(), |ui| {
            shown.draw(
                ui,
                items,
                None,
                &loader,
                &mut Controls::still(&State::new()),
            )
        })
        .textures_delta
        .clear();
        let asked = shown.entries.len();
        for _ in 0..asked {
            wakes
                .recv_timeout(Duration::from_secs(10))
                .expect("the loaders wake the loop as each content is ready");
        }
        ctx.run_ui(egui::RawInput::default(), |ui| {
            shown.take_ready(&loader, ui.ctx());
            shown.draw(
                ui,
                items,
                None,
                &loader,
                &mut Controls::still(&State::new()),
            );
        })
        .textures_delta
        .clear();
        shown
    }

    #[test]
    fn each_kind_is_made_ready_from_the_store_and_a_large_image_scaled_down() {
        let dir = TestDir::new("shown-ready");
        let store = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();
        let text = store.put(b"the plan").unwrap().to_string();
        let big = store.put(&png(DISPLAY_SIDE * 2, 10)).unwrap().to_string();
        let table = store
            .put(br#"{"columns":["a"],"rows":[[1],[null]]}"#)
            .unwrap()
            .to_string();
        let markdown = store.put(b"# Two ways").unwrap().to_string();

        let Ok(Ready::Text {
            shown: read,
            more: 0,
        }) = make_ready(&store, &text, Kind::Text)
        else {
            panic!("the text was not made ready");
        };
        let Ok(Ready::Image(image)) = make_ready(&store, &big, Kind::Image) else {
            panic!("the image was not made ready");
        };
        let Ok(Ready::Table(read_table)) = make_ready(&store, &table, Kind::Table) else {
            panic!("the table was not made ready");
        };
        let Ok(Ready::Markdown { blocks, more: 0 }) = make_ready(&store, &markdown, Kind::Markdown)
        else {
            panic!("the markdown was not made ready");
        };

        assert_eq!(read, "the plan");
        assert_eq!(image.size, [DISPLAY_SIDE as usize, 5]);
        assert_eq!(read_table.rows, [vec!["1".to_owned()], vec![String::new()]]);
        assert_eq!(blocks.len(), 1);
        assert!(
            make_ready(&store, &text, Kind::Image).is_err(),
            "a text is no image"
        );
        assert!(make_ready(&store, "0123456789abcdef0123456789abcdef", Kind::Text).is_err());
    }

    #[test]
    fn what_an_item_shows_is_capped_as_its_content_is_made_ready() {
        let dir = TestDir::new("shown-caps");
        let store = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();
        // Two bytes a character, so that the cut is counted in characters and the rest in bytes.
        let long = "é".repeat(SHOWN_CHARS + 10);
        let text = store.put(long.as_bytes()).unwrap().to_string();
        let document = store
            .put(format!("# Notes\n\n```\n{}\n```", "x".repeat(SHOWN_CHARS * 3)).as_bytes())
            .unwrap()
            .to_string();
        let wide: StoredTable = StoredTable {
            columns: (0..1_000).map(|column| format!("c{column}")).collect(),
            rows: (0..3)
                .map(|_| (0..1_000).map(|_| Cell::Text("y".repeat(1_000))).collect())
                .collect(),
        };
        let table = store
            .put(&serde_json::to_vec(&wide).unwrap())
            .unwrap()
            .to_string();

        let Ok(Ready::Text { shown, more }) = make_ready(&store, &text, Kind::Text) else {
            panic!("the text was not made ready");
        };
        let Ok(Ready::Markdown {
            blocks,
            more: more_bytes,
        }) = make_ready(&store, &document, Kind::Markdown)
        else {
            panic!("the document was not made ready");
        };
        let Ok(Ready::Table(table)) = make_ready(&store, &table, Kind::Table) else {
            panic!("the table was not made ready");
        };

        assert_eq!((shown.chars().count(), more), (SHOWN_CHARS, 20));
        let Block::Code(code) = &blocks[1] else {
            panic!("{:?}", blocks[1]);
        };
        assert!(
            code.len() < SHOWN_CHARS,
            "one block holds no more than the cap"
        );
        assert!(more_bytes > SHOWN_CHARS, "{more_bytes}");
        assert_eq!(
            (table.columns.len(), table.rows.len(), table.more),
            (1_000, 1, 2)
        );
        assert_eq!(
            table.rows[0][0].chars().count(),
            SHOWN_CELL_CHARS + 1,
            "cut, with its mark"
        );
        assert!(table.rows[0][0].ends_with('…'));
        assert_eq!(cut("short", 10), "short");
        assert_eq!(cut("a long title", 6), "a long…");
    }

    #[test]
    fn a_board_draws_loading_until_its_contents_are_ready_and_then_draws_them() {
        let dir = TestDir::new("shown-draw");
        let store = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();
        let items = [
            held(
                &store,
                "note",
                |hash, size| HeldContent::Text { hash, size },
                b"the plan",
            ),
            held(
                &store,
                "doc",
                |hash, size| HeldContent::Markdown { hash, size },
                b"# H\n\n- a\n- b",
            ),
            held(
                &store,
                "figure",
                |hash, size| HeldContent::Image {
                    hash,
                    format: symbios_canvas_protocol::ImageFormat::Png,
                    size,
                    width: 4,
                    height: 3,
                    alt: Some("a red patch".into()),
                },
                &png(4, 3),
            ),
            held(
                &store,
                "times",
                |hash, size| HeldContent::Table {
                    hash,
                    size,
                    columns: vec!["build".into(), "seconds".into()],
                    rows: 1,
                },
                br#"{"columns":["build","seconds"],"rows":[["0.26.2",41]]}"#,
            ),
        ];
        let (wake, wakes) = mpsc::channel();
        let loader = Loader::start(store, Waker::Headless(wake)).unwrap();
        let mut shown = Shown::default();
        let ctx = egui::Context::default();

        // No renderer takes the frames' textures; egui wants that said.
        ctx.run_ui(egui::RawInput::default(), |ui| {
            shown.draw(
                ui,
                &items,
                None,
                &loader,
                &mut Controls::still(&State::new()),
            )
        })
        .textures_delta
        .clear();
        let loading = shown
            .entries
            .values()
            .filter(|kept| matches!(kept.entry, Entry::Loading))
            .count();
        for _ in &items {
            wakes
                .recv_timeout(Duration::from_secs(10))
                .expect("the loaders wake the loop as each content is ready");
        }
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            shown.take_ready(&loader, ui.ctx());
            shown.draw(
                ui,
                &items,
                None,
                &loader,
                &mut Controls::still(&State::new()),
            );
        });
        let textures = output.textures_delta.set.len();
        output.textures_delta.clear();

        assert_eq!(
            loading, 4,
            "every content was asked for once, in the first frame"
        );
        let failed: Vec<&String> = shown
            .entries
            .values()
            .filter_map(|kept| match &kept.entry {
                Entry::Failed { why, .. } => Some(why),
                _ => None,
            })
            .collect();
        assert!(failed.is_empty(), "{failed:?}");
        assert!(
            shown
                .entries
                .values()
                .all(|kept| !matches!(kept.entry, Entry::Loading)),
            "every content is ready"
        );
        assert!(!output.shapes.is_empty());
        assert!(textures >= 1, "the image's texture went to the renderer");
        let images = shown
            .entries
            .values()
            .filter(|kept| matches!(kept.entry, Entry::Image(_)))
            .count();
        assert_eq!(images, 1, "the image became a texture");
    }

    #[test]
    fn only_the_images_in_sight_are_asked_for() {
        let dir = TestDir::new("shown-sight");
        let store = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();
        let items: Vec<HeldItem> = (0..30)
            .map(|number| {
                let height = 300 + number;
                held(
                    &store,
                    &format!("figure-{number}"),
                    |hash, size| HeldContent::Image {
                        hash,
                        format: symbios_canvas_protocol::ImageFormat::Png,
                        size,
                        width: 400,
                        height,
                        alt: None,
                    },
                    &png(400, height),
                )
            })
            .collect();
        let (wake, _wakes) = mpsc::channel();
        let loader = Loader::start(store, Waker::Headless(wake)).unwrap();
        let mut shown = Shown::default();
        let ctx = egui::Context::default();
        let screen = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..egui::RawInput::default()
        };

        // No renderer takes the frames' textures; egui wants that said.
        ctx.run_ui(screen, |ui| {
            shown.draw(
                ui,
                &items,
                None,
                &loader,
                &mut Controls::still(&State::new()),
            )
        })
        .textures_delta
        .clear();

        let asked: Vec<usize> = (0..items.len())
            .filter(|&number| {
                let (hash, kind) = Kind::of(&items[number].content).unwrap();
                shown.entries.contains_key(&(hash.to_owned(), kind))
            })
            .collect();
        assert!(!asked.is_empty() && asked.len() < 5, "{asked:?}");
        assert_eq!(
            asked,
            (0..asked.len()).collect::<Vec<_>>(),
            "the first ones, at the top"
        );
        assert_eq!(image_size(4096, 1024, 800.0), egui::vec2(800.0, 200.0));
        assert_eq!(image_size(400, 300, 800.0), egui::vec2(400.0, 300.0));
    }

    #[test]
    fn a_narrow_cell_leaves_the_next_in_place_and_an_image_that_shows_no_point_is_not_asked_for() {
        let dir = TestDir::new("shown-cells");
        let store = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();
        let items = [
            held(
                &store,
                "times",
                |hash, size| HeldContent::Table {
                    hash,
                    size,
                    columns: vec!["build".into(), "seconds".into()],
                    rows: 1,
                },
                br#"{"columns":["build","seconds"],"rows":[["0.26.2",41]]}"#,
            ),
            held(
                &store,
                "note",
                |hash, size| HeldContent::Text { hash, size },
                b"the plan",
            ),
            held(
                &store,
                "tiny",
                |hash, size| HeldContent::Image {
                    hash,
                    format: symbios_canvas_protocol::ImageFormat::Png,
                    size,
                    width: 4,
                    height: 3,
                    alt: None,
                },
                &png(4, 3),
            ),
            HeldItem {
                title: None,
                ..held(
                    &store,
                    "dot",
                    |hash, size| HeldContent::Image {
                        hash,
                        format: symbios_canvas_protocol::ImageFormat::Png,
                        size,
                        width: 2,
                        height: 2,
                        alt: None,
                    },
                    &png(2, 2),
                )
            },
        ];
        // The table's cell is narrower than the least width egui gives a table's scroll area. The images' cells have
        // no width: the first image's title overflows its cell and so gives the image a size, while the second, with
        // no title, has a place of no size.
        let layout: Node = serde_json::from_value(serde_json::json!({"row": [
            {"item": "times"},
            {"item": "note", "weight": 20},
            {"item": "tiny", "weight": 1e-300},
            {"item": "dot", "weight": 1e-300}
        ]}))
        .unwrap();
        let (wake, wakes) = mpsc::channel();
        let loader = Loader::start(store, Waker::Headless(wake)).unwrap();
        let mut shown = Shown::default();
        let ctx = egui::Context::default();
        let screen = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..egui::RawInput::default()
        };

        // No renderer takes the frames' textures; egui wants that said.
        ctx.run_ui(screen(), |ui| {
            shown.draw(
                ui,
                &items,
                Some(&layout),
                &loader,
                &mut Controls::still(&State::new()),
            )
        })
        .textures_delta
        .clear();
        let asked = shown.entries.len();
        for _ in 0..asked {
            wakes
                .recv_timeout(Duration::from_secs(10))
                .expect("the loaders wake the loop as each content is ready");
        }
        let mut output = ctx.run_ui(screen(), |ui| {
            shown.take_ready(&loader, ui.ctx());
            shown.draw(
                ui,
                &items,
                Some(&layout),
                &loader,
                &mut Controls::still(&State::new()),
            );
        });
        output.textures_delta.clear();

        assert_eq!(
            asked, 2,
            "the table and the text, not the images that show no point"
        );
        assert!(
            shown
                .entries
                .values()
                .any(|kept| matches!(kept.entry, Entry::Table(_))),
            "the table is ready and drawn"
        );
        let note = output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == "The note" => Some(text.pos),
                _ => None,
            })
            .expect("the note's title is drawn");
        let gap = ctx.global_style().spacing.item_spacing.x;
        let gaps = 3.0 * gap;
        let first_cell = (800.0 - gaps) / 21.0;
        assert!(
            (note.x - (first_cell + gap)).abs() < 1.0,
            "the note's cell starts where its share puts it: {note:?}"
        );
    }

    #[test]
    fn a_rows_shares_follow_its_weights_and_a_weight_that_is_no_positive_number_counts_as_none() {
        let row = |weights: &[f64]| -> Vec<Node> {
            weights
                .iter()
                .map(|weight| Node {
                    weight: *weight,
                    part: Part::Item(Id::new("a").unwrap()),
                })
                .collect()
        };

        assert_eq!(row_shares(&row(&[2.0, 1.0, 1.0])), [0.5, 0.25, 0.25]);
        assert_eq!(
            row_shares(&row(&[1e308, 1e-308])),
            [1.0, 1e-308 / 1e308],
            "no product overflows"
        );
        assert_eq!(row_shares(&row(&[3.0, f64::NAN, -1.0])), [1.0, 0.0, 0.0]);
        assert_eq!(row_shares(&row(&[0.0, f64::INFINITY])), [0.5, 0.5]);
        assert_eq!(
            row_shares(&row(&[1e308, 1e308, 1e308])),
            [1.0 / 3.0; 3],
            "past what a number holds, shared evenly"
        );
        assert!(row_shares(&[]).is_empty());
    }

    #[test]
    fn a_layout_shares_a_rows_width_by_weight_stacks_a_column_and_the_items_it_does_not_name_follow_below()
     {
        let dir = TestDir::new("shown-layout");
        let store = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();
        let text = |id: &str| {
            held(
                &store,
                id,
                |hash, size| HeldContent::Text { hash, size },
                id.as_bytes(),
            )
        };
        let items = [text("before"), text("after"), text("under"), text("note")];
        let layout: Node = serde_json::from_value(serde_json::json!({
            "row": [{"column": [{"item": "before"}, {"item": "under"}], "weight": 2}, {"item": "after"}]
        }))
        .unwrap();
        let (wake, _wakes) = mpsc::channel();
        let loader = Loader::start(store, Waker::Headless(wake)).unwrap();
        let mut shown = Shown::default();
        let ctx = egui::Context::default();

        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            shown.draw(
                ui,
                &items,
                Some(&layout),
                &loader,
                &mut Controls::still(&State::new()),
            )
        });
        output.textures_delta.clear();

        let at = |title: &str| -> egui::Pos2 {
            output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == title => Some(text.pos),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("`{title}` was not drawn"))
        };
        let (before, after, under, note) = (
            at("The before"),
            at("The after"),
            at("The under"),
            at("The note"),
        );
        // The whole screen, 10,000 points wide, is the board here: the column takes two thirds of it.
        assert!(
            (after.x - before.x - 10_000.0 * 2.0 / 3.0).abs() < 20.0,
            "{before:?} {after:?}"
        );
        assert_eq!(after.y, before.y, "side by side, at the top");
        assert!(
            under.x == before.x && under.y > before.y,
            "{before:?} {under:?}"
        );
        assert!(
            note.x == before.x && note.y > under.y,
            "below the layout: {under:?} {note:?}"
        );
    }

    #[test]
    fn one_file_shown_as_a_text_and_as_a_document_is_kept_ready_as_each() {
        let dir = TestDir::new("shown-kinds");
        let store = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();
        let bytes = b"# Not a heading in a text";
        let items = [
            held(
                &store,
                "as-text",
                |hash, size| HeldContent::Text { hash, size },
                bytes,
            ),
            held(
                &store,
                "as-doc",
                |hash, size| HeldContent::Markdown { hash, size },
                bytes,
            ),
        ];

        let shown = draw_until_ready(store, &items);

        let mut kinds: Vec<&str> = shown
            .entries
            .values()
            .map(|kept| match kept.entry {
                Entry::Text { .. } => "text",
                Entry::Markdown { .. } => "markdown",
                _ => "other",
            })
            .collect();
        kinds.sort_unstable();
        assert_eq!(kinds, ["markdown", "text"]);
    }

    #[test]
    fn a_content_that_could_not_be_made_ready_is_asked_for_again_after_a_while() {
        let dir = TestDir::new("shown-retry");
        let store = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();
        let items = [held(
            &store,
            "note",
            |hash, size| HeldContent::Text { hash, size },
            b"the plan",
        )];
        let mut shown = draw_until_ready(store.clone(), &items);
        let key = (
            Kind::of(&items[0].content).unwrap().0.to_owned(),
            Kind::Text,
        );
        let failed = |at: Instant| Kept {
            entry: Entry::Failed {
                why: "spoiled".into(),
                at,
            },
            bytes: 7,
            drawn: 0,
        };
        let (wake, _wakes) = mpsc::channel();
        let loader = Loader::start(store, Waker::Headless(wake)).unwrap();
        let ctx = egui::Context::default();
        let draw = |shown: &mut Shown| {
            ctx.run_ui(egui::RawInput::default(), |ui| {
                shown.draw(
                    ui,
                    &items,
                    None,
                    &loader,
                    &mut Controls::still(&State::new()),
                )
            })
            .textures_delta
            .clear();
        };

        shown.entries.insert(key.clone(), failed(Instant::now()));
        draw(&mut shown);
        let recent = matches!(shown.entries[&key].entry, Entry::Failed { .. });
        let long_ago = Instant::now().checked_sub(RETRY_AFTER).unwrap();
        shown.entries.insert(key.clone(), failed(long_ago));
        draw(&mut shown);

        assert!(recent, "a failure just now is not asked for again at once");
        assert!(
            matches!(shown.entries[&key].entry, Entry::Loading),
            "one that failed a while ago is asked for again"
        );
    }
}
