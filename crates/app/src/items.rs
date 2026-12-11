//! Items on the canvas's side: what a put keeps of an item ([`keep`]), of a document's items ([`keep_document`]) and
//! of the items a patch puts ([`keep_patch`]), and how an image is read, for a put and for showing it ([`decode`]).

use std::borrow::Cow;
use std::collections::HashMap;
use std::io::{self, Cursor};
use std::sync::{Condvar, LazyLock, Mutex, PoisonError};

use image::{DynamicImage, ImageReader, Limits};
use symbios_canvas_protocol::{
    Change, Code, Content, ContentHash, Failure, HeldContent, HeldItem, ImageFormat, Item, Kind,
    MAX_BOARD_ITEMS, MAX_CONTENT_BYTES, MAX_IMAGE_PIXELS, MAX_IMAGE_SIDE, Node, State,
    control_problems, document_problems, read_table, state_problems,
};

use crate::store::Store;

/// How many images the canvas decodes at once, for puts and for the window together. An image can take hundreds of
/// mebibytes while it unpacks, and nothing else bounds how many puts arrive at once.
const DECODES_AT_ONCE: usize = 2;

/// How many images are being decoded, and the signal that one is done.
static DECODING: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

/// What a decode found of an image: its format, its width and its height.
type ImageFacts = (ImageFormat, u32, u32);

/// How many images' facts the canvas remembers at most; past that it forgets them all, and finds each again.
const FACTS_KEPT: usize = 4096;

/// What decoding found of each image the canvas decoded for a put, by its content's hash. The bytes under a hash
/// never change, so an image an item names again, as every `board_apply` of a board that shows it does, is read and
/// checked against its hash, but not decoded again.
static IMAGE_FACTS: LazyLock<Mutex<HashMap<ContentHash, ImageFacts>>> =
    LazyLock::new(Default::default);

/// A turn to decode an image, given back when dropped.
struct Turn;

impl Turn {
    /// Waits for a turn.
    fn take() -> Self {
        let (busy, done) = &DECODING;
        let mut busy = done
            .wait_while(
                busy.lock().unwrap_or_else(PoisonError::into_inner),
                |busy| *busy >= DECODES_AT_ONCE,
            )
            .unwrap_or_else(PoisonError::into_inner);
        *busy += 1;
        Self
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let (busy, done) = &DECODING;
        *busy.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        done.notify_one();
    }
}

/// What reading contents back from the store found for the items of one call, by kind and hash, so that a call that
/// names one content for many items reads it and checks it once: a 16 MiB text that a thousand items name is read
/// once, not a thousand times. A content the store lacked is looked for again, as an item after it may carry it.
#[derive(Default)]
struct ReadBack(HashMap<(Kind, ContentHash), Result<HeldContent, Failure>>);

impl ReadBack {
    /// The content under `hash` as the board will hold it as `kind`, with the words `alt` for an image, read back
    /// from the store the first time the call asks for it ([`from_store`]).
    fn content(
        &mut self,
        store: &Store,
        kind: Kind,
        hash: &ContentHash,
        alt: Option<&str>,
    ) -> Result<HeldContent, Failure> {
        let key = (kind, hash.clone());
        let found = if let Some(found) = self.0.get(&key) {
            found.clone()
        } else {
            let found = from_store(store, kind, hash);
            if !matches!(&found, Err(failure) if failure.code == Code::NoSuchContent) {
                self.0.insert(key, found.clone());
            }
            found
        };
        let mut content = found?;
        if let HeldContent::Image { alt: words, .. } = &mut content {
            *words = alt.map(str::to_owned);
        }
        Ok(content)
    }
}

/// Keeps an item's content in the store, and answers the item as the board will hold it. A content the item names
/// by its hash, the store holds already: it is read back and checked as its kind ([`from_store`]). A control holds no
/// content: the board holds it as it was put, once it is checked
/// ([`Control::check`](symbios_canvas_protocol::Control::check)).
pub fn keep(store: &Store, item: &Item) -> Result<HeldItem, Failure> {
    keep_reading(store, item, &mut ReadBack::default())
}

/// Keeps an item's content as [`keep`] does, a content named by its hash read back once for all the items of the
/// call that name it ([`ReadBack`]).
fn keep_reading(store: &Store, item: &Item, read: &mut ReadBack) -> Result<HeldItem, Failure> {
    item.check_labels()?;
    let content = match &item.content {
        Content::Stored { kind, hash, alt } => read.content(store, *kind, hash, alt.as_deref())?,
        Content::Control(control) => {
            control.check()?;
            HeldContent::Control(control.clone())
        }
        carried => keep_carried(store, carried)?,
    };
    Ok(HeldItem {
        id: item.id.clone(),
        title: item.title.clone(),
        caption: item.caption.clone(),
        content,
    })
}

/// Checks a document, as `board_apply` carries it, as a board takes it, and keeps each item's content in the store
/// as [`keep`] does: its items as the board will hold them, in its order; or every problem found, each with its
/// place ([`Failure::document`]), as [`document_problems`] finds them, each item checked as [`keep`] checks it, then
/// as [`state_problems`] finds them in its state, and last as [`control_problems`] finds them in the values its
/// controls show. A failure that is the canvas's rather than the document's, a
/// store that is full or a disk that fails, ends the check: no item after it is kept, and the call fails with it.
pub fn keep_document(
    store: &Store,
    title: Option<&str>,
    items: &[Item],
    layout: Option<&Node>,
    state: &State,
) -> Result<Vec<HeldItem>, Failure> {
    let mut held = Vec::with_capacity(items.len().min(MAX_BOARD_ITEMS));
    // Where each item kept is among the document's items, for the checks of its controls.
    let mut held_at = Vec::with_capacity(held.capacity());
    let mut ended = None;
    let mut read = ReadBack::default();
    let mut problems = document_problems(
        title,
        items,
        |item| Some(item.id.clone()),
        layout,
        |index, item| {
            if ended.is_some() {
                return None;
            }
            match keep_reading(store, item, &mut read) {
                Ok(kept) => {
                    held.push(kept);
                    held_at.push(index);
                    None
                }
                Err(failure) if canvas_failed(&failure) => {
                    ended = Some(failure);
                    None
                }
                Err(failure) => Some(failure),
            }
        },
    );
    if let Some(failure) = ended {
        return Err(failure);
    }
    problems.extend(state_problems(
        state.iter().map(|(name, start)| (name.as_str(), Ok(start))),
    ));
    problems.extend(control_problems(
        held_at.into_iter().map(|index| (index, &items[index])),
        |name| state.get(name).map(|start| Some(start.type_of())),
    ));
    if problems.is_empty() {
        Ok(held)
    } else {
        Err(Failure::document(problems))
    }
}

/// Keeps each item a patch puts as [`keep`] does, in the patch's order: for a put, its item as the board will hold
/// it, or the problem the item has, which the board tells at the change with the problems it finds itself
/// ([`crate::boards::Boards::patch`]); nothing for any other change. A failure that is the canvas's rather than the
/// item's, a store that is full or a disk that fails, ends it, and the call fails with it.
pub fn keep_patch(
    store: &Store,
    changes: &[Change],
) -> Result<Vec<Result<Option<HeldItem>, Failure>>, Failure> {
    let mut read = ReadBack::default();
    changes
        .iter()
        .map(|change| match change {
            Change::Put(item) => match keep_reading(store, item, &mut read) {
                Ok(held) => Ok(Ok(Some(held))),
                Err(failure) if canvas_failed(&failure) => Err(failure),
                Err(problem) => Ok(Err(problem)),
            },
            _ => Ok(Ok(None)),
        })
        .collect()
}

/// Whether a put's failure is the canvas's own rather than the content's: a store with no room, a disk that
/// cannot be read or written, a bug.
fn canvas_failed(failure: &Failure) -> bool {
    matches!(failure.code, Code::StoreFull | Code::Io | Code::Internal)
}

/// Keeps a content an item carries in the store, checked first, and describes it as the board holds it. An image is
/// decoded whole first, so that one the canvas could not show is refused now, and takes no room in the store, rather
/// than shown broken later.
fn keep_carried(store: &Store, content: &Content) -> Result<HeldContent, Failure> {
    let stored = content.stored()?;
    let size = count(stored.len());
    Ok(match content {
        Content::Text { .. } => HeldContent::Text {
            hash: store.put(&stored)?.into(),
            size,
        },
        Content::Markdown { .. } => HeldContent::Markdown {
            hash: store.put(&stored)?.into(),
            size,
        },
        Content::Image { image, alt } => {
            let (format, width, height) =
                dimensions_of(&ContentHash::of(image.as_slice()), image.as_slice())?;
            HeldContent::Image {
                hash: store.put(&stored)?.into(),
                format,
                size,
                width,
                height,
                alt: alt.clone(),
            }
        }
        Content::Table { columns, rows } => HeldContent::Table {
            hash: store.put(&stored)?.into(),
            size,
            columns: columns.clone(),
            rows: count(rows.len()),
        },
        // None comes here: `keep` holds a control as it was put, and `stored` above refuses one.
        Content::Control(control) => {
            return Err(Failure::new(
                Code::Internal,
                format!(
                    "a {} came to be kept as a content an item carries, and a control holds none",
                    control.kind()
                ),
                "this is a bug in the canvas: report it with the command",
            ));
        }
        // None comes here: `keep` reads a content named by its hash from the store, and `stored` above refuses one.
        Content::Stored { hash, .. } => {
            return Err(Failure::new(
                Code::Internal,
                format!(
                    "the content `{hash}`, named by its hash, came to be kept as one an item carries"
                ),
                "this is a bug in the canvas: report it with the command",
            ));
        }
    })
}

/// Describes a content the store holds, named by its hash, as the board will hold it as `kind`, once its bytes are
/// read back and checked as a put of the kind checks them: a text's UTF-8, an image decoded whole, a table read with
/// its caps. An image has no words yet: they are the item's ([`ReadBack::content`]). Nothing is written: a put keeps
/// nothing it has not checked, but `content_put` keeps bytes of any kind, and only the item says what they are.
fn from_store(store: &Store, kind: Kind, hash: &ContentHash) -> Result<HeldContent, Failure> {
    let bytes = store
        .get(hash.as_str())
        .map_err(|error| not_in_store(hash, &error))?;
    let size = count(bytes.len());
    if bytes.len() > MAX_CONTENT_BYTES {
        return Err(Failure::new(
            Code::TooLarge,
            format!(
                "the content `{hash}` holds {} bytes, past the cap of {MAX_CONTENT_BYTES}",
                bytes.len()
            ),
            "show less at once: scale an image down, or split a text or a table over several items",
        ));
    }
    let hash_text = hash.to_string();
    Ok(match kind {
        // None comes here: a control has no `hash` to name a content by, as it holds none.
        Kind::Button | Kind::Toggle | Kind::Choice | Kind::Slider | Kind::Number | Kind::Field => {
            return Err(Failure::new(
                Code::Internal,
                format!(
                    "a {} came to be read from the store, and a control holds no content",
                    kind.name()
                ),
                "this is a bug in the canvas: report it with the command",
            ));
        }
        Kind::Text | Kind::Markdown => {
            if let Err(error) = std::str::from_utf8(&bytes) {
                return Err(Failure::new(
                    Code::BadContent,
                    format!(
                        "the content `{hash}` is not UTF-8, and a {} is UTF-8 text: {error}",
                        kind.name()
                    ),
                    "name it as the kind it is, or put the text as UTF-8 with `canvas content put`",
                ));
            }
            if kind == Kind::Text {
                HeldContent::Text {
                    hash: hash_text,
                    size,
                }
            } else {
                HeldContent::Markdown {
                    hash: hash_text,
                    size,
                }
            }
        }
        Kind::Image => {
            let (format, width, height) = dimensions_of(hash, &bytes)?;
            HeldContent::Image {
                hash: hash_text,
                format,
                size,
                width,
                height,
                alt: None,
            }
        }
        Kind::Table => {
            let table = read_table(&bytes)?;
            HeldContent::Table {
                hash: hash_text,
                size,
                columns: table.columns,
                rows: count(table.rows.len()),
            }
        }
    })
}

/// The failure for a content the store could not give back.
fn not_in_store(hash: &ContentHash, error: &io::Error) -> Failure {
    match error.kind() {
        io::ErrorKind::NotFound => Failure::new(
            Code::NoSuchContent,
            format!("the canvas's store has no content `{hash}`"),
            "put it first: `canvas content put` keeps a content and prints its hash, and `canvas content has` says \
             which hashes the store lacks",
        ),
        io::ErrorKind::InvalidData => Failure::new(
            Code::NoSuchContent,
            format!("the canvas's store holds only a spoiled copy of `{hash}`"),
            "put the content again with `canvas content put`, which mends the copy",
        ),
        _ => Failure::new(
            Code::Io,
            format!("the canvas could not read `{hash}` from its store: {error}"),
            "check the disk; the canvas's log may say more",
        ),
    }
}

/// An image's format and size, from the file decoded whole. Only its size is kept: the pixels go before a put waits
/// its turn at the store.
fn dimensions(file: &[u8]) -> Result<ImageFacts, Failure> {
    decode(file).map(|(format, decoded)| (format, decoded.width(), decoded.height()))
}

/// The format and size of the image `file`, whose content's hash is `hash`: as a decode found them before for the
/// same content ([`IMAGE_FACTS`]), or as [`dimensions`] finds them now, which are then remembered. Nothing is held
/// while it decodes.
fn dimensions_of(hash: &ContentHash, file: &[u8]) -> Result<ImageFacts, Failure> {
    let facts = || IMAGE_FACTS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(found) = facts().get(hash).copied() {
        return Ok(found);
    }
    let found = dimensions(file)?;
    let mut remembered = facts();
    if remembered.len() >= FACTS_KEPT {
        remembered.clear();
    }
    remembered.insert(hash.clone(), found);
    Ok(found)
}

/// A count as the protocol carries it.
fn count(number: usize) -> u64 {
    u64::try_from(number).unwrap_or(u64::MAX)
}

/// Decodes a PNG or JPEG file whole, within [`MAX_IMAGE_SIDE`] and [`MAX_IMAGE_PIXELS`], which are checked from its
/// header before any pixel is unpacked, and at most [`DECODES_AT_ONCE`] at a time.
pub fn decode(file: &[u8]) -> Result<(ImageFormat, DynamicImage), Failure> {
    let format = ImageFormat::sniff(file).ok_or_else(|| {
        Failure::new(
            Code::BadContent,
            "the image is neither a PNG nor a JPEG",
            "convert it to PNG or JPEG first",
        )
    })?;
    let file = match format {
        ImageFormat::Png => without_profile(file),
        ImageFormat::Jpeg => Cow::Borrowed(file),
    };
    let reader = || {
        let mut reader = ImageReader::with_format(
            Cursor::new(file.as_ref()),
            match format {
                ImageFormat::Png => image::ImageFormat::Png,
                ImageFormat::Jpeg => image::ImageFormat::Jpeg,
            },
        );
        let mut limits = Limits::default();
        limits.max_image_width = Some(MAX_IMAGE_SIDE);
        limits.max_image_height = Some(MAX_IMAGE_SIDE);
        reader.limits(limits);
        reader
    };
    let broken = |error: image::ImageError| match error {
        image::ImageError::Limits(_) => too_large(format!(
            "the image is past what the canvas unpacks: {error}"
        )),
        _ => Failure::new(
            Code::BadContent,
            format!("the image does not decode: {error}"),
            "check that the file is a whole PNG or JPEG; open it in an image viewer, or export it again",
        ),
    };
    let (width, height) = reader().into_dimensions().map_err(broken)?;
    if u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return Err(too_large(format!(
            "the image has {width}x{height} pixels, past the {MAX_IMAGE_PIXELS} the canvas unpacks"
        )));
    }
    let _turn = Turn::take();
    Ok((format, reader().decode().map_err(broken)?))
}

/// A PNG file without its colour profile, its `iCCP` chunk. The canvas draws no profile, and the decoder would
/// unpack one whole, however large it unpacks, before it reads the image's size. A file without one comes back as it
/// is; a chunk cut short ends the file, and the decoder says what is wrong with it.
fn without_profile(file: &[u8]) -> Cow<'_, [u8]> {
    // Past the signature, each chunk is its data's length, its type, its data, and a CRC of four bytes.
    const SIGNATURE: usize = 8;
    let mut kept: Option<Vec<u8>> = None;
    let mut at = SIGNATURE;
    while let Some(head) = file.get(at..at + 8) {
        let length = usize::try_from(u32::from_be_bytes([head[0], head[1], head[2], head[3]]))
            .unwrap_or(usize::MAX);
        let end = at.saturating_add(12).saturating_add(length).min(file.len());
        if &head[4..] == b"iCCP" {
            kept.get_or_insert_with(|| file[..at].to_vec());
        } else if let Some(kept) = &mut kept {
            kept.extend_from_slice(&file[at..end]);
        }
        at = end;
    }
    match kept {
        Some(mut kept) => {
            kept.extend_from_slice(file.get(at..).unwrap_or_default());
            Cow::Owned(kept)
        }
        None => Cow::Borrowed(file),
    }
}

fn too_large(message: String) -> Failure {
    Failure::new(
        Code::TooLarge,
        message,
        format!(
            "scale the image down to at most {MAX_IMAGE_SIDE} pixels a side and {MAX_IMAGE_PIXELS} pixels in all"
        ),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::control::tests::TestDir;
    use image::{ImageEncoder, Rgba, RgbaImage};
    use symbios_canvas_protocol::{
        Bytes, Cell, Id, MAX_STATE_TEXT_BYTES, MAX_STORE_BYTES, StateValue,
    };

    /// A PNG file of `width` by `height` pixels.
    pub(crate) fn png(width: u32, height: u32) -> Vec<u8> {
        let pixels = RgbaImage::from_pixel(width, height, Rgba([200, 40, 40, 255]));
        let mut file = Vec::new();
        image::codecs::png::PngEncoder::new(&mut file)
            .write_image(
                pixels.as_raw(),
                width,
                height,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        file
    }

    /// The CRC-32 a PNG chunk carries.
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffff_u32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    fn item(id: &str, content: Content) -> Item {
        Item {
            id: Id::new(id).unwrap(),
            title: Some("A title".into()),
            caption: None,
            content,
        }
    }

    #[test]
    fn an_image_is_decoded_once_for_its_content_and_its_facts_are_remembered_by_its_hash() {
        // A size no other test uses, so that its hash is this test's alone.
        let file = png(37, 23);
        let hash = ContentHash::of(&file);

        let first = dimensions_of(&hash, &file).unwrap();
        // The same content again is not decoded: the bytes given with its hash are not even looked at.
        let again = dimensions_of(&hash, b"not an image");
        let other = dimensions_of(&ContentHash::of(b"not an image"), b"not an image");

        assert_eq!(first, (ImageFormat::Png, 37, 23));
        assert_eq!(again.unwrap(), first);
        assert_eq!(other.unwrap_err().code, Code::BadContent);
    }

    #[test]
    fn each_kind_is_kept_in_the_store_and_held_by_its_hash_and_size() {
        let dir = TestDir::new("keep");
        let store = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();
        let file = png(3, 2);

        let text = keep(
            &store,
            &item(
                "note",
                Content::Text {
                    text: "the plan".into(),
                },
            ),
        )
        .unwrap();
        let image = keep(
            &store,
            &item(
                "figure",
                Content::Image {
                    image: Bytes(file.clone()),
                    alt: Some("a red patch".into()),
                },
            ),
        )
        .unwrap();
        let table = keep(
            &store,
            &item(
                "times",
                Content::Table {
                    columns: vec!["build".into()],
                    rows: vec![vec![Cell::Text("0.26.2".into())], vec![Cell::Empty]],
                },
            ),
        )
        .unwrap();

        assert_eq!(text.title.as_deref(), Some("A title"));
        let HeldContent::Text { hash, size } = &text.content else {
            panic!("{text:?}")
        };
        assert_eq!((store.get(hash).unwrap(), *size), (b"the plan".to_vec(), 8));
        let HeldContent::Image {
            hash,
            format,
            size,
            width,
            height,
            alt,
        } = &image.content
        else {
            panic!("{image:?}")
        };
        assert_eq!(store.get(hash).unwrap(), file);
        assert_eq!(
            (*format, *size, *width, *height, alt.as_deref()),
            (
                ImageFormat::Png,
                file.len() as u64,
                3,
                2,
                Some("a red patch")
            )
        );
        let HeldContent::Table {
            hash,
            columns,
            rows,
            ..
        } = &table.content
        else {
            panic!("{table:?}")
        };
        assert_eq!(
            store.get(hash).unwrap(),
            br#"{"columns":["build"],"rows":[["0.26.2"],[null]]}"#
        );
        assert_eq!((columns.clone(), *rows), (vec!["build".to_owned()], 2));
    }

    #[test]
    fn a_content_many_items_of_a_call_name_is_read_back_once_and_one_the_store_lacked_is_looked_for_again()
     {
        let dir = TestDir::new("read-back");
        let store = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();
        let file = png(5, 4);
        let hash = store.put(&file).unwrap();
        let lacking = ContentHash::of(b"carried later");
        let named = |id: &str, kind: Kind, hash: &ContentHash, alt: Option<&str>| {
            item(
                id,
                Content::Stored {
                    kind,
                    hash: hash.clone(),
                    alt: alt.map(str::to_owned),
                },
            )
        };
        let mut read = ReadBack::default();

        let first = keep_reading(
            &store,
            &named("a", Kind::Image, &hash, Some("one")),
            &mut read,
        );
        std::fs::remove_file(dir.join("store").join(hash.as_str())).unwrap();
        // The store no longer has it, but this call has read it already; another call reads it anew.
        let second = keep_reading(
            &store,
            &named("b", Kind::Image, &hash, Some("two")),
            &mut read,
        );
        let another_call = keep(&store, &named("c", Kind::Image, &hash, None));
        let before = keep_reading(&store, &named("d", Kind::Text, &lacking, None), &mut read);
        store.put(b"carried later").unwrap();
        let after = keep_reading(&store, &named("e", Kind::Text, &lacking, None), &mut read);

        let image = |alt: &str| HeldContent::Image {
            hash: hash.to_string(),
            format: ImageFormat::Png,
            size: file.len() as u64,
            width: 5,
            height: 4,
            alt: Some(alt.to_owned()),
        };
        assert_eq!(first.unwrap().content, image("one"));
        assert_eq!(
            second.unwrap().content,
            image("two"),
            "each item has its own words"
        );
        assert_eq!(another_call.unwrap_err().code, Code::NoSuchContent);
        assert_eq!(before.unwrap_err().code, Code::NoSuchContent);
        assert_eq!(
            after.unwrap().content,
            HeldContent::Text {
                hash: lacking.to_string(),
                size: 13
            }
        );
    }

    #[test]
    fn an_image_that_does_not_decode_is_refused_and_takes_no_room() {
        let dir = TestDir::new("keep-broken");
        let store = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();
        let mut cut = png(40, 40);
        cut.truncate(cut.len() / 2);

        let failure = keep(
            &store,
            &item(
                "figure",
                Content::Image {
                    image: Bytes(cut),
                    alt: None,
                },
            ),
        )
        .unwrap_err();

        assert_eq!(failure.code, Code::BadContent);
        assert!(
            failure.message.starts_with("the image does not decode"),
            "{}",
            failure.message
        );
        assert_eq!(store.held(), 0);
    }

    /// An item of `kind` that names the content `hash`, with `alt` for an image.
    fn by_hash(kind: Kind, hash: &ContentHash, alt: Option<&str>) -> Item {
        item(
            "named",
            Content::Stored {
                kind,
                hash: hash.clone(),
                alt: alt.map(str::to_owned),
            },
        )
    }

    #[test]
    fn a_content_named_by_its_hash_is_read_from_the_store_and_held_as_a_put_of_it_would_be() {
        let dir = TestDir::new("keep-by-hash");
        let store = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();
        let file = png(3, 2);
        let table = Content::Table {
            columns: vec!["build".into()],
            rows: vec![vec![Cell::Text("0.26.2".into())], vec![Cell::Empty]],
        };
        let carried = [
            item(
                "a",
                Content::Text {
                    text: "the plan".into(),
                },
            ),
            item(
                "b",
                Content::Markdown {
                    markdown: "# The plan".into(),
                },
            ),
            item(
                "c",
                Content::Image {
                    image: Bytes(file.clone()),
                    alt: Some("a red patch".into()),
                },
            ),
            item("d", table.clone()),
        ];

        for put in carried {
            let held = keep(&store, &put).unwrap();
            let hash = store.put(&put.content.stored().unwrap()).unwrap();
            let alt = match &put.content {
                Content::Image { alt, .. } => alt.as_deref(),
                _ => None,
            };
            let kind = Kind::named(put.content.kind()).unwrap();
            let named = keep(&store, &by_hash(kind, &hash, alt)).unwrap();
            assert_eq!(named.content, held.content, "a {}", put.content.kind());
        }
        assert_eq!(
            store.held(),
            [8, 10, file.len(), table.stored().unwrap().len()]
                .iter()
                .sum::<usize>() as u64,
            "nothing was kept twice"
        );
    }

    #[test]
    fn a_content_named_by_a_hash_the_store_lacks_or_spoiled_or_of_another_kind_is_refused() {
        let dir = TestDir::new("keep-by-hash-refused");
        let store = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();
        let text = store.put(b"not a picture").unwrap();
        let latin1 = store.put(b"caf\xe9").unwrap();
        let csv = store.put(b"build,seconds\n0.26.2,41\n").unwrap();
        let spoiled = store.put(b"the plan").unwrap();
        std::fs::write(store.dir().join(spoiled.as_str()), b"the plaN").unwrap();

        let refused =
            |kind, hash: &ContentHash| keep(&store, &by_hash(kind, hash, None)).unwrap_err();

        let lacking = refused(Kind::Text, &ContentHash::of(b"never put"));
        assert_eq!(lacking.code, Code::NoSuchContent);
        assert!(
            lacking.hint.contains("canvas content put"),
            "{}",
            lacking.hint
        );
        let spoiled = refused(Kind::Text, &spoiled);
        assert_eq!(spoiled.code, Code::NoSuchContent);
        assert!(spoiled.message.contains("spoiled"), "{}", spoiled.message);
        assert_eq!(refused(Kind::Image, &text).code, Code::BadContent);
        let not_utf8 = refused(Kind::Markdown, &latin1);
        assert_eq!(not_utf8.code, Code::BadContent);
        assert!(
            not_utf8.message.contains("not UTF-8"),
            "{}",
            not_utf8.message
        );
        let not_a_table = refused(Kind::Table, &csv);
        assert_eq!(not_a_table.code, Code::BadContent);
        assert!(
            not_a_table.message.contains("not a table"),
            "{}",
            not_a_table.message
        );
    }

    #[test]
    fn an_image_past_the_limits_is_refused_from_its_header() {
        // A PNG's header names its size: one that claims more pixels than the canvas unpacks is refused before any
        // pixel is read.
        let mut wide = png(1, 1);
        // The IHDR chunk's width and height follow the signature, the chunk's length and its type; its CRC, over
        // its type and its data, follows them.
        wide[16..20].copy_from_slice(&MAX_IMAGE_SIDE.to_be_bytes());
        wide[20..24].copy_from_slice(&MAX_IMAGE_SIDE.to_be_bytes());
        let crc = crc32(&wide[12..29]);
        wide[29..33].copy_from_slice(&crc.to_be_bytes());

        let failure = decode(&wide).unwrap_err();

        assert_eq!(failure.code, Code::TooLarge, "{}", failure.message);
        assert!(
            failure.hint.contains("scale the image down"),
            "{}",
            failure.hint
        );
    }

    #[test]
    fn a_pngs_colour_profile_is_dropped_before_it_is_decoded() {
        let plain = png(3, 2);
        // An iCCP chunk after the IHDR, which ends 33 bytes in: a profile's name, a nul, the compression method, and
        // its compressed data.
        let data = b"profile\0\0\x78\x9c\x03\x00\x00\x00\x00\x01";
        let mut chunk = (data.len() as u32).to_be_bytes().to_vec();
        chunk.extend_from_slice(b"iCCP");
        chunk.extend_from_slice(data);
        chunk.extend_from_slice(&crc32(&chunk[4..]).to_be_bytes());
        let with_profile = [&plain[..33], &chunk, &plain[33..]].concat();

        let dropped = without_profile(&with_profile);
        let decoded = decode(&with_profile).unwrap().1;

        assert!(matches!(dropped, Cow::Owned(_)));
        assert_eq!(dropped.as_ref(), plain.as_slice());
        assert!(
            matches!(without_profile(&plain), Cow::Borrowed(_)),
            "a file without one is not copied"
        );
        assert!(
            matches!(without_profile(&plain[..20]), Cow::Borrowed(_)),
            "a cut file is left to the decoder"
        );
        assert_eq!((decoded.width(), decoded.height()), (3, 2));
    }

    #[test]
    fn no_more_images_than_allowed_decode_at_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NOW: AtomicUsize = AtomicUsize::new(0);
        static MOST: AtomicUsize = AtomicUsize::new(0);

        let threads: Vec<_> = (0..DECODES_AT_ONCE * 3)
            .map(|_| {
                std::thread::spawn(|| {
                    let _turn = Turn::take();
                    let now = NOW.fetch_add(1, Ordering::SeqCst) + 1;
                    MOST.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    NOW.fetch_sub(1, Ordering::SeqCst);
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }

        let most = MOST.load(Ordering::SeqCst);
        assert!(
            (1..=DECODES_AT_ONCE).contains(&most),
            "{most} decoded at once"
        );
    }

    #[test]
    fn a_document_is_kept_whole_or_refused_with_every_problem_in_its_place() {
        let dir = TestDir::new("items-document");
        let store = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();
        let text = |id: &str, text: &str| item(id, Content::Text { text: text.into() });
        let layout = |wire: serde_json::Value| -> Node { serde_json::from_value(wire).unwrap() };
        let lacking = ContentHash::of(b"never put");

        let kept = keep_document(
            &store,
            Some("The plan"),
            &[text("a", "one"), text("b", "two")],
            Some(&layout(
                serde_json::json!({"row": [{"item": "a"}, {"item": "b"}]}),
            )),
            &State::from([(
                Id::new("bpm").unwrap(),
                symbios_canvas_protocol::StateValue::Number(90.0),
            )]),
        )
        .unwrap();
        let refused = keep_document(
            &store,
            Some(&"t".repeat(symbios_canvas_protocol::MAX_LABEL_BYTES + 1)),
            &[
                text("a", "one"),
                by_hash(Kind::Image, &lacking, None),
                text("a", "again"),
                item(
                    "broken",
                    Content::Image {
                        image: Bytes(b"not an image".to_vec()),
                        alt: None,
                    },
                ),
            ],
            Some(&layout(serde_json::json!(
                {"row": [{"item": "a"}, {"item": "ghost"}, {"column": [{"item": "spirit"}]}]}
            ))),
            &State::from([(
                Id::new("key").unwrap(),
                symbios_canvas_protocol::StateValue::Text(
                    "w".repeat(symbios_canvas_protocol::MAX_STATE_TEXT_BYTES + 1),
                ),
            )]),
        )
        .unwrap_err();

        let ids: Vec<&str> = kept.iter().map(|held| held.id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!(refused.code, Code::BadDocument);
        let found: Vec<(&str, Option<&str>, Code)> = refused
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
                ("items[1]", Some("named"), Code::NoSuchContent),
                ("items[2]", Some("a"), Code::BadDocument),
                ("items[3]", Some("broken"), Code::BadContent),
                ("layout", None, Code::BadLayout),
                ("layout", None, Code::BadLayout),
                ("state.key", None, Code::TooLarge),
            ]
        );
        assert!(
            refused.problems[2].message.contains("items[0]"),
            "{}",
            refused.problems[2].message
        );
        assert!(
            refused.problems[4].message.contains("`ghost`")
                && refused.problems[5].message.contains("`spirit`"),
            "{:?}",
            refused.problems
        );
    }

    #[test]
    fn a_documents_controls_are_held_as_put_and_each_shows_a_value_its_state_declares_after_the_other_problems()
     {
        let dir = TestDir::new("items-document-controls");
        let store = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();
        let control = |id: &str, wire: &serde_json::Value| {
            item(id, serde_json::from_value(wire.clone()).unwrap())
        };
        let name = |name: &str| Id::new(name).unwrap();
        let tempo =
            serde_json::json!({"kind": "slider", "value": "bpm", "min": 40, "max": 200, "step": 5});
        let bpm = (name("bpm"), StateValue::Number(90.0));

        let kept = keep_document(
            &store,
            None,
            &[control("tempo", &tempo)],
            None,
            &State::from([bpm.clone()]),
        )
        .unwrap();
        let refused = keep_document(
            &store,
            None,
            &[
                control(
                    "go",
                    &serde_json::json!({"kind": "button", "label": "Go", "value": "presses"}),
                ),
                control(
                    "broken",
                    &serde_json::json!({"kind": "slider", "value": "bpm", "min": 5, "max": 5}),
                ),
                control(
                    "loop",
                    &serde_json::json!({"kind": "toggle", "value": "key"}),
                ),
                control("tempo", &tempo),
            ],
            None,
            &State::from([
                bpm,
                (
                    name("key"),
                    StateValue::Text("w".repeat(MAX_STATE_TEXT_BYTES + 1)),
                ),
            ]),
        )
        .unwrap_err();

        assert_eq!(kept.len(), 1);
        assert!(matches!(kept[0].content, HeldContent::Control(_)));
        assert_eq!(
            serde_json::to_value(&kept[0].content).unwrap(),
            tempo,
            "a control is held as it was put"
        );
        let found: Vec<(&str, Option<&str>, Code)> = refused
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
                ("items[1]", Some("broken"), Code::BadContent),
                ("state.key", None, Code::TooLarge),
                ("items[0].content.value", Some("go"), Code::NoSuchState),
                ("items[2].content.value", Some("loop"), Code::BadDocument),
            ]
        );
        assert_eq!(
            refused.problems[3].message,
            "the toggle control shows `key`, which is text, and a toggle control shows true or false"
        );
    }

    #[test]
    fn too_many_items_are_not_read_and_a_full_store_ends_a_document_as_the_canvas_failing() {
        let dir = TestDir::new("items-document-limits");
        let store = Store::open(&dir.join("store"), 4).unwrap();
        let many: Vec<Item> = (0..=MAX_BOARD_ITEMS)
            .map(|number| {
                item(
                    &format!("i{number}"),
                    Content::Text {
                        text: "far more than the store takes".into(),
                    },
                )
            })
            .collect();

        let too_many = keep_document(&store, None, &many, None, &State::new()).unwrap_err();
        let full = keep_document(&store, None, &many[..1], None, &State::new()).unwrap_err();

        assert_eq!(too_many.code, Code::BadDocument);
        let problem = &too_many.problems[..];
        assert_eq!(problem.len(), 1, "{problem:?}");
        assert_eq!(
            (problem[0].at.as_str(), problem[0].code),
            ("items", Code::TooLarge)
        );
        assert_eq!(store.held(), 0, "none of them was read");
        assert_eq!(full.code, Code::StoreFull);
        assert!(full.problems.is_empty());
    }
}
