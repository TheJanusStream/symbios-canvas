//! `canvas show`: files on a board in one short command, one item each, of the kind the file's name says, or its
//! first bytes when the name says none.

use std::collections::HashSet;
use std::fs::File;
use std::io::Read as _;
use std::path::Path;

use serde_json::{Map, Value, json};
use symbios_canvas_protocol::{Code, Failure, Id, ImageFormat, Kind};

use super::Written;
use crate::commands::{SESSION, SNAPSHOT};
use crate::words::{Takes, Words, id};

/// What `canvas show` takes.
pub const TAKES: Takes = Takes {
    name: "show",
    usage: "canvas show <file>... [--board <board>] [--title <title>] [--snapshot <path>] [--session <session>]",
    arguments: &["<file>..."],
    values: &["board", "title", SNAPSHOT, SESSION],
    flags: &[],
};

/// What `canvas show` does, as `canvas help` says it.
pub const DOES: &str = "put files on a board in one short command, one item each, in their order, of the kind the \
                        file's extension says, whatever its case: .md and .markdown Markdown; .png, .jpg and .jpeg \
                        an image, and .gif, .webp, .bmp, .tif, .tiff and .svg too, which the canvas refuses with \
                        what to do, as it shows PNG and JPEG alone; .csv a table. A file of any other name, or of \
                        none (a name that starts with . and has no other . has no extension), is an image when it \
                        starts as a PNG or a JPEG does, and text when not. An item's id is its file's name without \
                        the extension, each run of characters other than ASCII letters, digits and _ made one -, \
                        from its first letter or digit and without a - at its end (`file` when no letter or digit \
                        is left), cut to 64 characters; an id an earlier file took gets -2, -3 and so on, cut \
                        shorter to leave room. Its title is the file's name. A file whose name starts with - is \
                        named ./-name. The board, `show` unless --board names another, becomes those files and \
                        nothing else, as `board apply` makes a board what a document says, with --title as its \
                        title, and its tab comes to the front inside the canvas. The answer adds `files`: each \
                        file, with its item's id and kind; with --snapshot <path>, the board is drawn to that file \
                        once it is applied and the answer adds `snapshot` too, as for `board apply`. A file is sent \
                        only when the canvas's store lacks it, so the same files again send none and make no \
                        revision; a file with a problem changes nothing: the failure, `bad_document`, lists each \
                        problem at its file's item";

/// An example of `canvas show`, as a shell takes it.
pub const EXAMPLE: &str = "canvas show notes.md plot.png";

/// The board `canvas show` puts its files on when `--board` names none.
pub const BOARD: &str = "show";

/// The board `canvas show` applies: the one `--board` names, or [`BOARD`].
pub fn board(words: &Words) -> Result<Id, Failure> {
    id("board", words.value("board").unwrap_or(BOARD))
}

/// What `canvas show` writes from its words: one item per file, in their order, of the kind [`kind_of`] picks, with
/// the id [`item_id`] makes of the file's name and that name as its title, its content read from the path as it is
/// given; `--title` as the board's title, when it is given; the board's tab brought to the front; and `files` added
/// to the answer, each file with its item's id and kind.
pub fn write(words: &Words) -> Result<Written, Failure> {
    let mut taken = HashSet::new();
    let (mut items, mut files) = (Vec::new(), Vec::new());
    for file in words.arguments_from(0) {
        let path = Path::new(file);
        let kind = kind_of(path).name();
        let item = item_id(path, &mut taken)?;
        // The name the person knows the file by: the path's last part, or the whole word when it has none.
        let name = path
            .file_name()
            .map_or_else(|| file.clone(), |name| name.to_string_lossy().into_owned());
        items.push(json!({"id": item, "title": name, "content": {"kind": kind, "file": file}}));
        files.push(json!({"file": file, "item": item, "kind": kind}));
    }
    let mut document = Map::new();
    if let Some(title) = words.value("title") {
        document.insert("title".to_owned(), json!(title));
    }
    document.insert("items".to_owned(), Value::Array(items));
    Ok(Written {
        document: Value::Object(document),
        show: true,
        adds: Map::from_iter([("files".to_owned(), Value::Array(files))]),
    })
}

/// The kind the file at `path` is shown as: by its name's extension, whatever its case, `.md` and `.markdown`
/// Markdown, `.png`, `.jpg` and `.jpeg` an image, and so `.gif`, `.webp`, `.bmp`, `.tif`, `.tiff` and `.svg`, which the
/// canvas refuses with what to do, as it shows PNG and JPEG alone, and `.csv` a table; for any other name by its
/// first bytes, an image when they are a PNG's or a JPEG's, and text when they are not or cannot be read, which
/// reading the document then says.
pub fn kind_of(path: &Path) -> Kind {
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase());
    match extension.as_deref() {
        Some("md" | "markdown") => Kind::Markdown,
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "svg") => {
            Kind::Image
        }
        Some("csv") => Kind::Table,
        _ if starts_as_an_image(path) => Kind::Image,
        _ => Kind::Text,
    }
}

/// Whether the file at `path` starts as an image the canvas shows does, a PNG or a JPEG ([`ImageFormat::sniff`]). Only
/// a file on disk is opened to tell: a pipe would give its first bytes to the telling and none to the reading, and
/// one no process writes to would keep the command waiting.
fn starts_as_an_image(path: &Path) -> bool {
    if !std::fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
        return false;
    }
    // A PNG's signature, the longer of the two, is 8 bytes.
    let mut head = Vec::with_capacity(8);
    let read = File::open(path).and_then(|file| file.take(8).read_to_end(&mut head));
    read.is_ok() && ImageFormat::sniff(&head).is_some()
}

/// The id of the item for the file at `path`, given that `taken` holds the ids of the files before it, to which it
/// is added: the file's name without its extension, each run of characters other than ASCII letters, digits and `_`
/// made one `-`, from its first letter or digit and without a `-` at its end, or `file` when no letter or digit is
/// left; cut to the most an id holds; and when an earlier file took that id, the same with `-2`, `-3` and so on, cut
/// to leave room for them.
fn item_id(path: &Path, taken: &mut HashSet<String>) -> Result<Id, Failure> {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy())
        .unwrap_or_default();
    let mut made = String::with_capacity(stem.len());
    for character in stem.chars() {
        if character.is_ascii_alphanumeric() || character == '_' {
            made.push(character);
        } else if !made.ends_with('-') {
            made.push('-');
        }
    }
    let made = made
        .trim_start_matches(|character: char| !character.is_ascii_alphanumeric())
        .trim_end_matches('-');
    let made = if made.is_empty() { "file" } else { made };
    let mut number = 1;
    loop {
        let after = if number == 1 {
            String::new()
        } else {
            format!("-{number}")
        };
        // Every character is ASCII by now, so a cut at any byte falls between two characters.
        let kept = made[..made.len().min(Id::MAX_LEN - after.len())].trim_end_matches('-');
        let name = format!("{kept}{after}");
        if taken.insert(name.clone()) {
            return Id::new(name).map_err(|error| Failure {
                code: Code::Internal,
                hint: "this is a bug in the command line: report it with the command".to_owned(),
                ..Failure::from(error)
            });
        }
        number += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::TestDir;

    /// `line` read as `canvas show` reads its words.
    fn words(line: &[&str]) -> Words {
        let line: Vec<String> = line.iter().map(|word| (*word).to_owned()).collect();
        Words::read(&TAKES, &line).unwrap()
    }

    #[test]
    fn notes_and_a_plot_are_one_item_each_on_the_board_show_which_comes_to_the_front() {
        let line = words(&["notes.md", "plot.png"]);
        let written = write(&line).unwrap();

        assert_eq!(board(&line), Ok(Id::new("show").unwrap()));
        assert_eq!(
            written.document,
            json!({"items": [
                {"id": "notes", "title": "notes.md", "content": {"kind": "markdown", "file": "notes.md"}},
                {"id": "plot", "title": "plot.png", "content": {"kind": "image", "file": "plot.png"}}
            ]})
        );
        assert!(written.show);
        assert_eq!(
            Value::Object(written.adds),
            json!({"files": [
                {"file": "notes.md", "item": "notes", "kind": "markdown"},
                {"file": "plot.png", "item": "plot", "kind": "image"}
            ]})
        );
    }

    #[test]
    fn the_board_and_its_title_are_the_ones_the_words_name_and_a_path_is_kept_as_it_is_given() {
        let line = words(&[
            "../results/Times.CSV",
            "--board",
            "review",
            "--title",
            "The review",
        ]);
        let written = write(&line).unwrap();
        let refused = board(&words(&["notes.md", "--board", "a/b"])).unwrap_err();

        assert_eq!(board(&line), Ok(Id::new("review").unwrap()));
        assert_eq!(
            written.document,
            json!({"title": "The review", "items": [
                {"id": "Times", "title": "Times.CSV", "content": {"kind": "table", "file": "../results/Times.CSV"}}
            ]})
        );
        assert_eq!(refused.code, Code::BadId);
        assert!(
            refused.message.starts_with("the board `a/b` is not an id"),
            "{}",
            refused.message
        );
    }

    #[test]
    fn a_file_is_the_kind_its_name_says_or_else_the_kind_its_first_bytes_say() {
        let dir = TestDir::new("show-kinds");
        let file = |name: &str, bytes: &[u8]| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let png = b"\x89PNG\r\n\x1a\nthe rest";
        let jpeg = b"\xff\xd8\xff\xe0the rest";
        let cases = [
            (file("a.MD", b"# A"), Kind::Markdown),
            (file("b.markdown", b"# B"), Kind::Markdown),
            (file("c.JPG", jpeg), Kind::Image),
            (file("d.jpeg", jpeg), Kind::Image),
            // The name decides when it names a kind: what the file holds is then checked as that kind, and an image
            // the canvas does not show is refused as an image, saying so.
            (file("e.png", b"not an image"), Kind::Image),
            (file("anim.gif", b"GIF89a"), Kind::Image),
            (file("diagram.SVG", b"<svg/>"), Kind::Image),
            (file("photo.webp", b"RIFF"), Kind::Image),
            (file("f.Csv", b"a,b\n1,2\n"), Kind::Table),
            (file("g.txt", png), Kind::Image),
            (file("h", jpeg), Kind::Image),
            (file("i", b"plain words"), Kind::Text),
            (
                file("j.json", b"{\"columns\": [\"a\"], \"rows\": []}"),
                Kind::Text,
            ),
            (file("k", b"\x89PN"), Kind::Text),
            (dir.join("missing"), Kind::Text),
            (dir.to_path_buf(), Kind::Text),
        ];

        for (path, kind) in cases {
            assert_eq!(kind_of(&path), kind, "{}", path.display());
        }
    }

    #[test]
    fn a_pipe_is_not_opened_to_tell_its_kind() {
        use std::sync::mpsc;
        use std::time::Duration;

        let dir = TestDir::new("show-pipe");
        let pipe = dir.join("pipe");
        let made = std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap();
        assert!(made.success());
        // No process writes to the pipe: opening it would wait for one for ever, so the kind is told on a thread,
        // and waited for a while.
        let (told, kind) = mpsc::channel();
        let telling = pipe.clone();
        std::thread::spawn(move || told.send(kind_of(&telling)).unwrap());

        assert_eq!(kind.recv_timeout(Duration::from_secs(10)), Ok(Kind::Text));
    }

    #[test]
    fn each_file_gets_an_id_of_its_own_made_of_its_name() {
        let long = "x".repeat(70);
        let at_most = "y".repeat(64);
        let mut taken = HashSet::new();
        let ids: Vec<String> = [
            "notes.md",
            "plot.png",
            "plot.csv",
            "other/notes.md",
            "My Notes (2).md",
            "a - b.txt",
            ".hidden.md",
            "_under_score_.txt",
            "./-dash-.txt",
            "archive.tar.gz",
            "日本語.txt",
            "...",
            "/",
            &format!("{long}.txt"),
            &format!("{long}.md"),
            &format!("{at_most}.txt"),
            &format!("{at_most}.md"),
            "ﬁle.md",
        ]
        .iter()
        .map(|name| item_id(Path::new(name), &mut taken).unwrap().to_string())
        .collect();

        assert_eq!(
            ids,
            [
                "notes".to_owned(),
                "plot".to_owned(),
                "plot-2".to_owned(),
                "notes-2".to_owned(),
                "My-Notes-2".to_owned(),
                "a-b".to_owned(),
                "hidden".to_owned(),
                "under_score_".to_owned(),
                "dash".to_owned(),
                "archive-tar".to_owned(),
                "file".to_owned(),
                "file-2".to_owned(),
                "file-3".to_owned(),
                "x".repeat(64),
                format!("{}-2", "x".repeat(62)),
                "y".repeat(64),
                format!("{}-2", "y".repeat(62)),
                "le".to_owned(),
            ]
        );
    }
}
