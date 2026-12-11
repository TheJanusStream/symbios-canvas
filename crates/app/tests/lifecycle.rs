//! The canvas's life, end to end: the command line's `start`, `status`, `stop` and `restart` against the real app,
//! run without a window (`CANVAS_HEADLESS=1`), so that a test never opens one on the desktop it runs on.
//!
//! One test looks at pixels: its canvas renders without a window (`CANVAS_HEADLESS=render`), on the GPU, or on CI on
//! Mesa's software Vulkan, and what its snapshots show is checked against what its board holds. On this machine they
//! are held against goldens too, as symbios-avatar holds its own (`docs/instruments.md` there, "Goldens"): kept in
//! `crates/app/tests/golden/`, which git ignores, and never committed (owner, 2026-12-10). Bless them on the tree as
//! it was before a change, check after, and read the numbers rather than the verdict:
//!
//! ```sh
//! CANVAS_GOLDEN=bless cargo test --offline -p symbios-canvas --test lifecycle snapshots_ -- --nocapture
//! cargo test --offline -p symbios-canvas --test lifecycle snapshots_ -- --nocapture
//! ```
//!
//! With no golden, as on a fresh clone or on CI, there is nothing to hold them against, and the test says so on
//! stderr, which `--nocapture` shows. A test that fails keeps its place, the pictures and the canvas's log in it, and
//! says where.

use std::cell::RefCell;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use symbios_canvas_cli::{Env, Output, client, run};
use symbios_canvas_protocol::{
    Answer, Call, Code, Id, PROTOCOL_VERSION, Request, describe, lock_holder, lock_path,
};

/// The app this package builds.
const APP: &str = env!("CARGO_BIN_EXE_symbios-canvas");

/// A test's own place: a directory for the socket, the state and the data, and the canvases it started, which are
/// ended when the test ends, passed or failed, so that none is left running.
struct Place {
    dir: PathBuf,
    pids: RefCell<Vec<u32>>,
    /// What `CANVAS_HEADLESS` says to the canvases started here: `1`, or `render` for pixels.
    headless: &'static str,
}

impl Place {
    fn new(name: &str) -> Self {
        Self::headless(name, "1")
    }

    /// A place whose canvases render without a window (`CANVAS_HEADLESS=render`), so that their snapshots can be
    /// looked at.
    fn rendering(name: &str) -> Self {
        Self::headless(name, "render")
    }

    fn headless(name: &str, headless: &'static str) -> Self {
        let dir = std::env::temp_dir().join(format!("scl-{name}-{}", std::process::id()));
        // INTENTIONAL: usually there is nothing to remove.
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self {
            dir,
            pids: RefCell::new(Vec::new()),
            headless,
        }
    }

    /// The variables of a command line, and of the canvas it starts: no window, and everything in this place.
    fn vars(&self) -> Vec<(&'static str, OsString)> {
        vec![
            ("CANVAS_SOCKET", self.socket().into_os_string()),
            ("CANVAS_APP", APP.into()),
            ("CANVAS_HEADLESS", self.headless.into()),
            ("XDG_STATE_HOME", self.dir.join("state").into_os_string()),
            ("XDG_DATA_HOME", self.dir.join("data").into_os_string()),
            ("RUST_LOG", "info".into()),
        ]
    }

    fn socket(&self) -> PathBuf {
        self.dir.join("c.sock")
    }

    fn state(&self) -> PathBuf {
        self.dir.join("state").join("symbios-canvas")
    }

    /// Runs one command line here.
    fn run(&self, line: &[&str]) -> Output {
        self.run_with_input(line, b"")
    }

    /// Runs one command line here, with `input` on its stdin.
    fn run_with_input(&self, line: &[&str], input: &[u8]) -> Output {
        let args: Vec<String> = line.iter().map(|word| (*word).to_owned()).collect();
        run(&args, &Env::new(self.vars(), None).with_input(input))
    }

    /// The canvas's store of contents.
    fn store(&self) -> PathBuf {
        self.dir.join("data").join("symbios-canvas").join("store")
    }

    /// Notes a canvas to end when the test ends.
    fn watch(&self, pid: u32) {
        self.pids.borrow_mut().push(pid);
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        // INTENTIONAL: best effort, on the way out of a test that may have failed half way.
        let _ = self.run(&["stop"]);
        for pid in self.pids.borrow().iter().filter(|pid| alive(**pid)) {
            let _ = Command::new("kill")
                .arg("-KILL")
                .arg(pid.to_string())
                .status();
        }
        if thread::panicking() {
            eprintln!(
                "the test failed; its place is kept, the canvas's log and any pictures in it: {}",
                self.dir.display()
            );
        } else {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

/// Whether the process `pid` runs: there, and not a zombie waiting for this test, its parent, to collect it.
fn alive(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit(')')
            .next()
            .is_some_and(|rest| !rest.trim_start().starts_with('Z'))
    })
}

/// Whether the process `pid` ends within a few seconds. A canvas lets go of its lock a moment before its process
/// has ended, so a test that has seen the lock free waits that moment out.
fn ends(pid: u32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(pid) {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
    true
}

fn result(output: &Output) -> &Value {
    match output.answer() {
        Answer::Done(result) => result,
        Answer::Failed(failure) => panic!("failed: {failure:?}"),
    }
}

fn code(output: &Output) -> Code {
    match output.answer() {
        Answer::Failed(failure) => failure.code,
        Answer::Done(result) => panic!("done: {result}"),
    }
}

fn pid(result: &Value) -> u32 {
    result["pid"]
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok())
        .unwrap_or_else(|| panic!("no pid in {result}"))
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// The values of session `s1`'s board `board` after the stand-in's steps `input` ran on it: sent as a test sends
/// them, with the command line's client, as no command of the command line sends a `stand_in`.
fn stand_in(place: &Place, board: &str, input: Value) -> Value {
    let call = Call::new(
        Some(Id::new("s1").unwrap()),
        Request::StandIn {
            board: Id::new(board).unwrap(),
            input: serde_json::from_value(input).unwrap(),
            size: None,
        },
    );
    match client::call(&place.socket(), &call).unwrap().answer {
        Answer::Done(result) => result["state"].clone(),
        Answer::Failed(failure) => panic!("failed: {failure:?}"),
    }
}

#[test]
fn start_status_restart_and_stop_drive_the_real_canvas() {
    let place = Place::new("life");
    assert_eq!(code(&place.run(&["status"])), Code::NotRunning);

    let first = place.run(&["start"]);
    let started = result(&first);
    let first_pid = pid(started);
    place.watch(first_pid);
    assert_eq!(started["started"], true, "{started}");
    assert_eq!(started["protocol"], PROTOCOL_VERSION);
    let log = PathBuf::from(started["log"].as_str().unwrap());
    assert_eq!(log, place.state().join("canvas.log"));
    assert_eq!(mode(&log), 0o600);
    assert_eq!(mode(&place.state()), 0o700);
    assert_eq!(mode(&place.socket()), 0o600);
    assert_eq!(
        lock_holder(&lock_path(&place.socket())),
        Some(first_pid),
        "the lock names the canvas that holds it"
    );

    let again = place.run(&["start"]);
    assert_eq!(
        result(&again)["started"],
        false,
        "a second start leaves the canvas be"
    );
    assert_eq!(pid(result(&again)), first_pid);

    let status = place.run(&["status"]);
    assert_eq!(pid(result(&status)), first_pid);
    assert!(status.line().unwrap().starts_with("{\"ok\":true"));

    // The canvas describes itself, and a command line of its own build knows nothing it lacks.
    let kinds = place.run(&["kinds"]);
    let described = result(&kinds);
    assert_eq!(described["described_by"], "canvas", "{described}");
    assert_eq!(described["build"], describe::BUILD);
    // A canvas started for tests answers the stand-in as well, which a canvas with a window leaves out.
    assert_eq!(described["requests"], json!(describe::answered_when(true)));
    assert_eq!(described["only_command_line_knows"], json!([]));

    let restarted = place.run(&["restart"]);
    let second_pid = pid(result(&restarted));
    place.watch(second_pid);
    assert_eq!(result(&restarted)["started"], true);
    assert_ne!(second_pid, first_pid);
    assert!(ends(first_pid), "the first canvas has ended");
    let previous = fs::read_to_string(place.state().join("canvas.previous.log")).unwrap();
    assert!(
        previous.contains("stopping at a client's request"),
        "{previous}"
    );
    assert!(!previous.contains('\u{1b}'), "a log has no colour codes");

    let stopped = place.run(&["stop"]);
    assert_eq!(result(&stopped), &Value::Null);
    assert!(ends(second_pid), "stop waits until the canvas has ended");
    assert!(!place.socket().exists(), "the socket goes with the canvas");
    assert_eq!(code(&place.run(&["status"])), Code::NotRunning);
    assert_eq!(code(&place.run(&["stop"])), Code::NotRunning);
}

#[test]
fn two_sessions_keep_boards_side_by_side_and_neither_changes_the_others() {
    let place = Place::new("boards");
    let first = place.run(&["start"]);
    place.watch(pid(result(&first)));
    let new = |board: &str, title: &str, session: &str| {
        place.run(&[
            "board",
            "new",
            board,
            "--title",
            title,
            "--session",
            session,
        ])
    };

    assert_eq!(result(&new("plan", "The plan", "s1"))["created"], true);
    assert_eq!(result(&new("plan", "Road layout", "s2"))["created"], true);
    assert_eq!(result(&new("notes", "Notes", "s1"))["revision"], 1);
    let renamed = new("notes", "Notes, v2", "s1");
    assert_eq!(
        (
            result(&renamed)["created"].as_bool(),
            result(&renamed)["revision"].as_u64()
        ),
        (Some(false), Some(2))
    );

    // s2 reaches only its own boards.
    let removed = place.run(&["board", "remove", "notes", "--session", "s2"]);
    assert_eq!(result(&removed)["removed"], false);
    let shown = place.run(&["board", "show", "notes", "--session", "s2"]);
    assert_eq!(code(&shown), Code::NoSuchBoard);
    assert!(
        place
            .run(&["board", "show", "notes", "--session", "s1"])
            .is_ok()
    );

    let boards = |output: &Output| -> Vec<String> {
        result(output)["boards"]
            .as_array()
            .unwrap()
            .iter()
            .map(|board| {
                format!(
                    "{}/{} {}",
                    board["session"].as_str().unwrap(),
                    board["board"].as_str().unwrap(),
                    board["title"].as_str().unwrap()
                )
            })
            .collect()
    };
    assert_eq!(
        boards(&place.run(&["board", "list", "--session", "s1"])),
        ["s1/plan The plan", "s1/notes Notes, v2"]
    );
    assert_eq!(
        boards(&place.run(&["board", "list", "--all"])),
        [
            "s1/plan The plan",
            "s2/plan Road layout",
            "s1/notes Notes, v2"
        ]
    );
    let got = place.run(&["board", "get", "plan", "--session", "s2"]);
    assert_eq!(result(&got)["title"], "Road layout");
    assert_eq!(result(&got)["items"], Value::Array(vec![]));
    let status = place.run(&["status"]);
    assert_eq!(
        (
            result(&status)["sessions"].as_u64(),
            result(&status)["boards"].as_u64()
        ),
        (Some(2), Some(3))
    );
    let unnamed = place.run(&["board", "list"]);
    assert_eq!(code(&unnamed), Code::SessionRequired);

    // A canvas without a window draws nothing: it refuses a snapshot, says why, and no file is written.
    let picture = place.dir.join("plan.png");
    let snapshot = place.run(&[
        "snapshot",
        "plan",
        "--out",
        picture.to_str().unwrap(),
        "--session",
        "s1",
    ]);
    let Answer::Failed(refused) = snapshot.answer() else {
        panic!("a canvas without a window took a snapshot");
    };
    assert_eq!(refused.code, Code::Internal);
    assert!(
        refused.message.contains("CANVAS_HEADLESS"),
        "{}",
        refused.message
    );
    assert!(!picture.exists());

    // With --snapshot, a change that is made stands though the picture is refused: the answer says both.
    let document = place.dir.join("plan.json");
    fs::write(&document, r#"{"title": "The plan, applied"}"#).unwrap();
    let applied = place.run(&[
        "board",
        "apply",
        "plan",
        "--file",
        document.to_str().unwrap(),
        "--snapshot",
        picture.to_str().unwrap(),
        "--session",
        "s1",
    ]);
    let made = result(&applied);
    assert_eq!(made["changed"], true, "{made}");
    assert_eq!(made["snapshot"]["ok"], false, "{made}");
    assert_eq!(made["snapshot"]["error"]["code"], "internal");
    assert!(
        made["snapshot"]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("CANVAS_HEADLESS"),
        "{made}"
    );
    assert!(!picture.exists());
    let got = place.run(&["board", "get", "plan", "--session", "s1"]);
    assert_eq!(result(&got)["title"], "The plan, applied");
}

/// A PNG file of `width` by `height` pixels.
fn png(width: u32, height: u32) -> Vec<u8> {
    use image::ImageEncoder as _;
    let pixels = image::RgbaImage::from_pixel(width, height, image::Rgba([40, 120, 200, 255]));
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

#[test]
fn items_of_every_kind_reach_a_board_and_the_store_keeps_them_once_their_sources_are_gone() {
    let place = Place::new("items");
    place.watch(pid(result(&place.run(&["start"]))));
    let made = place.run(&[
        "board",
        "new",
        "plan",
        "--title",
        "The plan",
        "--session",
        "s1",
    ]);
    assert_eq!(result(&made)["revision"], 1);
    let figure = png(64, 48);
    let sources = place.dir.join("sources");
    fs::create_dir_all(&sources).unwrap();
    let note = sources.join("note.txt");
    let fig = sources.join("fig.png");
    let times = sources.join("times.csv");
    fs::write(&note, "the plan, as written").unwrap();
    fs::write(&fig, &figure).unwrap();
    fs::write(&times, "build,seconds\n0.26.1,48\n0.26.2,41\n").unwrap();
    let put = |item: &str, kind: &str, file: &Path, extra: &[&str]| {
        let mut line = vec![
            "item",
            "put",
            "plan",
            item,
            "--kind",
            kind,
            "--file",
            file.to_str().unwrap(),
            "--session",
            "s1",
        ];
        line.extend(extra);
        place.run(&line)
    };

    let written = [
        put("note", "text", &note, &["--caption", "as written"]),
        put(
            "fig",
            "image",
            &fig,
            &["--alt", "a blue patch", "--title", "The figure"],
        ),
        put("times", "table", &times, &[]),
        place.run_with_input(
            &[
                "item",
                "put",
                "plan",
                "doc",
                "--kind",
                "markdown",
                "--stdin",
                "--session",
                "s1",
            ],
            b"# Two ways\n\n- left\n- right",
        ),
    ];
    fs::remove_dir_all(&sources).unwrap();
    let board = place.run(&["board", "get", "plan", "--session", "s1"]);
    let broken = place.run_with_input(
        &[
            "item",
            "put",
            "plan",
            "bad",
            "--kind",
            "image",
            "--stdin",
            "--session",
            "s1",
        ],
        &figure[..figure.len() / 2],
    );
    let removed = place.run(&["item", "remove", "plan", "note", "--session", "s1"]);

    let revisions: Vec<u64> = written
        .iter()
        .map(|output| result(output)["revision"].as_u64().unwrap())
        .collect();
    assert_eq!(revisions, [2, 3, 4, 5], "every put is a revision");
    let items = result(&board)["items"].as_array().unwrap().clone();
    let kinds: Vec<&str> = items
        .iter()
        .map(|item| item["content"]["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["text", "image", "table", "markdown"]);
    assert_eq!(items[0]["caption"], "as written");
    assert_eq!(items[1]["title"], "The figure");
    assert_eq!(
        (
            &items[1]["content"]["width"],
            &items[1]["content"]["height"],
            &items[1]["content"]["alt"]
        ),
        (
            &Value::from(64),
            &Value::from(48),
            &Value::from("a blue patch")
        )
    );
    assert_eq!(
        items[2]["content"]["columns"],
        serde_json::json!(["build", "seconds"])
    );
    assert_eq!(items[2]["content"]["rows"], 2);
    // The store keeps each content under its hash, only its owner can read it, and its sources are gone.
    let kept = |index: usize| {
        let hash = items[index]["content"]["hash"].as_str().unwrap();
        let path = place.store().join(hash);
        assert_eq!(mode(&path), 0o600, "{hash}");
        assert_eq!(
            fs::metadata(&path).unwrap().len(),
            items[index]["content"]["size"].as_u64().unwrap()
        );
        fs::read(path).unwrap()
    };
    assert_eq!(kept(0), b"the plan, as written");
    assert_eq!(kept(1), figure);
    assert_eq!(kept(3), b"# Two ways\n\n- left\n- right");
    assert_eq!(mode(&place.store()), 0o700);
    assert_eq!(code(&broken), Code::BadContent);
    assert_eq!(
        (
            result(&removed)["removed"].as_bool(),
            result(&removed)["revision"].as_u64()
        ),
        (Some(true), Some(6))
    );
}

#[test]
fn a_content_put_once_is_named_by_its_hash_on_any_board_and_is_never_sent_again() {
    let place = Place::new("content");
    place.watch(pid(result(&place.run(&["start"]))));
    for (session, board) in [("s1", "plan"), ("s2", "roads")] {
        let made = place.run(&[
            "board",
            "new",
            board,
            "--title",
            "A board",
            "--session",
            session,
        ]);
        assert_eq!(result(&made)["revision"], 1);
    }
    let figure = png(32, 24);
    let fig = place.dir.join("fig.png");
    let times = place.dir.join("times.csv");
    fs::write(&fig, &figure).unwrap();
    fs::write(&times, "build,seconds\n0.26.2,41\n").unwrap();
    let put = |session: &str, board: &str, item: &str, kind: &str, hash: &str, extra: &[&str]| {
        let mut line = vec![
            "item",
            "put",
            board,
            item,
            "--kind",
            kind,
            "--hash",
            hash,
            "--session",
            session,
        ];
        line.extend(extra);
        place.run(&line)
    };
    let never = "0123456789abcdef0123456789abcdef";

    let image = place.run(&[
        "content",
        "put",
        "--kind",
        "image",
        "--file",
        fig.to_str().unwrap(),
    ]);
    let table = place.run(&[
        "content",
        "put",
        "--kind",
        "table",
        "--file",
        times.to_str().unwrap(),
    ]);
    let image_hash = result(&image)["hash"].as_str().unwrap().to_owned();
    let table_hash = result(&table)["hash"].as_str().unwrap().to_owned();
    let lacking = place.run(&["content", "has", &image_hash, never, &table_hash, never]);
    fs::remove_file(&fig).unwrap();
    let on_plan = put(
        "s1",
        "plan",
        "fig",
        "image",
        &image_hash,
        &["--alt", "a red patch"],
    );
    let on_roads = put("s2", "roads", "fig", "image", &image_hash, &[]);
    let again = put(
        "s1",
        "plan",
        "fig",
        "image",
        &image_hash,
        &["--alt", "a red patch"],
    );
    let table_item = put("s1", "plan", "times", "table", &table_hash, &[]);
    let missing = put("s1", "plan", "gone", "text", never, &[]);
    let wrong_kind = put("s1", "plan", "fig2", "image", &table_hash, &[]);
    // The same file put as an item's content is the same content, named by the same hash.
    let copy = place.dir.join("copy.png");
    fs::write(&copy, &figure).unwrap();
    let carried = place.run(&[
        "item",
        "put",
        "roads",
        "copy",
        "--kind",
        "image",
        "--file",
        copy.to_str().unwrap(),
        "--session",
        "s2",
    ]);
    let board = place.run(&["board", "get", "plan", "--session", "s1"]);
    let roads = place.run(&["board", "get", "roads", "--session", "s2"]);

    assert_eq!(result(&image)["size"], figure.len());
    assert_eq!(result(&lacking)["lacking"], json!([never]));
    let written = |output: &Output| {
        (
            result(output)["revision"].as_u64().unwrap(),
            result(output)["replaced"].as_bool().unwrap(),
        )
    };
    assert_eq!(written(&on_plan), (2, false));
    assert_eq!(written(&on_roads), (2, false));
    assert_eq!(
        written(&again),
        (2, true),
        "the same item again makes no revision"
    );
    assert_eq!(written(&table_item), (3, false));
    assert_eq!(code(&missing), Code::NoSuchContent);
    assert_eq!(code(&wrong_kind), Code::BadContent);
    let items = result(&board)["items"].as_array().unwrap().clone();
    assert_eq!(
        items[0]["content"],
        json!({"kind": "image", "hash": image_hash, "format": "png", "size": figure.len(), "width": 32, "height": 24, "alt": "a red patch"})
    );
    assert_eq!(
        items[1]["content"],
        json!({"kind": "table", "hash": table_hash, "size": result(&table)["size"], "columns": ["build", "seconds"], "rows": 1})
    );
    assert_eq!(items.len(), 2, "the refused puts left nothing");
    let roads = result(&roads)["items"].as_array().unwrap().clone();
    assert_eq!(roads[0]["content"]["hash"], image_hash.as_str());
    assert_eq!(roads[1]["content"]["hash"], image_hash.as_str());
    assert!(result(&carried)["revision"].as_u64().is_some());
    let mut kept: Vec<String> = fs::read_dir(place.store())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    kept.sort();
    let mut expected = vec![image_hash.clone(), table_hash.clone()];
    expected.sort();
    assert_eq!(kept, expected, "each content once");
}

/// A socket at `at` that passes each connection's call on to the canvas at `canvas`, and its answer back, and notes
/// the call's command and the bytes of its line: what a command line sent, call by call. Each call is a connection of
/// its own, as no command this test runs waits for events.
fn proxy(at: &Path, canvas: PathBuf) -> Arc<Mutex<Vec<(String, usize)>>> {
    let listener = UnixListener::bind(at).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let noted = Arc::clone(&seen);
    thread::spawn(move || {
        for client in listener.incoming() {
            let Ok(client) = client else { return };
            let mut call = String::new();
            BufReader::new(&client).read_line(&mut call).unwrap();
            let command: Value = serde_json::from_str(&call).unwrap();
            noted.lock().unwrap().push((
                command["request"]["command"].as_str().unwrap().to_owned(),
                call.len(),
            ));
            let canvas = UnixStream::connect(&canvas).unwrap();
            (&canvas).write_all(call.as_bytes()).unwrap();
            let mut answer = String::new();
            BufReader::new(&canvas).read_line(&mut answer).unwrap();
            (&client).write_all(answer.as_bytes()).unwrap();
        }
    });
    seen
}

#[test]
fn a_whole_board_goes_up_in_one_command_and_the_same_document_again_sends_no_file_and_changes_nothing()
 {
    let place = Place::new("apply");
    place.watch(pid(result(&place.run(&["start"]))));
    let through = place.dir.join("p.sock");
    let seen = proxy(&through, place.socket());
    // The command line, its calls passing through the proxy; and the calls it sent since it last ran.
    let run_through = |line: &[&str]| {
        let mut vars = place.vars();
        vars.retain(|(name, _)| *name != "CANVAS_SOCKET");
        vars.push(("CANVAS_SOCKET", through.clone().into_os_string()));
        let args: Vec<String> = line.iter().map(|word| (*word).to_owned()).collect();
        let output = run(&args, &Env::new(vars, None));
        let calls: Vec<String> = std::mem::take(&mut *seen.lock().unwrap())
            .into_iter()
            .map(|(command, _)| command)
            .collect();
        (output, calls)
    };
    let sources = place.dir.join("sources");
    fs::create_dir_all(&sources).unwrap();
    let (before, after) = (png(32, 24), png(40, 30));
    fs::write(sources.join("note.txt"), "the plan, as written").unwrap();
    fs::write(sources.join("before.png"), &before).unwrap();
    fs::write(sources.join("after.png"), &after).unwrap();
    fs::write(
        sources.join("times.csv"),
        "build,seconds\n0.26.1,48\n0.26.2,41\n",
    )
    .unwrap();
    let file = |name: &str| sources.join(name).to_str().unwrap().to_owned();
    let mut document = json!({
        "title": "Before and after",
        "items": [
            {"id": "note", "content": {"kind": "text", "file": file("note.txt")}},
            {"id": "before", "caption": "0.26.1", "content": {"kind": "image", "file": file("before.png"), "alt": "the old hair"}},
            {"id": "after", "caption": "0.26.2", "content": {"kind": "image", "file": file("after.png")}},
            {"id": "times", "content": {"kind": "table", "file": file("times.csv")}}
        ],
        "layout": {"column": [{"item": "note"}, {"row": [{"item": "before"}, {"item": "after"}]}, {"item": "times"}]}
    });
    let layout = document["layout"].clone();
    let path = place.dir.join("compare.json");
    let apply = |document: &Value| {
        fs::write(&path, document.to_string()).unwrap();
        run_through(&[
            "board",
            "apply",
            "compare",
            "--file",
            path.to_str().unwrap(),
            "--session",
            "s1",
        ])
    };
    let applied = |output: &Output| {
        let result = result(output);
        (
            result["revision"].as_u64().unwrap(),
            result["created"].as_bool().unwrap(),
            result["changed"].as_bool().unwrap(),
        )
    };

    let (first, first_calls) = apply(&document);
    let (again, again_calls) = apply(&document);
    let board = place.run(&["board", "get", "compare", "--session", "s1"]);
    document["items"][2]["caption"] = json!("0.26.3");
    let (caption, caption_calls) = apply(&document);
    document["items"].as_array_mut().unwrap().pop();
    document["layout"]["column"].as_array_mut().unwrap().pop();
    let (fewer, _) = apply(&document);
    // Problems the command line finds, and one only the canvas can: neither sends the board, nor changes it.
    let mut broken = document.clone();
    broken["items"][0]["content"]["file"] = json!(file("gone.txt"));
    broken["layout"] = json!({"row": [{"item": "before"}, {"item": "legend"}]});
    let (refused_here, refused_here_calls) = apply(&broken);
    let mut unknown = document.clone();
    unknown["items"][1]["content"] =
        json!({"kind": "image", "hash": "0123456789abcdef0123456789abcdef"});
    let (refused_there, refused_there_calls) = apply(&unknown);
    let last = place.run(&["board", "get", "compare", "--session", "s1"]);

    assert_eq!(applied(&first), (1, true, true));
    assert_eq!(
        first_calls,
        [
            "content_has",
            "content_put",
            "content_put",
            "content_put",
            "content_put",
            "board_apply"
        ],
        "each file once, then the board in one call"
    );
    assert_eq!(
        (applied(&again), again_calls),
        (
            (1, false, false),
            vec!["content_has".to_owned(), "board_apply".to_owned()]
        ),
        "the same document again sends no file and makes no revision"
    );
    let shown = result(&board);
    assert_eq!(
        (&shown["title"], &shown["layout"]),
        (&json!("Before and after"), &layout)
    );
    let items = shown["items"].as_array().unwrap();
    let kinds: Vec<&str> = items
        .iter()
        .map(|item| item["content"]["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["text", "image", "image", "table"]);
    assert_eq!(
        (&items[1]["caption"], &items[1]["content"]["alt"]),
        (&json!("0.26.1"), &json!("the old hair"))
    );
    assert_eq!(
        (&items[2]["content"]["width"], &items[3]["content"]["rows"]),
        (&json!(40), &json!(2))
    );
    assert_eq!(
        (applied(&caption), caption_calls),
        (
            (2, false, true),
            vec!["content_has".to_owned(), "board_apply".to_owned()]
        ),
        "a changed caption sends no file"
    );
    assert_eq!(applied(&fewer), (3, false, true));
    let problems = |output: &Output| match output.answer() {
        Answer::Failed(failure) if failure.code == Code::BadDocument => failure
            .problems
            .iter()
            .map(|problem| (problem.at.clone(), problem.code))
            .collect::<Vec<_>>(),
        other => panic!("not a document's problems: {other:?}"),
    };
    assert_eq!(
        problems(&refused_here),
        [
            ("items[0]".to_owned(), Code::Io),
            ("layout".to_owned(), Code::BadLayout)
        ],
        "the command line finds every problem the document shows"
    );
    assert!(refused_here_calls.is_empty(), "{refused_here_calls:?}");
    assert_eq!(
        problems(&refused_there),
        [("items[1]".to_owned(), Code::NoSuchContent)]
    );
    assert_eq!(
        refused_there_calls,
        ["content_has", "board_apply"],
        "the canvas refused the board"
    );
    let last = result(&last);
    assert_eq!(last["revision"], 3, "neither refusal made a revision");
    assert_eq!(last["items"].as_array().unwrap().len(), 3);
    assert_eq!(last["items"][2]["caption"], "0.26.3");
}

#[test]
fn a_second_canvas_beside_one_that_answers_ends_at_once_and_says_why() {
    let place = Place::new("second");
    let first = place.run(&["start"]);
    place.watch(pid(result(&first)));

    let started = Instant::now();
    let mut second = Command::new(APP)
        .env_clear()
        .envs(place.vars())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    place.watch(second.id());
    let ended = loop {
        if let Some(status) = second.try_wait().unwrap() {
            break status;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the second canvas did not end"
        );
        thread::sleep(Duration::from_millis(20));
    };

    assert!(!ended.success());
    let mut said = String::new();
    std::io::Read::read_to_string(&mut second.stderr.take().unwrap(), &mut said).unwrap();
    assert!(said.contains("already running"), "{said}");
    assert!(
        place.run(&["status"]).is_ok(),
        "the first canvas still answers"
    );
}

#[test]
fn boards_survive_a_restart_at_their_last_revision_their_images_with_them_and_an_older_revision_reads_back()
 {
    let place = Place::new("persist");
    let first = pid(result(&place.run(&["start"])));
    place.watch(first);
    let figure = png(32, 24);
    let fig = place.dir.join("fig.png");
    fs::write(&fig, &figure).unwrap();
    let s1 = |line: &[&str]| {
        let mut line = line.to_vec();
        line.extend(["--session", "s1"]);
        place.run(&line)
    };
    let note = |text: &str| {
        place.run_with_input(
            &[
                "item",
                "put",
                "plan",
                "note",
                "--kind",
                "text",
                "--stdin",
                "--session",
                "s1",
            ],
            text.as_bytes(),
        )
    };
    result(&s1(&["board", "new", "plan", "--title", "The plan"]));
    result(&s1(&[
        "item",
        "put",
        "plan",
        "fig",
        "--kind",
        "image",
        "--file",
        fig.to_str().unwrap(),
    ]));
    assert_eq!(result(&note("first"))["revision"], 3);
    assert_eq!(result(&note("second"))["revision"], 4);
    let two_up = place.dir.join("layout.json");
    fs::write(
        &two_up,
        br#"{"row": [{"item": "fig"}, {"item": "note", "weight": 2}]}"#,
    )
    .unwrap();
    assert_eq!(
        result(&s1(&[
            "layout",
            "set",
            "plan",
            "--file",
            two_up.to_str().unwrap()
        ]))["revision"],
        5
    );
    let unknown = place.run_with_input(
        &["layout", "set", "plan", "--stdin", "--session", "s1"],
        br#"{"row": [{"item": "fig"}, {"item": "missing"}]}"#,
    );
    assert_eq!(
        code(&unknown),
        Code::BadLayout,
        "the canvas checks the items a layout names"
    );
    result(&place.run(&[
        "board",
        "new",
        "notes",
        "--title",
        "Notes",
        "--session",
        "s2",
    ]));
    fs::remove_file(&fig).unwrap();

    assert!(place.run(&["stop"]).is_ok());
    assert!(ends(first), "the first canvas ended");
    let second = pid(result(&place.run(&["start"])));
    place.watch(second);

    let listed: Vec<String> = result(&place.run(&["board", "list", "--all"]))["boards"]
        .as_array()
        .unwrap()
        .iter()
        .map(|board| {
            format!(
                "{}/{} r{} {}",
                board["session"].as_str().unwrap(),
                board["board"].as_str().unwrap(),
                board["revision"],
                board["items"]
            )
        })
        .collect();
    assert_ne!(first, second);
    assert_eq!(
        listed,
        ["s1/plan r5 2", "s2/notes r1 0"],
        "every board, in the order it was made"
    );
    let latest = s1(&["board", "get", "plan"]);
    let older = s1(&["board", "get", "plan", "--revision", "3"]);
    let content = |board: &Output, item: usize| -> Vec<u8> {
        let hash = result(board)["items"][item]["content"]["hash"]
            .as_str()
            .unwrap()
            .to_owned();
        fs::read(place.store().join(hash)).unwrap()
    };
    assert_eq!(
        content(&latest, 0),
        figure,
        "the image outlived its source and the restart"
    );
    assert_eq!(content(&latest, 1), b"second");
    assert_eq!(
        result(&latest)["layout"],
        serde_json::json!({"row": [{"item": "fig"}, {"item": "note", "weight": 2.0}]}),
        "the layout came back with its revision"
    );
    assert_eq!(result(&older)["revision"], 3);
    assert_eq!(result(&older)["layout"], Value::Null, "revision 3 had none");
    assert_eq!(content(&older, 1), b"first");
    assert_eq!(
        code(&s1(&["board", "get", "plan", "--revision", "6"])),
        Code::NoSuchRevision
    );
    // The numbers go on from where they were.
    assert_eq!(result(&note("third"))["revision"], 6);
    let status = place.run(&["status"]);
    let status = result(&status);
    assert_eq!(
        (status["sessions"].as_u64(), status["boards"].as_u64()),
        (Some(2), Some(2))
    );
}

#[test]
fn a_value_set_from_the_command_line_reads_back_after_a_restart_and_the_same_document_leaves_it_alone()
 {
    let place = Place::new("state");
    let first = pid(result(&place.run(&["start"])));
    place.watch(first);
    let s1 = |line: &[&str]| {
        let mut line = line.to_vec();
        line.extend(["--session", "s1"]);
        place.run(&line)
    };
    let starting = json!({"bpm": 90, "key": "Am", "looped": false});
    let document = place.dir.join("song.json");
    fs::write(
        &document,
        json!({"title": "Song", "state": starting}).to_string(),
    )
    .unwrap();
    let apply = |more: &[&str]| {
        let mut line = vec![
            "board",
            "apply",
            "song",
            "--file",
            document.to_str().unwrap(),
        ];
        line.extend(more);
        let output = s1(&line);
        let result = result(&output);
        (
            result["revision"].as_u64().unwrap(),
            result["changed"].as_bool().unwrap(),
        )
    };
    let values = place.dir.join("values.json");
    fs::write(&values, br#"{"looped": true}"#).unwrap();
    let state = |line: &[&str]| result(&s1(line))["state"].clone();
    let changed = |output: Output| result(&output)["changed"].as_bool().unwrap();

    assert_eq!(apply(&[]), (1, true));
    assert_eq!(state(&["state", "get", "song"]), starting);
    assert!(changed(s1(&[
        "state",
        "set",
        "song",
        "bpm=120",
        "key=A minor"
    ])));
    assert!(changed(s1(&[
        "state",
        "set",
        "song",
        "--file",
        values.to_str().unwrap()
    ])));
    assert!(
        !changed(place.run_with_input(
            &["state", "set", "song", "--stdin", "--session", "s1"],
            br#"{"bpm": 120}"#,
        )),
        "a value set to what it is changes nothing"
    );
    assert_eq!(
        code(&s1(&["state", "set", "song", "bpm=fast"])),
        Code::BadArguments,
        "a word that does not read as its name's type is refused before it is sent"
    );
    assert_eq!(
        code(&s1(&["state", "set", "song", "tempo=1"])),
        Code::NoSuchState
    );
    assert_eq!(
        result(&s1(&["board", "list"]))["boards"][0]["revision"],
        1,
        "values are no revision"
    );

    assert!(place.run(&["stop"]).is_ok());
    assert!(ends(first), "the first canvas ended");
    let second = pid(result(&place.run(&["start"])));
    place.watch(second);

    let set = json!({"bpm": 120, "key": "A minor", "looped": true});
    assert_ne!(first, second);
    assert_eq!(
        state(&["state", "get", "song"]),
        set,
        "the values came back with the restart"
    );
    assert_eq!(
        state(&["state", "get", "song", "key"]),
        json!({"key": "A minor"})
    );
    assert_eq!(apply(&[]), (1, false));
    assert_eq!(
        state(&["state", "get", "song"]),
        set,
        "the same document leaves the values alone"
    );
    assert_eq!(
        result(&s1(&["board", "get", "song"]))["state"],
        starting,
        "the board gives the starting values its document declares"
    );
    assert_eq!(
        apply(&["--reset-state"]),
        (1, false),
        "starting again is no revision"
    );
    assert_eq!(state(&["state", "get", "song"]), starting);
}

#[test]
fn each_control_the_stand_in_operates_changes_its_value_which_the_agent_reads_and_a_restart_keeps()
{
    let place = Place::new("controls");
    let first = pid(result(&place.run(&["start"])));
    place.watch(first);
    let document = place.dir.join("song.json");
    fs::write(
        &document,
        json!({
            "title": "Song",
            "items": [
                {"id": "play", "content": {"kind": "button", "label": "Play", "value": "plays"}},
                {"id": "loop", "content": {"kind": "toggle", "label": "Loop", "value": "looped"}},
                {"id": "chord", "content": {"kind": "choice", "label": "Chord", "value": "chord", "options": ["C", "G", "Am"]}},
                {"id": "level", "content": {"kind": "slider", "label": "Level", "value": "level", "min": 0, "max": 100, "step": 25}},
                {"id": "tempo", "content": {"kind": "number", "label": "Tempo", "value": "bpm", "min": 40, "max": 400, "step": 2}},
                {"id": "notes", "content": {"kind": "field", "label": "Notes", "value": "notes", "lines": 3}}
            ],
            "state": {"plays": 0, "looped": false, "chord": "C", "level": 0, "bpm": 90, "notes": ""}
        })
        .to_string(),
    )
    .unwrap();
    let state =
        || result(&place.run(&["state", "get", "song", "--session", "s1"]))["state"].clone();
    let applied = place.run(&[
        "board",
        "apply",
        "song",
        "--file",
        document.to_str().unwrap(),
        "--session",
        "s1",
    ]);
    assert_eq!(result(&applied)["revision"], 1);

    // The last option of three side by side, a quarter along the slider, half the number's width to the right, and
    // two lines typed into the field.
    let values = stand_in(
        &place,
        "song",
        json!([
            {"click": "play"},
            {"click": "play"},
            {"click": "loop"},
            {"click": "chord", "at": [0.95, 0.5]},
            {"click": "level", "at": [0.25, 0.5]},
            {"drag": "tempo", "from": [0.5, 0.5], "to": [1.0, 0.5]},
            {"click": "notes"},
            {"type": "first line"},
            {"key": "Enter"},
            {"type": "second"}
        ]),
    );
    let read = state();
    let revision =
        result(&place.run(&["board", "list", "--session", "s1"]))["boards"][0]["revision"].clone();
    assert!(place.run(&["stop"]).is_ok());
    assert!(ends(first), "the first canvas ended");
    let second = pid(result(&place.run(&["start"])));
    place.watch(second);
    let back = state();

    let bpm = &values["bpm"];
    assert!(
        bpm.as_u64()
            .is_some_and(|bpm| bpm > 90 && bpm <= 400 && bpm % 2 == 0),
        "dragged to {bpm}"
    );
    let mut operated = json!({"plays": 2, "looped": true, "chord": "Am", "level": 25, "notes": "first line\nsecond"});
    operated["bpm"] = bpm.clone();
    assert_eq!(values, operated);
    assert_eq!(read, values, "the agent reads what the controls set");
    assert_eq!(revision, 1, "a control's change is no revision");
    assert_ne!(first, second);
    assert_eq!(back, values, "the values came back with the restart");
}

#[test]
fn a_changed_caption_travels_as_one_short_patch_and_a_patch_with_problems_changes_nothing() {
    let place = Place::new("patch");
    place.watch(pid(result(&place.run(&["start"]))));
    let through = place.dir.join("p.sock");
    let seen = proxy(&through, place.socket());
    // The command line, its calls passing through the proxy; and the calls it sent since it last ran, each with the
    // bytes of its line.
    let run_through = |line: &[&str]| {
        let mut vars = place.vars();
        vars.retain(|(name, _)| *name != "CANVAS_SOCKET");
        vars.push(("CANVAS_SOCKET", through.clone().into_os_string()));
        let args: Vec<String> = line.iter().map(|word| (*word).to_owned()).collect();
        let output = run(&args, &Env::new(vars, None));
        (output, std::mem::take(&mut *seen.lock().unwrap()))
    };
    let sources = place.dir.join("sources");
    fs::create_dir_all(&sources).unwrap();
    fs::write(sources.join("before.png"), png(32, 24)).unwrap();
    fs::write(sources.join("after.png"), png(40, 30)).unwrap();
    fs::write(sources.join("next.png"), png(48, 36)).unwrap();
    let file = |name: &str| sources.join(name).to_str().unwrap().to_owned();
    let document = place.dir.join("compare.json");
    fs::write(
        &document,
        json!({
            "title": "Before and after",
            "items": [
                {"id": "before", "caption": "0.26.1", "content": {"kind": "image", "file": file("before.png")}},
                {"id": "after", "caption": "0.26.2", "content": {"kind": "image", "file": file("after.png")}}
            ],
            "layout": {"row": [{"item": "before"}, {"item": "after"}]}
        })
        .to_string(),
    )
    .unwrap();
    let (applied, _) = run_through(&[
        "board",
        "apply",
        "compare",
        "--file",
        document.to_str().unwrap(),
        "--session",
        "s1",
    ]);
    let path = place.dir.join("patch.json");
    let patch_on = |board: &str, changes: &Value| {
        fs::write(&path, changes.to_string()).unwrap();
        run_through(&[
            "board",
            "patch",
            board,
            "--file",
            path.to_str().unwrap(),
            "--session",
            "s1",
        ])
    };
    let patch = |changes: &Value| patch_on("compare", changes);
    let patched = |output: &Output| {
        let result = result(output);
        (
            result["revision"].as_u64().unwrap(),
            result["changed"].as_bool().unwrap(),
        )
    };
    let commands = |calls: &[(String, usize)]| -> Vec<String> {
        calls.iter().map(|(command, _)| command.clone()).collect()
    };
    let caption_change = json!([{"set": {"item": "after", "caption": "0.26.3"}}]);

    let (caption, caption_calls) = patch(&caption_change);
    let (same, same_calls) = patch(&caption_change);
    let (grown, grown_calls) = patch(&json!([
        {"put": {"id": "next", "caption": "0.26.4", "content": {"kind": "image", "file": file("next.png"), "alt": "the new hair"}}},
        {"layout": {"row": [{"item": "before"}, {"item": "after"}, {"item": "next"}]}},
        {"remove": "before"},
        {"title": "Three builds"}
    ]));
    // Problems only the canvas can find, as it needs the board for them: an item it lacks, and a layout that names it.
    let (refused, refused_calls) = patch(&json!([
        {"set": {"item": "legend", "caption": "Read left to right"}},
        {"layout": {"row": [{"item": "after"}, {"item": "legend"}]}}
    ]));
    let (elsewhere, _) = patch_on("nope", &caption_change);
    let board = place.run(&["board", "get", "compare", "--session", "s1"]);

    assert!(applied.is_ok(), "{:?}", applied.answer());
    assert_eq!(patched(&caption), (2, true));
    assert_eq!(commands(&caption_calls), ["board_patch"], "one call");
    let (_, bytes) = caption_calls[0];
    assert!(
        bytes < 200,
        "a changed caption is a call of {bytes} bytes, the whole board's being far more"
    );
    assert_eq!(
        (patched(&same), commands(&same_calls)),
        ((2, false), vec!["board_patch".to_owned()]),
        "the same caption again makes no revision"
    );
    assert_eq!(patched(&grown), (3, true), "four changes, one revision");
    assert_eq!(
        commands(&grown_calls),
        ["content_has", "content_put", "board_patch"],
        "the new figure travels once, before the patch"
    );
    let Answer::Failed(failure) = refused.answer() else {
        panic!("{:?}", refused.answer())
    };
    let found: Vec<(&str, Code)> = failure
        .problems
        .iter()
        .map(|problem| (problem.at.as_str(), problem.code))
        .collect();
    assert_eq!(
        found,
        [
            ("changes[0]", Code::NoSuchItem),
            ("changes[1]", Code::BadLayout)
        ]
    );
    assert_eq!(
        commands(&refused_calls),
        ["board_patch"],
        "the canvas refused it"
    );
    let Answer::Failed(missing) = elsewhere.answer() else {
        panic!("{:?}", elsewhere.answer())
    };
    assert_eq!(missing.code, Code::NoSuchBoard);
    let board = result(&board);
    assert_eq!(
        (&board["title"], &board["revision"]),
        (&json!("Three builds"), &json!(3)),
        "the refusals changed nothing"
    );
    assert_eq!(
        board["layout"],
        json!({"row": [{"item": "after"}, {"item": "next"}]}),
        "the removed item left the layout"
    );
    let items = board["items"].as_array().unwrap();
    let ids: Vec<&str> = items
        .iter()
        .map(|item| item["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["after", "next"]);
    assert_eq!(
        (
            &items[0]["caption"],
            &items[1]["caption"],
            &items[1]["content"]["alt"],
            &items[1]["content"]["width"]
        ),
        (
            &json!("0.26.3"),
            &json!("0.26.4"),
            &json!("the new hair"),
            &json!(48)
        )
    );
}

#[test]
fn files_go_up_in_one_short_command_each_the_kind_its_name_says_and_the_same_files_again_send_none()
{
    let place = Place::new("show");
    place.watch(pid(result(&place.run(&["start"]))));
    let through = place.dir.join("p.sock");
    let seen = proxy(&through, place.socket());
    // The command line, its calls passing through the proxy; and the calls it sent since it last ran.
    let run_through = |line: &[&str]| {
        let mut vars = place.vars();
        vars.retain(|(name, _)| *name != "CANVAS_SOCKET");
        vars.push(("CANVAS_SOCKET", through.clone().into_os_string()));
        let args: Vec<String> = line.iter().map(|word| (*word).to_owned()).collect();
        let output = run(&args, &Env::new(vars, None));
        let calls: Vec<String> = std::mem::take(&mut *seen.lock().unwrap())
            .into_iter()
            .map(|(command, _)| command)
            .collect();
        (output, calls)
    };
    let sources = place.dir.join("sources");
    fs::create_dir_all(&sources).unwrap();
    fs::write(sources.join("notes.md"), "# Where we are").unwrap();
    fs::write(sources.join("plot.png"), png(40, 30)).unwrap();
    fs::write(
        sources.join("times.csv"),
        "build,seconds\n0.26.1,48\n0.26.2,41\n",
    )
    .unwrap();
    // A picture saved without an extension, and a file that starts as a PNG and is none.
    fs::write(sources.join("shot"), png(16, 12)).unwrap();
    fs::write(
        sources.join("broken.png"),
        b"\x89PNG\r\n\x1a\nnot a picture",
    )
    .unwrap();
    let file = |name: &str| sources.join(name).to_str().unwrap().to_owned();
    let (notes, plot) = (file("notes.md"), file("plot.png"));
    let show = ["show", notes.as_str(), plot.as_str(), "--session", "s1"];

    let (first, first_calls) = run_through(&show);
    let (again, again_calls) = run_through(&show);
    let board = place.run(&["board", "get", "show", "--session", "s1"]);
    let (other, _) = run_through(&[
        "show",
        &file("times.csv"),
        &file("shot"),
        "--board",
        "review",
        "--title",
        "The review",
        "--session",
        "s1",
    ]);
    let review = place.run(&["board", "get", "review", "--session", "s1"]);
    // Only the canvas can tell that a picture does not decode: it refuses the board, which stays as it was.
    let (refused, refused_calls) = run_through(&[
        "show",
        notes.as_str(),
        &file("broken.png"),
        "--session",
        "s1",
    ]);
    let last = place.run(&["board", "get", "show", "--session", "s1"]);

    let files = json!([
        {"file": notes, "item": "notes", "kind": "markdown"},
        {"file": plot, "item": "plot", "kind": "image"}
    ]);
    assert_eq!(
        result(&first),
        &json!({"board": "show", "revision": 1, "created": true, "changed": true, "files": files})
    );
    assert_eq!(
        first_calls,
        ["content_has", "content_put", "content_put", "board_apply"],
        "each file once, then the board in one call"
    );
    assert_eq!(
        result(&again),
        &json!({"board": "show", "revision": 1, "created": false, "changed": false, "files": files})
    );
    assert_eq!(
        again_calls,
        ["content_has", "board_apply"],
        "the same files again send none and make no revision"
    );
    let shown = result(&board);
    assert_eq!(
        shown["title"], "show",
        "a board without a title takes its id"
    );
    let items = |board: &Value| -> Vec<(String, String, String)> {
        board["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| {
                (
                    item["id"].as_str().unwrap().to_owned(),
                    item["title"].as_str().unwrap().to_owned(),
                    item["content"]["kind"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    };
    let owned = |items: &[(&str, &str, &str)]| -> Vec<(String, String, String)> {
        items
            .iter()
            .map(|(id, title, kind)| ((*id).to_owned(), (*title).to_owned(), (*kind).to_owned()))
            .collect()
    };
    assert_eq!(
        items(shown),
        owned(&[
            ("notes", "notes.md", "markdown"),
            ("plot", "plot.png", "image")
        ])
    );
    assert_eq!(
        (
            &shown["items"][1]["content"]["width"],
            &shown["items"][1]["content"]["height"]
        ),
        (&json!(40), &json!(30))
    );
    assert_eq!(result(&other)["created"], true);
    let review = result(&review);
    assert_eq!(review["title"], "The review");
    assert_eq!(
        items(review),
        owned(&[("times", "times.csv", "table"), ("shot", "shot", "image")])
    );
    assert_eq!(review["items"][1]["content"]["width"], 16);
    let Answer::Failed(failure) = refused.answer() else {
        panic!("{:?}", refused.answer())
    };
    let problems: Vec<(&str, Option<&str>, Code)> = failure
        .problems
        .iter()
        .map(|problem| {
            (
                problem.at.as_str(),
                problem.item.as_ref().map(|item| item.as_str()),
                problem.code,
            )
        })
        .collect();
    assert_eq!(
        (failure.code, problems),
        (
            Code::BadDocument,
            vec![("items[1]", Some("broken"), Code::BadContent)]
        )
    );
    assert_eq!(
        refused_calls,
        ["content_has", "content_put", "board_apply"],
        "the canvas refused the board"
    );
    let last = result(&last);
    assert_eq!(
        (&last["revision"], items(last).len()),
        (&json!(1), 2),
        "the refusal changed nothing"
    );
}

/// The most a channel of a picture may differ from what it shows and still count as the same: two steps of sRGB, over
/// the float wobble two renderers disagree by, as symbios-avatar's goldens allow.
const STEPS: u8 = 2;

/// The share of a picture's pixels that may be past [`STEPS`] from its golden, as symbios-avatar's goldens allow.
const GOLDEN_SHARE: f64 = 0.005;

/// An image of `width` by `height` pixels of noise from `seed`, each pixel unlike its neighbours, so that a picture
/// holds it in one place only: a small integer hash, the same on every machine.
fn noise(width: u32, height: u32, seed: u32) -> image::RgbImage {
    image::RgbImage::from_fn(width, height, |x, y| {
        let mut hash = x.wrapping_mul(0x9E37_79B9)
            ^ y.wrapping_mul(0x85EB_CA6B)
            ^ seed.wrapping_mul(0xC2B2_AE35);
        hash ^= hash >> 15;
        hash = hash.wrapping_mul(0x2C1B_3C6D);
        hash ^= hash >> 12;
        let [red, green, blue, _] = hash.to_le_bytes();
        image::Rgb([red, green, blue])
    })
}

/// `image` as a PNG file.
fn png_of(image: &image::RgbImage) -> Vec<u8> {
    use image::ImageEncoder as _;
    let mut file = Vec::new();
    image::codecs::png::PngEncoder::new(&mut file)
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgb8,
        )
        .unwrap();
    file
}

/// The picture in the PNG file at `path`, which is `width` by `height`.
fn picture(path: &Path, width: u32, height: u32) -> image::RgbImage {
    let picture = image::open(path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
        .to_rgb8();
    assert_eq!(picture.dimensions(), (width, height), "{}", path.display());
    picture
}

/// Each place where `picture` shows `part`, every channel within [`STEPS`], with the largest difference of a channel
/// there.
fn find(picture: &image::RgbImage, part: &image::RgbImage) -> Vec<(u32, u32, u8)> {
    let (width, height) = part.dimensions();
    let (across, down) = picture.dimensions();
    if width > across || height > down {
        return Vec::new();
    }
    (0..=down - height)
        .flat_map(|y| (0..=across - width).map(move |x| (x, y)))
        .filter_map(|(x, y)| off_by(picture, part, x, y).map(|worst| (x, y, worst)))
        .collect()
}

/// The largest difference of a channel between `part` and the place of `picture` at `x`, `y`; `None` as soon as one
/// is past [`STEPS`].
fn off_by(picture: &image::RgbImage, part: &image::RgbImage, x: u32, y: u32) -> Option<u8> {
    let mut worst = 0;
    for (dx, dy, pixel) in part.enumerate_pixels() {
        let there = picture.get_pixel(x + dx, y + dy);
        for (ours, theirs) in pixel.0.iter().zip(there.0) {
            let off = ours.abs_diff(theirs);
            if off > STEPS {
                return None;
            }
            worst = worst.max(off);
        }
    }
    Some(worst)
}

/// Checks that `picture`, of the board of the test below, shows `before` and `after` side by side at their own size,
/// each where its half of the row starts, with text above them, on the dark theme's ground; and says on stderr where
/// they are and how far their pixels are off.
fn shows_the_two_up(picture: &image::RgbImage, before: &image::RgbImage, after: &image::RgbImage) {
    let width = picture.width();
    let (left, right) = (find(picture, before), find(picture, after));
    assert_eq!(left.len(), 1, "{width} wide: before at {left:?}");
    assert_eq!(right.len(), 1, "{width} wide: after at {right:?}");
    let ((left_x, left_y, left_off), (right_x, right_y, right_off)) = (left[0], right[0]);
    eprintln!(
        "{width} wide: before at ({left_x}, {left_y}), after at ({right_x}, {right_y}); their pixels at most \
         {left_off} and {right_off} steps off"
    );
    assert_eq!(left_y, right_y, "side by side");
    // The panel's margin and egui's spacing are 8 points, 8 pixels at the scale of a canvas without a window: two
    // cells of equal weight, 8 apart.
    assert_eq!(left_x, 8);
    assert_eq!(right_x, 8 + (width - 3 * 8) / 2 + 8);
    let ground = picture.get_pixel(width - 1, picture.height() - 1);
    assert!(
        ground.0.iter().all(|channel| channel.abs_diff(27) <= STEPS),
        "the ground is {ground:?}, not the dark theme's panel"
    );
    let text = (0..left_y)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            picture
                .get_pixel(x, y)
                .0
                .iter()
                .any(|&channel| channel > 120)
        })
        .count();
    assert!(text > 200, "{text} light pixels above the images: no text?");
}

/// Where this machine keeps the goldens. Git ignores the directory, and a golden is never committed (owner,
/// 2026-12-10).
fn goldens() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
}

/// Holds `picture` against its golden `name`: with `CANVAS_GOLDEN=bless` it becomes the golden; without, it is
/// checked against the golden there is, and the numbers are said on stderr. A picture too far off is kept beside its
/// golden as `<name>.drift.png`, to be looked at, and what is wrong is given back; a drift kept from an earlier check
/// goes once the picture matches again. With no golden there is nothing to check.
fn against_golden(name: &str, picture: &image::RgbImage) -> Option<String> {
    let golden = goldens().join(format!("{name}.png"));
    let drift = goldens().join(format!("{name}.drift.png"));
    if std::env::var_os("CANVAS_GOLDEN").is_some_and(|value| value == "bless") {
        fs::create_dir_all(goldens()).unwrap();
        picture.save(&golden).unwrap();
        // INTENTIONAL: usually there is no drift to remove.
        let _ = fs::remove_file(&drift);
        eprintln!("golden {name}: blessed, {}", golden.display());
        return None;
    }
    if !golden.exists() {
        eprintln!(
            "golden {name}: none at {}; bless one with CANVAS_GOLDEN=bless, on the tree as it was before a change",
            golden.display()
        );
        return None;
    }
    // A golden that is there but cannot be read, as one an interrupted bless left, fails rather than passes unseen.
    let blessed = match image::open(&golden) {
        Ok(blessed) => blessed.to_rgb8(),
        Err(error) => {
            return Some(format!(
                "golden {name}: {} cannot be read ({error}): bless again",
                golden.display()
            ));
        }
    };
    if blessed.dimensions() != picture.dimensions() {
        picture.save(&drift).unwrap();
        return Some(format!(
            "golden {name}: blessed at {:?}, the picture is {:?}, kept as {}: bless again",
            blessed.dimensions(),
            picture.dimensions(),
            drift.display()
        ));
    }
    let (mut past, mut worst) = (0_u32, 0_u8);
    for (ours, theirs) in picture.pixels().zip(blessed.pixels()) {
        let off = ours
            .0
            .iter()
            .zip(theirs.0)
            .map(|(ours, theirs)| ours.abs_diff(theirs))
            .max()
            .unwrap_or(0);
        worst = worst.max(off);
        past += u32::from(off > STEPS);
    }
    let share = f64::from(past) / f64::from(picture.width() * picture.height());
    eprintln!(
        "golden {name}: {past} pixels past {STEPS} steps ({:.3} %), the worst channel {worst} steps off",
        share * 100.0
    );
    if share <= GOLDEN_SHARE {
        // INTENTIONAL: usually there is no drift to remove.
        let _ = fs::remove_file(&drift);
        return None;
    }
    picture.save(&drift).unwrap();
    Some(format!(
        "golden {name}: {:.3} % of its pixels are past {STEPS} steps, more than {:.1} %: look at {} beside {}, and \
         bless again only if the change was meant",
        share * 100.0,
        GOLDEN_SHARE * 100.0,
        drift.display(),
        golden.display()
    ))
}

#[test]
fn snapshots_of_a_canvas_that_renders_without_a_window_show_its_board_pixel_for_pixel() {
    let place = Place::rendering("pictures");
    place.watch(pid(result(&place.run(&["start"]))));
    let (before, after) = (noise(96, 64, 1), noise(96, 64, 2));
    let file = |name: &str| place.dir.join(name);
    let path = |name: &str| file(name).to_str().unwrap().to_owned();
    fs::write(file("before.png"), png_of(&before)).unwrap();
    fs::write(file("after.png"), png_of(&after)).unwrap();
    let document = json!({
        "title": "Pictures",
        "items": [
            {"id": "intro", "content": {"kind": "markdown", "markdown": "# Before and after\n\nTwo images in a row, then a table and a note."}},
            {"id": "before", "title": "Before", "content": {"kind": "image", "file": path("before.png"), "alt": "noise"}},
            {"id": "after", "title": "After", "content": {"kind": "image", "file": path("after.png"), "alt": "other noise"}},
            {"id": "numbers", "content": {"kind": "table", "columns": ["kind", "count"], "rows": [["image", 2], ["table", 1]]}},
            {"id": "note", "content": {"kind": "text", "text": "A note under the row."}}
        ],
        "layout": {"column": [
            {"item": "intro"},
            {"row": [{"item": "before"}, {"item": "after"}]},
            {"item": "numbers"},
            {"item": "note"}
        ]}
    });
    fs::write(file("pictures.json"), document.to_string()).unwrap();

    // The board goes up and is looked at in one command. Without a window, and with no size asked for, the picture
    // is 1280x800.
    let applied = place.run(&[
        "board",
        "apply",
        "pictures",
        "--file",
        &path("pictures.json"),
        "--snapshot",
        &path("board.png"),
        "--session",
        "s1",
    ]);
    let made = result(&applied);
    assert_eq!(made["revision"], 1, "{made}");
    assert_eq!(made["snapshot"]["ok"], true, "{made}");
    assert_eq!(
        (
            &made["snapshot"]["result"]["width"],
            &made["snapshot"]["result"]["height"],
            &made["snapshot"]["result"]["revision"]
        ),
        (&json!(1280), &json!(800), &json!(1)),
        "{made}"
    );
    let board = picture(&file("board.png"), 1280, 800);
    shows_the_two_up(&board, &before, &after);

    // At a size of its own, and one item alone across its picture, under its title.
    let small = place.run(&[
        "snapshot",
        "pictures",
        "--out",
        &path("small.png"),
        "--size",
        "640x400",
        "--session",
        "s1",
    ]);
    assert_eq!(result(&small)["revision"], 1);
    let small = picture(&file("small.png"), 640, 400);
    shows_the_two_up(&small, &before, &after);
    let alone = place.run(&[
        "snapshot",
        "pictures",
        "--item",
        "after",
        "--out",
        &path("alone.png"),
        "--size",
        "320x200",
        "--session",
        "s1",
    ]);
    assert_eq!(result(&alone)["width"], 320);
    let alone = picture(&file("alone.png"), 320, 200);
    let found = find(&alone, &after);
    assert_eq!(found.len(), 1, "after alone at {found:?}");
    assert_eq!(found[0].0, 8);
    assert!(found[0].1 > 8, "under its title: {found:?}");
    assert!(find(&alone, &before).is_empty());

    // A patch is looked at in the same command too, and the picture shows the new revision.
    fs::write(
        file("patch.json"),
        r#"[{"set": {"item": "after", "caption": "The same noise, captioned"}}]"#,
    )
    .unwrap();
    let patched = place.run(&[
        "board",
        "patch",
        "pictures",
        "--file",
        &path("patch.json"),
        "--snapshot",
        &path("patched.png"),
        "--session",
        "s1",
    ]);
    let made = result(&patched);
    assert_eq!(made["revision"], 2, "{made}");
    assert_eq!(made["snapshot"]["result"]["revision"], 2, "{made}");
    let patched = picture(&file("patched.png"), 1280, 800);
    shows_the_two_up(&patched, &before, &after);
    // Not `assert_ne!`, which would print both pictures, a million pixels each.
    assert!(patched != board, "the caption does not show");

    // Controls show their values as they stand: the box the stand-in ticked and the text it typed show in the next
    // picture, and a picture of values that did not change shows as the one before.
    let controls = json!({
        "title": "Controls",
        "items": [
            {"id": "loop", "content": {"kind": "toggle", "label": "Loop", "value": "looped"}},
            {"id": "level", "content": {"kind": "slider", "label": "Level", "value": "level", "min": 0, "max": 100}},
            {"id": "notes", "content": {"kind": "field", "value": "notes", "placeholder": "Notes"}}
        ],
        "state": {"looped": false, "level": 20, "notes": ""}
    });
    fs::write(file("controls.json"), controls.to_string()).unwrap();
    let applied = place.run(&[
        "board",
        "apply",
        "controls",
        "--file",
        &path("controls.json"),
        "--session",
        "s1",
    ]);
    assert_eq!(result(&applied)["revision"], 1);
    let shot = |name: &str| {
        let taken = place.run(&[
            "snapshot",
            "controls",
            "--out",
            &path(name),
            "--size",
            "320x200",
            "--session",
            "s1",
        ]);
        assert_eq!(result(&taken)["revision"], 1);
        picture(&file(name), 320, 200)
    };
    let unset = shot("controls.png");
    let again = shot("controls-again.png");
    let values = stand_in(
        &place,
        "controls",
        json!([{"click": "loop"}, {"click": "notes"}, {"type": "hello"}]),
    );
    assert_eq!(
        values,
        json!({"looped": true, "level": 20, "notes": "hello"})
    );
    let set = shot("controls-set.png");
    let differ = |one: &image::RgbImage, other: &image::RgbImage| {
        one.pixels()
            .zip(other.pixels())
            .filter(|(ours, theirs)| {
                ours.0
                    .iter()
                    .zip(theirs.0)
                    .any(|(ours, theirs)| ours.abs_diff(theirs) > STEPS)
            })
            .count()
    };
    let (same, changed) = (differ(&unset, &again), differ(&unset, &set));
    assert!(
        changed > 50 && same * 10 < changed,
        "{same} pixels differ between two pictures of the same values, {changed} once they changed"
    );

    // Every golden is checked before any drift fails the test, so that each one's numbers are said.
    let drifted: Vec<String> = [("board-640x400", &small), ("item-320x200", &alone)]
        .into_iter()
        .filter_map(|(name, picture)| against_golden(name, picture))
        .collect();
    assert!(drifted.is_empty(), "{}", drifted.join("\n"));
}
