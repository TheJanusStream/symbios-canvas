//! The app's side of the socket: each frame answers the calls that the socket's threads handed over since the last.

use std::sync::{Mutex, PoisonError, mpsc};
use std::time::Instant;

use bevy::prelude::*;
use symbios_canvas_protocol::{
    Answer, BoardShown, Call, Code, Failure, Id, PROTOCOL_VERSION, Request, Status, check_label,
    describe,
};

use super::{Envelope, Kept};
use crate::boards::{Boards, Document, no_such_board};
use crate::stand_in::{self, StandIn};
use crate::tabs::Tabs;

/// The calls waiting for the app, handed over by the socket's threads.
#[derive(Resource)]
pub struct Inbox(Mutex<mpsc::Receiver<Envelope>>);

impl Inbox {
    /// An inbox that `receiver`'s sender fills.
    pub fn new(receiver: mpsc::Receiver<Envelope>) -> Self {
        Self(Mutex::new(receiver))
    }

    /// Every call waiting, oldest first.
    fn take(&self) -> Vec<Envelope> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .try_iter()
            .collect()
    }
}

/// When the canvas started, for `status`.
#[derive(Resource)]
pub struct Started(pub Instant);

/// Answers every call waiting, in the order they came. A `snapshot` is taken over a few frames, and answered once its
/// picture is taken ([`crate::snapshot`]); it shows the board as this call's turn finds it.
///
/// Exclusive, as later requests may need any part of the world; a frame with nothing waiting costs one `try_recv`.
pub fn answer_calls(world: &mut World) {
    for envelope in world.resource::<Inbox>().take() {
        if matches!(envelope.call.request, Request::Snapshot { .. }) {
            crate::snapshot::ask(world, &envelope.call, envelope.reply);
            continue;
        }
        let answer = answer(world, &envelope.call, envelope.kept);
        // INTENTIONAL: the client may have stopped waiting; there is nobody left to tell.
        let _ = envelope.reply.send(answer);
    }
}

/// The answer to one call, with what the socket's thread kept for it. A request reaches only the boards of the
/// session it comes from.
fn answer(world: &mut World, call: &Call, kept: Option<Kept>) -> Answer {
    match try_answer(world, call, kept) {
        Ok(answer) => answer,
        Err(failure) => failure.into(),
    }
}

fn try_answer(world: &mut World, call: &Call, kept: Option<Kept>) -> Result<Answer, Failure> {
    Ok(match &call.request {
        Request::Status => Answer::done(status(world)),
        // A canvas started for tests lists the requests for tests among those it answers.
        Request::Describe => Answer::done(describe::description_when(
            world.contains_resource::<StandIn>(),
        )),
        Request::Stop => {
            info!("stopping at a client's request");
            world.write_message(AppExit::Success);
            Answer::done(())
        }
        Request::BoardNew { board, title } => {
            let session = call.require_session()?;
            check_label("title", title)?;
            let made = world.resource_mut::<Boards>().make(session, board, title)?;
            retab(world, session, board);
            Answer::done(made)
        }
        Request::BoardApply {
            board,
            title,
            layout,
            state,
            show,
            reset_state,
            ..
        } => {
            let session = call.require_session()?;
            let Some(Kept::Items(items)) = kept else {
                return Err(not_kept(call));
            };
            let document = Document {
                title: title.as_deref().unwrap_or(board.as_str()).to_owned(),
                items,
                layout: layout.clone(),
                state: state.clone(),
            };
            let applied =
                world
                    .resource_mut::<Boards>()
                    .apply(session, board, document, *reset_state)?;
            retab(world, session, board);
            if *show {
                world.resource_mut::<Tabs>().show(session, board);
            }
            Answer::done(applied)
        }
        Request::BoardPatch {
            board,
            changes,
            show,
        } => {
            let session = call.require_session()?;
            let Some(Kept::Changes(kept)) = kept else {
                return Err(not_kept(call));
            };
            let patched = world
                .resource_mut::<Boards>()
                .patch(session, board, changes, kept)?;
            retab(world, session, board);
            if *show {
                world.resource_mut::<Tabs>().show(session, board);
            }
            Answer::done(patched)
        }
        Request::ItemPut { board, .. } => {
            let session = call.require_session()?;
            let Some(Kept::Item(item)) = kept else {
                return Err(not_kept(call));
            };
            let written = world
                .resource_mut::<Boards>()
                .put_item(session, board, item)?;
            retab(world, session, board);
            Answer::done(written)
        }
        Request::ItemRemove { board, item } => {
            let session = call.require_session()?;
            let removed = world
                .resource_mut::<Boards>()
                .remove_item(session, board, item)?;
            retab(world, session, board);
            Answer::done(removed)
        }
        Request::LayoutSet { board, layout } => {
            let session = call.require_session()?;
            let written =
                world
                    .resource_mut::<Boards>()
                    .set_layout(session, board, layout.clone())?;
            retab(world, session, board);
            Answer::done(written)
        }
        Request::StateGet { board, names } => {
            let session = call.require_session()?;
            Answer::done(world.resource::<Boards>().state(session, board, names)?)
        }
        // Values are no revision: the board's tab is not marked.
        Request::StateSet { board, values } => {
            let session = call.require_session()?;
            let written = world
                .resource_mut::<Boards>()
                .set_state(session, board, values)?;
            Answer::done(written)
        }
        Request::BoardList { all } => {
            let session = if *all {
                None
            } else {
                Some(call.require_session()?)
            };
            Answer::done(world.resource::<Boards>().list(session))
        }
        Request::BoardGet { board, revision } => {
            let session = call.require_session()?;
            Answer::done(world.resource::<Boards>().get(session, board, *revision)?)
        }
        Request::BoardRemove { board } => {
            let session = call.require_session()?;
            let removed = world.resource_mut::<Boards>().remove(session, board)?;
            world.resource_mut::<Tabs>().remove(session, board);
            if let Some(mut stand_in) = world.get_resource_mut::<StandIn>() {
                stand_in.forget(session, board);
            }
            Answer::done(removed)
        }
        Request::BoardShow { board } => {
            let session = call.require_session()?;
            if world.resource::<Boards>().find(session, board).is_none() {
                return Err(no_such_board(board));
            }
            world.resource_mut::<Tabs>().show(session, board);
            Answer::done(BoardShown {
                board: board.clone(),
            })
        }
        Request::ContentPut { .. } | Request::ContentHas { .. } => {
            return Err(Failure::new(
                Code::Internal,
                format!(
                    "`{}` reached the app, and the socket's thread answers it",
                    call.request.command()
                ),
                "this is a bug in the canvas: report it with the command",
            ));
        }
        Request::Snapshot { .. } => {
            return Err(Failure::new(
                Code::Internal,
                "`snapshot` was to be answered in one frame, and a picture takes several",
                "this is a bug in the canvas: report it with the command",
            ));
        }
        // Only a canvas started for tests takes it; one with a window refuses it.
        Request::StandIn { board, input, size } => {
            let session = call.require_session()?;
            Answer::done(stand_in::answer(world, session, board, input, *size)?)
        }
        other => {
            let command = other.command();
            let arrives = describe::NOT_YET
                .iter()
                .find(|(later, _)| *later == command)
                .map_or("a later build answers it", |(_, arrives)| arrives);
            return Err(Failure::new(
                Code::Internal,
                format!("this canvas build does not answer `{command}` yet: {arrives}"),
                "`canvas kinds` lists the requests this canvas answers; a later build answers the rest",
            ));
        }
    })
}

/// The failure for a call that puts items and reached the app without the socket's thread having kept them.
fn not_kept(call: &Call) -> Failure {
    Failure::new(
        Code::Internal,
        format!(
            "`{}` reached the app without its items kept",
            call.request.command()
        ),
        "this is a bug in the canvas: report it with the command",
    )
}

/// Brings the board's tab up to date with the board: its title, and its revision, which marks the tab when it
/// changed. A board that is not there has no tab to bring up to date.
fn retab(world: &mut World, session: &Id, board: &Id) {
    let Some((title, revision)) = world
        .resource::<Boards>()
        .find(session, board)
        .map(|found| (found.title.clone(), found.revision))
    else {
        return;
    };
    world
        .resource_mut::<Tabs>()
        .put(session, board, &title, revision);
}

fn status(world: &World) -> Status {
    let boards = world.resource::<Boards>();
    Status {
        app: env!("CARGO_PKG_VERSION").to_owned(),
        protocol: PROTOCOL_VERSION,
        uptime_secs: world.resource::<Started>().0.elapsed().as_secs(),
        sessions: boards.sessions(),
        boards: boards.count(),
        pid: std::process::id(),
    }
}

#[cfg(test)]
mod tests {
    use symbios_canvas_protocol::{Change, Content, Item, ItemSet};

    use super::*;
    use crate::control::tests::TestDir;
    use crate::items;
    use crate::store::Store;

    fn world_with_inbox() -> (World, mpsc::Sender<Envelope>) {
        let (calls, inbox) = mpsc::channel();
        let mut world = World::new();
        world.init_resource::<Messages<AppExit>>();
        world.init_resource::<Boards>();
        world.init_resource::<Tabs>();
        world.insert_resource(Inbox::new(inbox));
        world.insert_resource(Started(Instant::now()));
        (world, calls)
    }

    fn id(name: &str) -> Id {
        Id::new(name).unwrap()
    }

    /// The answer to `request` from `session`, or from no session.
    fn from(world: &mut World, session: Option<&str>, request: Request) -> Answer {
        answer(world, &Call::new(session.map(id), request), None)
    }

    /// The answer to an `item_put` of a text from `session`, its content kept in `store` first, as the socket's
    /// thread keeps it.
    fn put_text(
        world: &mut World,
        store: &Store,
        session: &str,
        board: &str,
        text: &str,
    ) -> Answer {
        let item = Item {
            id: id("note"),
            title: None,
            caption: None,
            content: Content::Text { text: text.into() },
        };
        let kept = items::keep(store, &item).unwrap();
        let request = Request::ItemPut {
            board: id(board),
            item,
        };
        answer(
            world,
            &Call::new(Some(id(session)), request),
            Some(Kept::Item(kept)),
        )
    }

    fn done(answer: Answer) -> serde_json::Value {
        match answer {
            Answer::Done(result) => result,
            Answer::Failed(failure) => panic!("failed: {failure:?}"),
        }
    }

    fn failed(answer: Answer) -> Failure {
        match answer {
            Answer::Failed(failure) => failure,
            Answer::Done(result) => panic!("done: {result}"),
        }
    }

    fn board_new(board: &str, title: &str) -> Request {
        Request::BoardNew {
            board: id(board),
            title: title.to_owned(),
        }
    }

    fn ask(calls: &mpsc::Sender<Envelope>, request: Request) -> mpsc::Receiver<Answer> {
        let (reply, answer) = mpsc::channel();
        let call = Call::new(Some(Id::new("s1").unwrap()), request);
        calls
            .send(Envelope {
                call,
                kept: None,
                reply,
            })
            .unwrap();
        answer
    }

    fn exits(world: &World) -> Vec<AppExit> {
        let messages = world.resource::<Messages<AppExit>>();
        messages.get_cursor().read(messages).cloned().collect()
    }

    #[test]
    fn every_call_waiting_is_answered_in_one_frame_in_order() {
        let (mut world, calls) = world_with_inbox();
        let first = ask(&calls, Request::Status);
        let second = ask(&calls, Request::Status);

        answer_calls(&mut world);

        for answer in [first, second] {
            assert!(answer.try_recv().unwrap().is_ok());
        }
        assert!(exits(&world).is_empty());
    }

    #[test]
    fn status_names_the_build_the_protocol_and_the_process() {
        let (mut world, calls) = world_with_inbox();
        let answer = ask(&calls, Request::Status);

        answer_calls(&mut world);

        let Answer::Done(result) = answer.try_recv().unwrap() else {
            panic!("status failed");
        };
        let status: Status = serde_json::from_value(result).unwrap();
        assert_eq!(status.app, env!("CARGO_PKG_VERSION"));
        // The build a description's `since` is compared with is the one a running canvas reports.
        assert_eq!(status.app, symbios_canvas_protocol::describe::BUILD);
        assert_eq!(status.protocol, PROTOCOL_VERSION);
        assert_eq!(status.pid, std::process::id());
    }

    #[test]
    fn stop_answers_null_and_ends_the_app_as_closing_its_window_does() {
        let (mut world, calls) = world_with_inbox();
        let answer = ask(&calls, Request::Stop);

        answer_calls(&mut world);

        assert_eq!(
            answer.try_recv().unwrap(),
            Answer::Done(serde_json::Value::Null)
        );
        assert_eq!(exits(&world), [AppExit::Success]);
    }

    #[test]
    fn a_request_this_build_cannot_answer_yet_says_which_milestone_brings_it() {
        let (mut world, calls) = world_with_inbox();
        let answer = ask(
            &calls,
            Request::Events {
                since: 0,
                wait_secs: 0,
            },
        );

        answer_calls(&mut world);

        let Answer::Failed(failure) = answer.try_recv().unwrap() else {
            panic!("events was answered");
        };
        assert_eq!(failure.code, Code::Internal);
        assert!(
            failure.message.contains("`events`") && failure.message.contains("M2"),
            "{}",
            failure.message
        );
    }

    #[test]
    fn a_snapshot_is_taken_over_frames_and_not_answered_in_the_frame_it_came() {
        let (mut world, calls) = world_with_inbox();
        // A canvas without a window has no snapshots: it refuses at once, and says why.
        let headless = ask(
            &calls,
            Request::Snapshot {
                board: id("plan"),
                item: None,
                size: None,
            },
        );
        answer_calls(&mut world);
        let Answer::Failed(failure) = headless.try_recv().unwrap() else {
            panic!("a canvas without a window took a snapshot");
        };
        assert!(
            failure.message.contains("CANVAS_HEADLESS"),
            "{}",
            failure.message
        );

        // With a window, the call waits its turn for a picture; the frame does not answer it.
        world.init_resource::<crate::snapshot::Snapshots>();
        done(from(&mut world, Some("s1"), board_new("plan", "The plan")));
        let taken = ask(
            &calls,
            Request::Snapshot {
                board: id("plan"),
                item: None,
                size: None,
            },
        );
        answer_calls(&mut world);
        assert!(matches!(taken.try_recv(), Err(mpsc::TryRecvError::Empty)));
    }

    /// A request of every command the protocol has, in its order.
    fn every_request() -> Vec<Request> {
        let item = Item {
            id: id("note"),
            title: None,
            caption: None,
            content: Content::Text { text: "n".into() },
        };
        vec![
            Request::Status,
            Request::Stop,
            Request::Describe,
            board_new("plan", "The plan"),
            Request::BoardApply {
                board: id("plan"),
                title: None,
                items: vec![],
                layout: None,
                state: Default::default(),
                show: false,
                reset_state: false,
            },
            Request::BoardPatch {
                board: id("plan"),
                changes: vec![],
                show: false,
            },
            Request::BoardList { all: false },
            Request::BoardGet {
                board: id("plan"),
                revision: None,
            },
            Request::BoardRemove { board: id("plan") },
            Request::BoardShow { board: id("plan") },
            Request::ItemPut {
                board: id("plan"),
                item,
            },
            Request::ItemRemove {
                board: id("plan"),
                item: id("note"),
            },
            Request::LayoutSet {
                board: id("plan"),
                layout: None,
            },
            Request::StateGet {
                board: id("plan"),
                names: vec![],
            },
            Request::StateSet {
                board: id("plan"),
                values: Default::default(),
            },
            Request::ContentPut {
                bytes: symbios_canvas_protocol::Bytes(b"n".to_vec()),
            },
            Request::ContentHas { hashes: vec![] },
            Request::Snapshot {
                board: id("plan"),
                item: None,
                size: None,
            },
            Request::Events {
                since: 0,
                wait_secs: 0,
            },
            Request::StandIn {
                board: id("plan"),
                input: vec![],
                size: None,
            },
        ]
    }

    #[test]
    fn describe_lists_exactly_the_requests_this_build_answers() {
        let (mut world, _calls) = world_with_inbox();
        let requests = every_request();
        let commands: Vec<&str> = requests.iter().map(Request::command).collect();
        assert_eq!(commands, Request::COMMANDS, "a request of every command");

        // Every request, from a session, to a canvas with nothing on it: those this build does not answer yet say
        // so, and no other does.
        let not_yet: Vec<&str> = requests
            .into_iter()
            .filter_map(|request| {
                let command = request.command();
                match from(&mut world, Some("s1"), request) {
                    Answer::Failed(failure) if failure.message.contains("yet") => Some(command),
                    _ => None,
                }
            })
            .collect();
        let later: Vec<&str> = describe::NOT_YET
            .iter()
            .map(|(command, _)| *command)
            .collect();
        assert_eq!(not_yet, later);

        let described: describe::Description =
            serde_json::from_value(done(from(&mut world, None, Request::Describe))).unwrap();
        assert_eq!(described.requests, describe::answered());
        assert_eq!(described, describe::description());
        assert_eq!(described.build, env!("CARGO_PKG_VERSION"));
        assert!(
            !described
                .requests
                .iter()
                .any(|command| later.contains(&command.as_str()))
        );
        assert!(
            described
                .requests
                .iter()
                .any(|command| command == "describe")
        );
    }

    #[test]
    fn a_layout_set_makes_a_revision_marks_the_tab_and_names_an_item_the_board_lacks() {
        let (mut world, _calls) = world_with_inbox();
        let dir = TestDir::new("answer-layout");
        let store = Store::open(&dir.join("store"), u64::MAX).unwrap();
        done(from(&mut world, Some("s1"), board_new("plan", "The plan")));
        done(put_text(&mut world, &store, "s1", "plan", "the plan"));
        world.resource_mut::<Tabs>().look();
        let layout_set = |wire: serde_json::Value| Request::LayoutSet {
            board: id("plan"),
            layout: serde_json::from_value(wire).unwrap(),
        };

        let set = done(from(
            &mut world,
            Some("s1"),
            layout_set(serde_json::json!({"row": [{"item": "note"}]})),
        ));
        let marked = world.resource::<Tabs>().tabs()[0].is_marked();
        let unknown = failed(from(
            &mut world,
            Some("s1"),
            layout_set(serde_json::json!({"row": [{"item": "note"}, {"item": "figure"}]})),
        ));
        let elsewhere = failed(from(
            &mut world,
            Some("s2"),
            layout_set(serde_json::json!({"item": "note"})),
        ));
        let default = done(from(
            &mut world,
            Some("s1"),
            layout_set(serde_json::Value::Null),
        ));

        assert_eq!(set, serde_json::json!({"board": "plan", "revision": 3}));
        assert!(marked, "a new layout marks the tab");
        assert_eq!(unknown.code, Code::BadLayout);
        assert_eq!(elsewhere.code, Code::NoSuchBoard);
        assert_eq!(default, serde_json::json!({"board": "plan", "revision": 4}));
    }

    #[test]
    fn two_sessions_keep_boards_side_by_side_and_neither_changes_the_others() {
        let (mut world, _calls) = world_with_inbox();
        done(from(&mut world, Some("s1"), board_new("plan", "The plan")));
        done(from(
            &mut world,
            Some("s2"),
            board_new("plan", "Road layout"),
        ));

        // s2 renames, removes and shows only its own `plan`; s1's stays as it was.
        done(from(&mut world, Some("s2"), board_new("plan", "Roads")));
        let shown = from(
            &mut world,
            Some("s2"),
            Request::BoardShow { board: id("plan") },
        );
        let removed = done(from(
            &mut world,
            Some("s2"),
            Request::BoardRemove { board: id("plan") },
        ));
        let not_shown = failed(from(
            &mut world,
            Some("s2"),
            Request::BoardShow { board: id("plan") },
        ));
        let not_got = failed(from(
            &mut world,
            Some("s2"),
            Request::BoardGet {
                board: id("plan"),
                revision: None,
            },
        ));

        assert!(shown.is_ok());
        assert_eq!(removed["removed"], true);
        assert_eq!(not_shown.code, Code::NoSuchBoard);
        assert_eq!(not_got.code, Code::NoSuchBoard);
        let s1 = done(from(
            &mut world,
            Some("s1"),
            Request::BoardGet {
                board: id("plan"),
                revision: None,
            },
        ));
        assert_eq!(
            (s1["title"].as_str(), s1["revision"].as_u64()),
            (Some("The plan"), Some(1))
        );
        let tabs: Vec<(String, String)> = world
            .resource::<Tabs>()
            .tabs()
            .iter()
            .map(|tab| (tab.session.to_string(), tab.title.clone()))
            .collect();
        assert_eq!(tabs, [("s1".to_owned(), "The plan".to_owned())]);
    }

    #[test]
    fn a_document_makes_the_board_and_its_tab_and_the_same_document_again_changes_nothing() {
        let (mut world, _calls) = world_with_inbox();
        let dir = TestDir::new("answer-apply");
        let store = Store::open(&dir.join("store"), u64::MAX).unwrap();
        let apply = |world: &mut World, caption: &str| {
            let items = vec![Item {
                id: id("note"),
                title: None,
                caption: Some(caption.into()),
                content: Content::Text {
                    text: "the plan".into(),
                },
            }];
            let kept =
                items::keep_document(&store, None, &items, None, &Default::default()).unwrap();
            let request = Request::BoardApply {
                board: id("plan"),
                title: None,
                items,
                layout: None,
                state: Default::default(),
                show: false,
                reset_state: false,
            };
            answer(
                world,
                &Call::new(Some(id("s1")), request),
                Some(Kept::Items(kept)),
            )
        };

        let made = done(apply(&mut world, "first"));
        world.resource_mut::<Tabs>().look();
        let again = done(apply(&mut world, "first"));
        let unmarked = world.resource::<Tabs>().tabs()[0].is_marked();
        let changed = done(apply(&mut world, "second"));
        let marked = world.resource::<Tabs>().tabs()[0].is_marked();
        let unkept = failed(from(
            &mut world,
            Some("s1"),
            Request::BoardApply {
                board: id("plan"),
                title: None,
                items: vec![],
                layout: None,
                state: Default::default(),
                show: false,
                reset_state: false,
            },
        ));

        let applied = |revision: u64, created: bool, changed: bool| serde_json::json!({"board": "plan", "revision": revision, "created": created, "changed": changed});
        assert_eq!(made, applied(1, true, true));
        assert_eq!(again, applied(1, false, false));
        assert_eq!(changed, applied(2, false, true));
        assert!(!unmarked && marked, "only the change marks the tab");
        assert_eq!(
            world.resource::<Tabs>().tabs()[0].title,
            "plan",
            "a document without a title gives the board its id"
        );
        // Items the socket's thread did not keep are a bug, and say so.
        assert_eq!(unkept.code, Code::Internal);
    }

    #[test]
    fn a_patch_is_one_revision_that_marks_the_tab_and_gives_it_its_title() {
        let (mut world, _calls) = world_with_inbox();
        let dir = TestDir::new("answer-patch");
        let store = Store::open(&dir.join("store"), u64::MAX).unwrap();
        done(from(&mut world, Some("s1"), board_new("plan", "The plan")));
        world.resource_mut::<Tabs>().look();
        let patch = |world: &mut World, changes: Vec<Change>| {
            let kept = items::keep_patch(&store, &changes).unwrap();
            let request = Request::BoardPatch {
                board: id("plan"),
                changes,
                show: false,
            };
            answer(
                world,
                &Call::new(Some(id("s1")), request),
                Some(Kept::Changes(kept)),
            )
        };
        let note = Change::Put(Item {
            id: id("note"),
            title: None,
            caption: None,
            content: Content::Text {
                text: "the plan".into(),
            },
        });
        let caption = |item: &str| {
            Change::Set(ItemSet {
                item: id(item),
                title: None,
                caption: Some(Some("read me".into())),
                alt: None,
            })
        };

        let patched = done(patch(
            &mut world,
            vec![note, caption("note"), Change::Title("Plan B".into())],
        ));
        let tab = world.resource::<Tabs>().tabs()[0].clone();
        let refused = failed(patch(
            &mut world,
            vec![Change::Remove(id("note")), caption("note")],
        ));
        let unkept = failed(from(
            &mut world,
            Some("s1"),
            Request::BoardPatch {
                board: id("plan"),
                changes: vec![],
                show: false,
            },
        ));
        let board = done(from(
            &mut world,
            Some("s1"),
            Request::BoardGet {
                board: id("plan"),
                revision: None,
            },
        ));

        assert_eq!(
            patched,
            serde_json::json!({"board": "plan", "revision": 2, "changed": true})
        );
        assert!(tab.is_marked(), "the patch marks the tab");
        assert_eq!(tab.title, "Plan B");
        assert_eq!(refused.code, Code::BadDocument);
        let at: Vec<&str> = refused
            .problems
            .iter()
            .map(|problem| problem.at.as_str())
            .collect();
        assert_eq!(at, ["changes[1]"], "the set after the remove finds no item");
        assert_eq!(unkept.code, Code::Internal);
        assert_eq!(
            (
                board["revision"].as_u64(),
                board["items"][0]["caption"].as_str()
            ),
            (Some(2), Some("read me")),
            "the refused patch changed nothing"
        );
    }

    #[test]
    fn an_item_put_and_removed_makes_revisions_and_marks_the_boards_tab() {
        let (mut world, _calls) = world_with_inbox();
        let dir = TestDir::new("answer-items");
        let store = Store::open(&dir.join("store"), u64::MAX).unwrap();
        done(from(&mut world, Some("s1"), board_new("plan", "The plan")));
        world.resource_mut::<Tabs>().look();

        let put = done(put_text(&mut world, &store, "s1", "plan", "the plan"));
        let marked = world.resource::<Tabs>().tabs()[0].is_marked();
        world.resource_mut::<Tabs>().look();
        let again = done(put_text(&mut world, &store, "s1", "plan", "the plan"));
        let unmarked = world.resource::<Tabs>().tabs()[0].is_marked();
        let removed = done(from(
            &mut world,
            Some("s1"),
            Request::ItemRemove {
                board: id("plan"),
                item: id("note"),
            },
        ));
        let elsewhere = failed(put_text(&mut world, &store, "s2", "plan", "not here"));

        assert_eq!(
            put,
            serde_json::json!({"board": "plan", "item": "note", "revision": 2, "replaced": false})
        );
        assert!(marked, "a put marks the tab");
        assert_eq!(
            (again["revision"].as_u64(), again["replaced"].as_bool()),
            (Some(2), Some(true))
        );
        assert!(
            !unmarked,
            "a put that changes nothing leaves the tab unmarked"
        );
        assert_eq!(
            removed,
            serde_json::json!({"board": "plan", "item": "note", "revision": 3, "removed": true})
        );
        assert_eq!(elsewhere.code, Code::NoSuchBoard);
        let board = done(from(
            &mut world,
            Some("s1"),
            Request::BoardGet {
                board: id("plan"),
                revision: None,
            },
        ));
        assert_eq!(board["items"], serde_json::json!([]));
    }

    #[test]
    fn boards_list_in_tab_order_and_status_counts_them() {
        let (mut world, _calls) = world_with_inbox();
        done(from(&mut world, Some("s1"), board_new("plan", "The plan")));
        done(from(
            &mut world,
            Some("s2"),
            board_new("plan", "Road layout"),
        ));
        done(from(&mut world, Some("s1"), board_new("notes", "Notes")));

        let own = done(from(
            &mut world,
            Some("s1"),
            Request::BoardList { all: false },
        ));
        let all = done(from(&mut world, None, Request::BoardList { all: true }));
        let status = done(from(&mut world, None, Request::Status));

        let boards = |list: &serde_json::Value| -> Vec<String> {
            list["boards"]
                .as_array()
                .unwrap()
                .iter()
                .map(|board| {
                    format!(
                        "{}/{}",
                        board["session"].as_str().unwrap(),
                        board["board"].as_str().unwrap()
                    )
                })
                .collect()
        };
        assert_eq!(boards(&own), ["s1/plan", "s1/notes"]);
        assert_eq!(boards(&all), ["s1/plan", "s2/plan", "s1/notes"]);
        assert_eq!(
            (status["sessions"].as_u64(), status["boards"].as_u64()),
            (Some(2), Some(3))
        );
    }

    #[test]
    fn board_show_brings_the_tab_to_the_front_and_marks_it() {
        let (mut world, _calls) = world_with_inbox();
        done(from(&mut world, Some("s1"), board_new("plan", "The plan")));
        done(from(&mut world, Some("s1"), board_new("notes", "Notes")));
        world.resource_mut::<Tabs>().pick(0);

        let shown = done(from(
            &mut world,
            Some("s1"),
            Request::BoardShow { board: id("notes") },
        ));

        assert_eq!(shown["board"], "notes");
        let tabs = world.resource::<Tabs>();
        let front = tabs.front_tab().unwrap();
        assert_eq!(front.board, id("notes"));
        assert!(front.is_marked());
    }

    #[test]
    fn an_apply_or_a_patch_with_show_brings_its_tab_to_the_front_once_it_is_done() {
        let (mut world, _calls) = world_with_inbox();
        let dir = TestDir::new("answer-show");
        let store = Store::open(&dir.join("store"), u64::MAX).unwrap();
        done(from(&mut world, Some("s1"), board_new("notes", "Notes")));
        let apply = |world: &mut World, show: bool| {
            let kept = items::keep_document(&store, None, &[], None, &Default::default()).unwrap();
            let request = Request::BoardApply {
                board: id("plan"),
                title: None,
                items: vec![],
                layout: None,
                state: Default::default(),
                show,
                reset_state: false,
            };
            answer(
                world,
                &Call::new(Some(id("s1")), request),
                Some(Kept::Items(kept)),
            )
        };
        let patch = |world: &mut World, change: Change| {
            let changes = vec![change];
            let kept = items::keep_patch(&store, &changes).unwrap();
            let request = Request::BoardPatch {
                board: id("plan"),
                changes,
                show: true,
            };
            answer(
                world,
                &Call::new(Some(id("s1")), request),
                Some(Kept::Changes(kept)),
            )
        };
        let front = |world: &World| {
            let tab = world.resource::<Tabs>().front_tab().unwrap().clone();
            (tab.board.to_string(), tab.is_marked())
        };

        done(apply(&mut world, false));
        let quiet = front(&world).0;
        // The same document again changes nothing, and still shows the board.
        done(apply(&mut world, true));
        let applied = front(&world);
        world.resource_mut::<Tabs>().pick(0);
        let refused = failed(patch(
            &mut world,
            Change::Set(ItemSet {
                item: id("gone"),
                title: Some(Some("x".into())),
                caption: None,
                alt: None,
            }),
        ));
        let after_refusal = front(&world);
        done(patch(&mut world, Change::Title("Plan B".into())));
        let patched = front(&world);

        assert_eq!(quiet, "notes", "a board made without show stays behind");
        assert_eq!(applied, ("plan".to_owned(), true));
        assert_eq!(refused.code, Code::BadDocument);
        assert_eq!(
            after_refusal,
            ("notes".to_owned(), false),
            "a patch refused shows nothing"
        );
        assert_eq!(patched, ("plan".to_owned(), true));
    }

    #[test]
    fn state_is_read_and_set_by_calls_and_a_set_makes_no_revision_and_leaves_the_tab_unmarked() {
        let (mut world, _calls) = world_with_inbox();
        let apply = Request::BoardApply {
            board: id("song"),
            title: None,
            items: vec![],
            layout: None,
            state: serde_json::from_value(serde_json::json!({"bpm": 90, "key": "Am"})).unwrap(),
            show: false,
            reset_state: false,
        };
        done(answer(
            &mut world,
            &Call::new(Some(id("s1")), apply),
            Some(Kept::Items(vec![])),
        ));
        world.resource_mut::<Tabs>().look();
        let state_set = |values: serde_json::Value| Request::StateSet {
            board: id("song"),
            values: serde_json::from_value(values).unwrap(),
        };
        let state_get = |names: &[&str]| Request::StateGet {
            board: id("song"),
            names: names.iter().map(|name| id(name)).collect(),
        };

        let set = done(from(
            &mut world,
            Some("s1"),
            state_set(serde_json::json!({"bpm": 120})),
        ));
        let marked = world.resource::<Tabs>().tabs()[0].is_marked();
        let same = done(from(
            &mut world,
            Some("s1"),
            state_set(serde_json::json!({"bpm": 120})),
        ));
        let wrong = failed(from(
            &mut world,
            Some("s1"),
            state_set(serde_json::json!({"bpm": "fast"})),
        ));
        let every = done(from(&mut world, Some("s1"), state_get(&[])));
        let one = done(from(&mut world, Some("s1"), state_get(&["key"])));
        let unknown = failed(from(&mut world, Some("s1"), state_get(&["tempo"])));
        let elsewhere = failed(from(&mut world, Some("s2"), state_get(&[])));
        let board = done(from(
            &mut world,
            Some("s1"),
            Request::BoardGet {
                board: id("song"),
                revision: None,
            },
        ));

        assert_eq!(set, serde_json::json!({"board": "song", "changed": true}));
        assert!(
            !marked,
            "values are no revision, and leave the tab as it was"
        );
        assert_eq!(same, serde_json::json!({"board": "song", "changed": false}));
        assert_eq!(
            (wrong.code, wrong.problems[0].at.as_str()),
            (Code::BadDocument, "values.bpm")
        );
        assert_eq!(
            every,
            serde_json::json!({"board": "song", "state": {"bpm": 120, "key": "Am"}})
        );
        assert_eq!(
            one,
            serde_json::json!({"board": "song", "state": {"key": "Am"}})
        );
        assert_eq!(unknown.code, Code::NoSuchState);
        assert_eq!(elsewhere.code, Code::NoSuchBoard);
        assert_eq!(
            (&board["revision"], &board["state"]),
            (
                &serde_json::json!(1),
                &serde_json::json!({"bpm": 90, "key": "Am"})
            ),
            "the board gives the starting values its document declares"
        );
    }

    #[test]
    fn a_canvas_with_a_window_refuses_stand_in_input_and_its_description_leaves_the_request_out() {
        let (mut world, _calls) = world_with_inbox();
        done(from(&mut world, Some("s1"), board_new("song", "Song")));
        let stand_in = || Request::StandIn {
            board: id("song"),
            input: vec![],
            size: None,
        };

        let refused = failed(from(&mut world, Some("s1"), stand_in()));
        let described: describe::Description =
            serde_json::from_value(done(from(&mut world, None, Request::Describe))).unwrap();
        world.init_resource::<StandIn>();
        let for_tests: describe::Description =
            serde_json::from_value(done(from(&mut world, None, Request::Describe))).unwrap();

        assert_eq!(refused.code, Code::BadRequest);
        assert!(
            refused
                .message
                .starts_with("only a canvas started for tests takes stand-in input"),
            "{}",
            refused.message
        );
        assert!(
            !described
                .requests
                .iter()
                .any(|command| command == "stand_in")
        );
        assert_eq!(for_tests, describe::description_when(true));
        assert_eq!(
            for_tests.requests.last().map(String::as_str),
            Some("stand_in")
        );
    }

    #[test]
    fn the_stand_ins_input_changes_values_as_the_persons_does_with_no_revision_and_no_tab_mark() {
        let (mut world, _calls) = world_with_inbox();
        let dir = TestDir::new("answer-stand-in");
        world.insert_resource(
            Store::open(&dir.join("store"), symbios_canvas_protocol::MAX_STORE_BYTES).unwrap(),
        );
        world.insert_resource(crate::control::Waker::Headless(mpsc::channel().0));
        world.init_resource::<StandIn>();
        let play = symbios_canvas_protocol::HeldItem {
            id: id("play"),
            title: None,
            caption: None,
            content: serde_json::from_value(
                serde_json::json!({"kind": "button", "label": "Play", "value": "plays"}),
            )
            .unwrap(),
        };
        let apply = Request::BoardApply {
            board: id("song"),
            title: None,
            items: vec![Item {
                id: id("play"),
                title: None,
                caption: None,
                content: serde_json::from_value(
                    serde_json::json!({"kind": "button", "label": "Play", "value": "plays"}),
                )
                .unwrap(),
            }],
            layout: None,
            state: serde_json::from_value(serde_json::json!({"plays": 0})).unwrap(),
            show: false,
            reset_state: false,
        };
        done(answer(
            &mut world,
            &Call::new(Some(id("s1")), apply),
            Some(Kept::Items(vec![play])),
        ));
        world.resource_mut::<Tabs>().look();
        let press = Request::StandIn {
            board: id("song"),
            input: serde_json::from_value(serde_json::json!([{"click": "play"}])).unwrap(),
            size: None,
        };

        let pressed = done(from(&mut world, Some("s1"), press));
        let marked = world.resource::<Tabs>().tabs()[0].is_marked();
        let paged = world.resource::<StandIn>().has_page(&id("s1"), &id("song"));
        let read = done(from(
            &mut world,
            Some("s1"),
            Request::StateGet {
                board: id("song"),
                names: vec![],
            },
        ));
        let board = done(from(
            &mut world,
            Some("s1"),
            Request::BoardGet {
                board: id("song"),
                revision: None,
            },
        ));
        done(from(
            &mut world,
            Some("s1"),
            Request::BoardRemove { board: id("song") },
        ));

        assert_eq!(
            pressed,
            serde_json::json!({"board": "song", "state": {"plays": 1}})
        );
        assert!(
            !marked,
            "a control's change is no revision, and leaves the tab as it was"
        );
        assert_eq!(read, pressed);
        assert_eq!(board["revision"], serde_json::json!(1));
        assert!(
            paged && !world.resource::<StandIn>().has_page(&id("s1"), &id("song")),
            "the stand-in's page stays with its board, and goes with it"
        );
    }

    #[test]
    fn a_board_request_without_a_session_is_refused_but_a_list_of_all_needs_none() {
        let (mut world, _calls) = world_with_inbox();
        for request in [
            board_new("plan", "The plan"),
            Request::BoardList { all: false },
            Request::BoardGet {
                board: id("plan"),
                revision: None,
            },
            Request::BoardRemove { board: id("plan") },
            Request::BoardShow { board: id("plan") },
            Request::StateGet {
                board: id("plan"),
                names: vec![],
            },
            Request::StateSet {
                board: id("plan"),
                values: Default::default(),
            },
        ] {
            let command = request.command();
            let failure = failed(from(&mut world, None, request));
            assert_eq!(failure.code, Code::SessionRequired, "{command}");
            assert!(failure.hint.contains("CANVAS_SESSION"), "{}", failure.hint);
        }
        assert!(from(&mut world, None, Request::BoardList { all: true }).is_ok());
    }
}
