//! The control socket: how the `canvas` command line, the tests and later an MCP server reach the running canvas
//! (docs/protocol.md).
//!
//! A Unix socket that only its owner can open, at the path `symbios_canvas_protocol::socket_path` names, with a
//! lock beside it that makes this canvas the only one listening there ([`open`]). One thread accepts connections,
//! and each connection gets a thread that reads its one call, hands it to the app over a channel, wakes the app's
//! loop, and writes the answer back. The app answers in its next frame. It sleeps until something happens
//! (docs/plan.md, "Quiet when idle"), so a call must wake it: through winit's event loop in the window, or through
//! the headless loop's channel without one ([`Waker`]).
//!
//! As the app ends, its socket's path goes in its last frame ([`withdraw`]), the answers still on their way go out
//! once its loop has ended ([`Connections::settle`]), and the lock goes last, as the hold drops.

mod answer;
mod connection;
mod socket;

use std::fs;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use bevy::prelude::*;
use bevy::window::ExitSystems;
use bevy::winit::{EventLoopProxy, EventLoopProxyWrapper, WinitUserEvent};
use symbios_canvas_protocol::{Answer, Call, Failure, HeldItem};

use crate::store::Store;

pub use socket::{LOCK_WAIT, open};

/// How long an ending canvas waits for the answers still on its way to go out, before it lets go of its socket.
pub const SETTLE_WITHIN: Duration = Duration::from_secs(1);

/// A call handed to the app, and where its answer goes.
pub struct Envelope {
    /// The call, as the socket read it.
    pub call: Call,
    /// What the socket's thread prepared for the call, for a call that puts items.
    pub kept: Option<Kept>,
    /// Where the app sends the answer.
    pub reply: mpsc::Sender<Answer>,
}

/// Items as a board will hold them, which the socket's thread has checked and whose contents it has kept in the
/// store already, so that neither holds up a frame.
#[derive(Debug, Clone, PartialEq)]
pub enum Kept {
    /// For an `item_put`: its item.
    Item(HeldItem),
    /// For a `board_apply`: the document's items, in its order, which the document as a whole has been checked
    /// with.
    Items(Vec<HeldItem>),
    /// For a `board_patch`: what each change kept, in the patch's order ([`crate::items::keep_patch`]): for a put,
    /// its item, or the problem its item has; nothing for any other change. The board checks the rest.
    Changes(Vec<Result<Option<HeldItem>, Failure>>),
}

/// Wakes the app's loop once a call waits for it, or a content the app asked for has been read.
#[derive(Resource, Clone)]
pub enum Waker {
    /// The window's loop, winit's, which a user event wakes.
    Window(EventLoopProxy<WinitUserEvent>),
    /// The headless loop, which waits on the other end of this channel.
    Headless(mpsc::Sender<()>),
}

impl Waker {
    /// The waker of an app with a window, once its plugins have made winit's event loop.
    pub fn window(app: &App) -> Self {
        let proxy: &EventLoopProxy<WinitUserEvent> =
            app.world().resource::<EventLoopProxyWrapper>();
        Self::Window(proxy.clone())
    }

    /// Wakes the loop, which then runs a frame.
    pub fn wake(&self) {
        // INTENTIONAL: a loop that has ended answers no more calls, and the call's own wait says so.
        let _ = match self {
            Self::Window(proxy) => proxy.send_event(WinitUserEvent::WakeUp).is_ok(),
            Self::Headless(wakes) => wakes.send(()).is_ok(),
        };
    }
}

/// Serves `listener`, the socket at `socket`, for `app` from now on: the socket's threads hand over the calls, with
/// what a put brings kept in `store`, `waker` wakes the app, and the app answers them in its frames, before
/// `Update`, so that a frame shows what its calls changed. In the frame the app ends in, the socket's path goes
/// ([`withdraw`]).
///
/// The connections it returns are the ones the socket serves: once the app has run, [`Connections::settle`] lets
/// their answers go out.
pub fn serve(
    app: &mut App,
    socket: &Path,
    listener: UnixListener,
    waker: Waker,
    store: Store,
) -> Result<Connections, String> {
    let (calls, inbox) = mpsc::channel();
    let connections = Connections::default();
    let counted = connections.clone();
    app.insert_resource(answer::Inbox::new(inbox))
        .insert_resource(answer::Started(Instant::now()))
        .insert_resource(Socket(socket.to_owned()))
        .add_systems(PreUpdate, answer::answer_calls)
        .add_systems(Last, withdraw.after(ExitSystems));
    thread::Builder::new()
        .name("canvas-control".into())
        .spawn(move || connection::accept(listener, calls, waker, counted, store))
        .map(|_| connections)
        .map_err(|error| format!("starting the control socket's thread: {error}"))
}

/// The socket's path, which [`withdraw`] takes away.
#[derive(Resource)]
struct Socket(PathBuf);

/// Takes the socket's path away in the frame the app ends in, before the app is torn down, which takes a while with
/// a window: from then on a client finds no canvas there, as it will once this one has ended, and a canvas that
/// starts meanwhile waits for the lock rather than taking this one for a running one. A call already on its way
/// still gets its answer, or hears that the canvas stopped. The hold removes the path again as it drops, and finds
/// it gone.
fn withdraw(mut exits: MessageReader<AppExit>, socket: Res<Socket>) {
    if exits.read().next().is_some() {
        // INTENTIONAL: best effort; the hold tries again as it drops.
        let _ = fs::remove_file(&socket.0);
    }
}

/// The connections the socket's threads serve, counted, so that an ending canvas can let their answers go out before
/// the process ends and takes the threads with it.
#[derive(Clone, Default)]
pub struct Connections(Arc<Count>);

#[derive(Default)]
struct Count {
    open: Mutex<usize>,
    served: Condvar,
}

impl Connections {
    /// Counts one connection in, until the returned [`Counted`] drops.
    fn count_in(&self) -> Counted {
        *self.0.open.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        Counted(self.clone())
    }

    /// Waits until every connection counted in has been served, or `within` has passed; whether they all were.
    pub fn settle(&self, within: Duration) -> bool {
        let open = self.0.open.lock().unwrap_or_else(PoisonError::into_inner);
        let (open, _) = self
            .0
            .served
            .wait_timeout_while(open, within, |open| *open > 0)
            .unwrap_or_else(PoisonError::into_inner);
        *open == 0
    }
}

/// One connection, counted in until it drops.
struct Counted(Connections);

impl Drop for Counted {
    fn drop(&mut self) {
        let count = &self.0.0;
        let mut open = count.open.lock().unwrap_or_else(PoisonError::into_inner);
        *open -= 1;
        if *open == 0 {
            count.served.notify_all();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;
    use std::time::Duration;

    use bevy::app::TaskPoolPlugin;
    use bevy::prelude::*;

    use super::{SETTLE_WITHIN, Waker, open, serve, socket};
    use crate::store::Store;

    #[test]
    fn an_ending_canvas_answers_no_new_call_and_a_canvas_started_meanwhile_waits_for_it() {
        let dir = TestDir::new("ending");
        let path = dir.join("c.sock");
        let (hold, listener) = open(&path, Duration::ZERO).unwrap();
        let mut app = App::new();
        app.add_plugins(TaskPoolPlugin::default());
        let (wake, _wakes) = mpsc::channel();
        let store = Store::open(&dir.join("store"), u64::MAX).unwrap();
        let connections = serve(&mut app, &path, listener, Waker::Headless(wake), store).unwrap();
        app.update();
        let while_running = socket::answers(&path);

        // The frame the app ends in. The app is not torn down yet, and still holds the lock.
        app.world_mut().write_message(AppExit::Success);
        app.update();
        let while_ending = socket::answers(&path);
        let started_meanwhile = open(&path, Duration::ZERO).map(drop);

        drop(app);
        let settled = connections.settle(SETTLE_WITHIN);
        drop(hold);

        assert!(while_running, "a running canvas answers");
        assert!(!while_ending, "an ending canvas answers no new call");
        let refused = started_meanwhile.unwrap_err();
        assert!(
            refused.contains("may be stopping"),
            "taken for a running canvas: {refused}"
        );
        assert!(settled, "every connection was served");
        assert!(open(&path, Duration::ZERO).is_ok(), "once it has ended");
    }

    /// A directory of its own for one test, short enough to hold a socket, removed when the test ends, passed or
    /// failed. It derefs to its path.
    pub(crate) struct TestDir(PathBuf);

    impl TestDir {
        /// `scs-<name>-<pid>` in the system's temporary directory, emptied first.
        pub(crate) fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("scs-{name}-{}", std::process::id()));
            // INTENTIONAL: usually there is nothing to remove.
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl std::ops::Deref for TestDir {
        type Target = Path;

        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            // INTENTIONAL: best effort; a directory a killed run leaves stays until the temporary directory is wiped.
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
