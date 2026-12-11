//! The socket's threads: one accepts connections, and each connection gets a thread of its own, which reads its
//! call, hands it to the app, and writes the answer back. A slow client never holds up another, and none holds up a
//! frame. A call about the store alone, `content_put` and `content_has`, the thread answers itself.

use std::io::{self, BufReader, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc;
use std::time::Duration;
use std::{process, thread};

use bevy::log::warn;
use symbios_canvas_protocol::{
    Answer, Call, Code, ContentKept, ContentLacking, Failure, MAX_CONTENT_BYTES, MAX_LINE_BYTES,
    Request, read_call, read_line,
};

use super::{Connections, Envelope, Kept, Waker};
use crate::items;
use crate::store::Store;

/// How long a connection may take to send its call, and to take in its answer. The command line does both at once.
const READ_WITHIN: Duration = Duration::from_secs(10);

/// How long the accepting thread rests after a connection it could not take, such as when the process has no file
/// descriptors left, so that it does not spin.
const ACCEPT_REST: Duration = Duration::from_millis(100);

/// Accepts connections on `listener` for as long as the process runs, each served on a thread of its own and
/// counted in `connections` until it has been served. What a put brings is kept in `store`.
pub(super) fn accept(
    listener: UnixListener,
    calls: mpsc::Sender<Envelope>,
    waker: Waker,
    connections: Connections,
    store: Store,
) {
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(stream) => stream,
            Err(error) => {
                warn!("control socket: a connection could not be taken: {error}");
                thread::sleep(ACCEPT_REST);
                continue;
            }
        };
        // Counted before its thread starts, so that an ending canvas never finds it uncounted. A thread that cannot
        // start drops its count with it.
        let counted = connections.count_in();
        let calls = calls.clone();
        let waker = waker.clone();
        let store = store.clone();
        let spawned = thread::Builder::new()
            .name("canvas-connection".into())
            .spawn(move || {
                serve(&stream, &calls, &waker, &store);
                drop(counted);
            });
        if let Err(error) = spawned {
            warn!("control socket: no thread for a connection: {error}");
        }
    }
}

/// Serves one connection: one call, one answer.
fn serve(stream: &UnixStream, calls: &mpsc::Sender<Envelope>, waker: &Waker, store: &Store) {
    let Some(answer) = answer(stream, calls, waker, store) else {
        return;
    };
    // INTENTIONAL: a client that went before its answer has nobody left to tell.
    let _ = write_answer(stream, &answer);
}

/// The answer to the call on `stream`, or `None` for a connection that ended without a word, which is how a client
/// checks that a canvas answers.
fn answer(
    stream: &UnixStream,
    calls: &mpsc::Sender<Envelope>,
    waker: &Waker,
    store: &Store,
) -> Option<Answer> {
    if let Err(error) = stream
        .set_read_timeout(Some(READ_WITHIN))
        .and_then(|()| stream.set_write_timeout(Some(READ_WITHIN)))
    {
        return Some(
            Failure::new(
                Code::Io,
                format!("the canvas could not set up the connection: {error}"),
                "try again",
            )
            .into(),
        );
    }
    let line = match read_line(&mut BufReader::new(stream), MAX_LINE_BYTES) {
        Ok(Some(line)) => line,
        Ok(None) => return None,
        Err(failure) => return Some(failure.into()),
    };
    let call = match read_call(&line) {
        Ok(call) => call,
        Err(failure) => return Some(failure.into()),
    };
    if let Some(answer) = answer_here(&call, store) {
        return Some(answer);
    }
    Some(match prepare(&call, store) {
        Ok(kept) => ask_the_app(call, kept, calls, waker),
        Err(failure) => failure.into(),
    })
}

/// The answer to a call about the store alone, which this thread gives without the app, so that keeping a content
/// or looking for one never waits for a frame, nor holds one up; `None` for any other call.
fn answer_here(call: &Call, store: &Store) -> Option<Answer> {
    match &call.request {
        Request::ContentPut { bytes } => Some(match put_content(store, bytes.as_slice()) {
            Ok(kept) => Answer::done(kept),
            Err(failure) => failure.into(),
        }),
        Request::ContentHas { hashes } => Some(Answer::done(ContentLacking {
            lacking: store.lacking(hashes),
        })),
        _ => None,
    }
}

/// Keeps `bytes` in the store, within [`MAX_CONTENT_BYTES`], which a call line may carry more than.
fn put_content(store: &Store, bytes: &[u8]) -> Result<ContentKept, Failure> {
    if bytes.len() > MAX_CONTENT_BYTES {
        return Err(Failure::new(
            Code::TooLarge,
            format!(
                "the content holds {} bytes, past the cap of {MAX_CONTENT_BYTES}",
                bytes.len()
            ),
            "show less at once: scale an image down, or split a text or a table over several items",
        ));
    }
    Ok(ContentKept {
        hash: store.put(bytes)?,
        size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
    })
}

/// What this thread does for a call before the app sees it, so that it never holds up a frame: an `item_put`'s
/// content is checked, an image decoded, and kept in the store; a `board_apply`'s document is checked whole, and
/// each of its items kept so; and each item a `board_patch` puts is kept so, or its problem noted for the board to
/// tell with the rest. A call without a session keeps nothing.
fn prepare(call: &Call, store: &Store) -> Result<Option<Kept>, Failure> {
    match &call.request {
        Request::ItemPut { item, .. } => {
            call.require_session()?;
            items::keep(store, item).map(|held| Some(Kept::Item(held)))
        }
        Request::BoardApply {
            title,
            items: document,
            layout,
            state,
            ..
        } => {
            call.require_session()?;
            items::keep_document(store, title.as_deref(), document, layout.as_ref(), state)
                .map(|held| Some(Kept::Items(held)))
        }
        Request::BoardPatch { changes, .. } => {
            call.require_session()?;
            items::keep_patch(store, changes).map(|kept| Some(Kept::Changes(kept)))
        }
        _ => Ok(None),
    }
}

/// Hands `call` to the app, wakes its loop, and waits for the answer it gives in its next frame, or for an `events`
/// call once its wait is over: up to [`Request::answer_within`].
fn ask_the_app(
    call: Call,
    kept: Option<Kept>,
    calls: &mpsc::Sender<Envelope>,
    waker: &Waker,
) -> Answer {
    let command = call.request.command();
    let within = call.request.answer_within();
    let (reply, answer) = mpsc::channel();
    if calls.send(Envelope { call, kept, reply }).is_err() {
        return stopped_before_answering(command);
    }
    waker.wake();
    match answer.recv_timeout(within) {
        Ok(answer) => answer,
        // The process id is in the answer itself, as a canvas that keeps a call waiting this long may answer
        // nothing else either.
        Err(mpsc::RecvTimeoutError::Timeout) => Failure::new(
            Code::Internal,
            format!(
                "the canvas (pid {}) did not answer `{command}` within {} s",
                process::id(),
                within.as_secs()
            ),
            format!(
                "this is a bug in the canvas: report it with the command; if it answers nothing any more, end it \
                 with `kill {}` and run `canvas start`",
                process::id()
            ),
        )
        .into(),
        Err(mpsc::RecvTimeoutError::Disconnected) => stopped_before_answering(command),
    }
}

fn stopped_before_answering(command: &str) -> Answer {
    Failure::new(
        Code::NotRunning,
        format!("the canvas stopped before it answered `{command}`"),
        "start it again with `canvas start`",
    )
    .into()
}

fn write_answer(mut stream: &UnixStream, answer: &Answer) -> io::Result<()> {
    let mut line = serde_json::to_vec(answer).map_err(io::Error::other)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, Read as _};

    use symbios_canvas_protocol::{PROTOCOL_VERSION, Request};

    use super::*;
    use crate::control::tests::TestDir;

    /// A listener on a socket of its own, whose calls come out of the returned receiver, as the app would see them.
    fn listening(dir: &TestDir) -> (std::path::PathBuf, mpsc::Receiver<Envelope>) {
        let (path, inbox, _connections) = counted_listening(dir);
        (path, inbox)
    }

    /// [`listening`], with the count of the connections it serves.
    fn counted_listening(
        dir: &TestDir,
    ) -> (std::path::PathBuf, mpsc::Receiver<Envelope>, Connections) {
        let path = dir.join("c.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let (calls, inbox) = mpsc::channel();
        let (wake, _wakes) = mpsc::channel();
        let connections = Connections::default();
        let counted = connections.clone();
        let store = Store::open(&dir.join("store"), u64::MAX).unwrap();
        // The waker's receiver is dropped: waking then fails quietly, as it does once the app's loop has ended.
        thread::spawn(move || accept(listener, calls, Waker::Headless(wake), counted, store));
        (path, inbox, connections)
    }

    #[test]
    fn a_put_reaches_the_app_with_its_content_kept_and_one_the_canvas_cannot_take_does_not() {
        let dir = TestDir::new("conn-put");
        let (path, inbox) = listening(&dir);
        let put = |session: &str, content: &str| {
            format!(
                "{{\"protocol\": {PROTOCOL_VERSION}, {session}\"request\": {{\"command\": \"item_put\", \"board\": \
                 \"plan\", \"item\": {{\"id\": \"note\", \"content\": {content}}}}}}}\n"
            )
        };
        let app = thread::spawn(move || {
            let envelope = inbox.recv().unwrap();
            let kept = envelope.kept.clone();
            envelope.reply.send(Answer::done(())).unwrap();
            (kept, inbox)
        });

        let kept = call(
            &path,
            &put(
                "\"session\": \"s1\", ",
                r#"{"kind": "text", "text": "the plan"}"#,
            ),
        );
        let (held, inbox) = app.join().unwrap();
        let without_session = call(&path, &put("", r#"{"kind": "text", "text": "elsewhere"}"#));
        let broken = call(
            &path,
            &put(
                "\"session\": \"s1\", ",
                r#"{"kind": "image", "image": "iVBORw0KGgoAAAANSUhEUg=="}"#,
            ),
        );

        assert!(kept.is_ok());
        let Some(Kept::Item(held)) = held else {
            panic!("the put came without its item kept: {held:?}")
        };
        let symbios_canvas_protocol::HeldContent::Text { hash, size } = held.content else {
            panic!("{held:?}")
        };
        let store = Store::open(&dir.join("store"), u64::MAX).unwrap();
        assert_eq!((store.get(&hash).unwrap(), size), (b"the plan".to_vec(), 8));
        assert!(
            inbox.try_recv().is_err(),
            "the refused puts did not reach the app"
        );
        assert_eq!(code(&without_session), Code::SessionRequired);
        assert_eq!(code(&broken), Code::BadContent);
        assert_eq!(store.held(), 8, "neither refused put kept anything");
    }

    #[test]
    fn a_document_reaches_the_app_with_its_items_kept_and_one_with_problems_does_not() {
        use symbios_canvas_protocol::{Content, Id, Item};

        let dir = TestDir::new("conn-apply");
        let (path, inbox) = listening(&dir);
        let app = thread::spawn(move || {
            let envelope = inbox.recv().unwrap();
            let kept = envelope.kept.clone();
            envelope.reply.send(Answer::done(())).unwrap();
            (kept, inbox)
        });
        let text = |name: &str| Item {
            id: Id::new(name).unwrap(),
            title: None,
            caption: None,
            content: Content::Text {
                text: format!("about {name}"),
            },
        };
        let apply = |items: Vec<Item>, session: Option<&str>| {
            let request = Request::BoardApply {
                board: Id::new("plan").unwrap(),
                title: None,
                items,
                layout: None,
                state: Default::default(),
                show: false,
                reset_state: false,
            };
            let call = Call::new(session.map(|name| Id::new(name).unwrap()), request);
            format!("{}\n", serde_json::to_string(&call).unwrap())
        };

        let applied = call(&path, &apply(vec![text("a"), text("b")], Some("s1")));
        let (kept, inbox) = app.join().unwrap();
        let refused = call(&path, &apply(vec![text("a"), text("a")], Some("s1")));
        let without_session = call(&path, &apply(vec![text("c")], None));

        assert!(applied.is_ok());
        let Some(Kept::Items(held)) = kept else {
            panic!("the document came without its items kept: {kept:?}")
        };
        let ids: Vec<&str> = held.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
        let Answer::Failed(failure) = refused else {
            panic!("{refused:?}")
        };
        assert_eq!(failure.code, Code::BadDocument);
        assert_eq!(failure.problems[0].at, "items[1]");
        assert_eq!(code(&without_session), Code::SessionRequired);
        assert!(
            inbox.try_recv().is_err(),
            "neither refused document reached the app"
        );
    }

    #[test]
    fn a_content_is_kept_and_looked_for_without_the_app_and_an_item_names_it_by_its_hash() {
        let dir = TestDir::new("conn-content");
        let (path, inbox) = listening(&dir);
        let line = |request: Request, session: Option<&str>| {
            let call = Call::new(
                session.map(|name| symbios_canvas_protocol::Id::new(name).unwrap()),
                request,
            );
            format!("{}\n", serde_json::to_string(&call).unwrap())
        };
        let bytes = symbios_canvas_protocol::Bytes(b"the plan".to_vec());
        let hash = symbios_canvas_protocol::ContentHash::of(b"the plan");
        let never = symbios_canvas_protocol::ContentHash::of(b"never put");

        let before = call(
            &path,
            &line(
                Request::ContentHas {
                    hashes: vec![hash.clone(), never.clone()],
                },
                None,
            ),
        );
        let kept = call(&path, &line(Request::ContentPut { bytes }, None));
        let after = call(
            &path,
            &line(
                Request::ContentHas {
                    hashes: vec![never.clone(), hash.clone(), never.clone()],
                },
                Some("s1"),
            ),
        );
        let too_large = call(
            &path,
            &line(
                Request::ContentPut {
                    bytes: symbios_canvas_protocol::Bytes(vec![0; MAX_CONTENT_BYTES + 1]),
                },
                None,
            ),
        );
        let app = thread::spawn(move || {
            let envelope = inbox.recv().unwrap();
            let kept = envelope.kept.clone();
            envelope.reply.send(Answer::done(())).unwrap();
            (kept, inbox)
        });
        let item = symbios_canvas_protocol::Item {
            id: symbios_canvas_protocol::Id::new("note").unwrap(),
            title: None,
            caption: None,
            content: symbios_canvas_protocol::Content::Stored {
                kind: symbios_canvas_protocol::Kind::Text,
                hash: hash.clone(),
                alt: None,
            },
        };
        let put = call(
            &path,
            &line(
                Request::ItemPut {
                    board: symbios_canvas_protocol::Id::new("plan").unwrap(),
                    item: item.clone(),
                },
                Some("s1"),
            ),
        );
        let (held, inbox) = app.join().unwrap();
        let lacking_item = symbios_canvas_protocol::Item {
            content: symbios_canvas_protocol::Content::Stored {
                kind: symbios_canvas_protocol::Kind::Text,
                hash: never.clone(),
                alt: None,
            },
            ..item
        };
        let refused = call(
            &path,
            &line(
                Request::ItemPut {
                    board: symbios_canvas_protocol::Id::new("plan").unwrap(),
                    item: lacking_item,
                },
                Some("s1"),
            ),
        );

        assert_eq!(
            before,
            Answer::done(ContentLacking {
                lacking: vec![hash.clone(), never.clone()]
            })
        );
        assert_eq!(
            kept,
            Answer::done(ContentKept {
                hash: hash.clone(),
                size: 8
            })
        );
        assert_eq!(
            after,
            Answer::done(ContentLacking {
                lacking: vec![never.clone()]
            }),
            "each once, with or without a session"
        );
        assert_eq!(code(&too_large), Code::TooLarge);
        assert!(put.is_ok());
        let Some(Kept::Item(held)) = held else {
            panic!("the put came without its item kept: {held:?}")
        };
        assert_eq!(
            held.content,
            symbios_canvas_protocol::HeldContent::Text {
                hash: hash.to_string(),
                size: 8
            }
        );
        assert_eq!(code(&refused), Code::NoSuchContent);
        assert!(
            inbox.try_recv().is_err(),
            "the content calls and the refused put never reached the app"
        );
    }

    fn call(path: &std::path::Path, line: &str) -> Answer {
        let mut stream = UnixStream::connect(path).unwrap();
        // INTENTIONAL: a canvas that refuses a long line may hang up before the last of it is sent.
        let _ = stream.write_all(line.as_bytes());
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer).unwrap();
        serde_json::from_str(&answer).unwrap()
    }

    fn code(answer: &Answer) -> Code {
        match answer {
            Answer::Failed(failure) => failure.code,
            Answer::Done(result) => panic!("done: {result}"),
        }
    }

    #[test]
    fn a_call_reaches_the_app_and_its_answer_comes_back_on_the_same_connection() {
        let dir = TestDir::new("conn-call");
        let (path, inbox) = listening(&dir);
        let app = thread::spawn(move || {
            let envelope = inbox.recv().unwrap();
            assert_eq!(envelope.call.request, Request::Status);
            envelope
                .reply
                .send(Answer::done(serde_json::json!({"here": true})))
                .unwrap();
        });

        let answer = call(
            &path,
            &format!(
                "{{\"protocol\": {PROTOCOL_VERSION}, \"request\": {{\"command\": \"status\"}}}}\n"
            ),
        );

        assert_eq!(answer, Answer::done(serde_json::json!({"here": true})));
        app.join().unwrap();
    }

    #[test]
    fn a_call_that_does_not_read_is_refused_without_the_app() {
        let dir = TestDir::new("conn-bad");
        let (path, inbox) = listening(&dir);

        assert_eq!(code(&call(&path, "not json\n")), Code::BadRequest);
        assert_eq!(
            code(&call(
                &path,
                "{\"protocol\": 9, \"request\": {\"command\": \"board_list\"}}\n"
            )),
            Code::ProtocolMismatch
        );
        assert!(inbox.try_recv().is_err(), "nothing reached the app");
    }

    #[test]
    fn a_line_past_the_cap_is_refused_for_its_length_where_reading_passes_it() {
        let dir = TestDir::new("conn-long");
        let (path, inbox) = listening(&dir);
        let line = "x".repeat(MAX_LINE_BYTES + 4096);

        let answer = call(&path, &line);

        assert_eq!(code(&answer), Code::TooLarge);
        assert!(inbox.try_recv().is_err());
    }

    #[test]
    fn a_connection_that_ends_without_a_word_gets_no_answer() {
        let dir = TestDir::new("conn-probe");
        let (path, _inbox) = listening(&dir);
        let mut stream = UnixStream::connect(&path).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();

        let mut rest = Vec::new();
        stream.read_to_end(&mut rest).unwrap();

        assert!(rest.is_empty(), "{}", String::from_utf8_lossy(&rest));
    }

    #[test]
    fn settling_waits_for_an_answer_on_its_way_and_no_longer_than_it_is_given() {
        let dir = TestDir::new("conn-settle");
        let (path, inbox, connections) = counted_listening(&dir);
        let client = thread::spawn(move || {
            call(
                &path,
                &format!(
                    "{{\"protocol\": {PROTOCOL_VERSION}, \"request\": {{\"command\": \"status\"}}}}\n"
                ),
            )
        });
        // The call has reached the app, and its answer is still to come.
        let envelope = inbox.recv().unwrap();

        let while_waiting = connections.settle(Duration::from_millis(50));
        // The app ends with the call unanswered; the connection says so, and is served.
        drop(envelope);
        let once_answered = connections.settle(Duration::from_secs(10));

        assert!(!while_waiting, "an answer on its way is waited for");
        assert!(once_answered);
        assert_eq!(code(&client.join().unwrap()), Code::NotRunning);
    }

    #[test]
    fn a_call_the_app_drops_unanswered_says_the_canvas_stopped() {
        let dir = TestDir::new("conn-drop");
        let (path, inbox) = listening(&dir);
        // The app ending with the call still waiting: its reply goes with it.
        let app = thread::spawn(move || drop(inbox.recv().unwrap()));

        let answer = call(
            &path,
            &format!(
                "{{\"protocol\": {PROTOCOL_VERSION}, \"request\": {{\"command\": \"stop\"}}}}\n"
            ),
        );

        app.join().unwrap();
        assert_eq!(code(&answer), Code::NotRunning);
    }
}
