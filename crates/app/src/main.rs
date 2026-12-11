//! symbios-canvas: a canvas that stays open on a person's desktop, which AI agents fill through the `canvas`
//! command line (docs/plan.md).
//!
//! One window that draws a frame only on the person's input, a window event or a call on its control socket
//! ([`control`]), never asks for the keyboard focus, and remembers its size. Each board gets a tab, marked while an
//! agent has changed it since the person last looked. The boards, their items, their revisions and the values of
//! their state are kept in the canvas's data directory, and come back when it starts again. It speaks the protocol of
//! `symbios-canvas-protocol`.
//!
//! With `CANVAS_HEADLESS=1` in its environment it runs without a window, for tests: it answers on its socket, draws
//! nothing, and sleeps between calls as the window does. With `CANVAS_HEADLESS=render` it runs without a window too,
//! but renders off screen and so takes snapshots, for tests that look at pixels: on a GPU, or on a software renderer
//! such as Mesa's lavapipe where there is none ([`Mode`]). Either takes input in the person's place, the stand-in
//! ([`stand_in`]), which the canvas with a window refuses.

mod boards;
mod control;
mod controls;
mod items;
mod markdown;
mod persist;
mod shown;
mod snapshot;
mod stand_in;
mod store;
mod tabs;
mod ui;
mod window_state;

use std::ffi::OsString;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use bevy::app::{PluginsState, TaskPoolPlugin, TerminalCtrlCHandlerPlugin};
use bevy::log::LogPlugin;
use bevy::prelude::*;
use bevy::render::RenderPlugin;
use bevy::window::{ExitCondition, ExitSystems, WindowFocused};
use bevy::winit::{UpdateMode, WinitPlugin, WinitSettings};
use bevy_egui::{EguiGlobalSettings, EguiPlugin, EguiPrimaryContextPass};
use symbios_canvas_protocol::{
    MAX_STORE_BYTES, PROTOCOL_VERSION, data_dir, socket_path, state_dir,
};

use crate::boards::Boards;
use crate::store::Store;
use crate::tabs::Tabs;
use crate::window_state::{Geometry, Remembered};

fn main() -> AppExit {
    let env = |name: &str| std::env::var_os(name);
    let socket = match socket_path(env) {
        Ok(socket) => socket,
        Err(failure) => return refuse(&format!("{}; {}", failure.message, failure.hint)),
    };
    // Before any window, so that a canvas refused here never shows one.
    let (hold, listener) = match control::open(&socket, control::LOCK_WAIT) {
        Ok(opened) => opened,
        Err(message) => return refuse(&message),
    };
    let Some(data) = data_dir(env) else {
        return refuse(
            "there is no place for the canvas's boards: neither XDG_DATA_HOME nor HOME is set to an absolute path",
        );
    };
    // The boards' lock comes before the store, so that one canvas at a time uses this data directory, the store in
    // it included, whatever socket it answers on.
    let disk = match persist::Disk::open(&data.join("boards"), control::LOCK_WAIT) {
        Ok(disk) => disk,
        Err(message) => return refuse(&message),
    };
    let store = match Store::open(&data.join("store"), MAX_STORE_BYTES) {
        Ok(store) => store,
        Err(message) => return refuse(&message),
    };
    let mut app = App::new();
    let mode = mode(env);
    if mode.takes_stand_in() {
        app.init_resource::<stand_in::StandIn>();
    }
    let waker = match mode {
        Mode::Window => match with_window(&mut app, env, &store) {
            Ok(waker) => waker,
            Err(message) => return refuse(&message),
        },
        Mode::Headless => without_window(&mut app, false),
        Mode::Rendering => without_window(&mut app, true),
    };
    // Once the log is set up, so that a revision passed over as the boards load is said in it.
    let boards = match Boards::open(disk) {
        Ok(boards) => boards,
        Err(message) => return refuse(&message),
    };
    let mut tabs = Tabs::default();
    for board in boards.all() {
        tabs.restore(&board.session, &board.id, &board.title, board.revision);
    }
    info!("{} boards kept from the last run", boards.count());
    // The boards, their tabs and the store of what they show, which calls change in either mode; and the values of
    // the boards' state that wait to be kept on disk, written at the end of a frame, and in the app's last frame
    // after Bevy's exit systems, which end the app when its window closes.
    app.insert_resource(boards)
        .insert_resource(tabs)
        .insert_resource(store.clone())
        .insert_resource(waker.clone())
        .add_systems(Last, boards::keep_values.after(ExitSystems));
    let connections = match control::serve(&mut app, &socket, listener, waker, store) {
        Ok(connections) => connections,
        Err(message) => return refuse(&message),
    };
    let exit = app.run();
    // The answers still on their way go out first, the one to a `stop` among them. The boards' lock went with the
    // app, which its runner owned, as its loop ended; the socket goes before its lock, so that the next canvas finds
    // neither.
    if !connections.settle(control::SETTLE_WITHIN) {
        warn!("the canvas ends with a connection it did not finish serving");
    }
    drop(hold);
    exit
}

/// Says why the canvas will not start, on stderr, which `canvas start` keeps in its log, and ends it.
fn refuse(message: &str) -> AppExit {
    eprintln!("symbios-canvas: {message}");
    AppExit::error()
}

/// How the canvas runs, as `CANVAS_HEADLESS` says ([`mode`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// With its window: the person's canvas. `CANVAS_HEADLESS` unset, or set to anything but the values below.
    Window,
    /// Without a window or a renderer, for tests: `CANVAS_HEADLESS=1`.
    Headless,
    /// Without a window, rendering off screen so that it takes snapshots, for tests that look at pixels:
    /// `CANVAS_HEADLESS=render`.
    Rendering,
}

impl Mode {
    /// Whether a canvas of the mode takes input in the person's place, the stand-in: only one started for tests, as
    /// the person's input is the person's.
    fn takes_stand_in(self) -> bool {
        match self {
            Self::Window => false,
            Self::Headless | Self::Rendering => true,
        }
    }
}

/// The mode `CANVAS_HEADLESS` asks for.
fn mode(env: impl Fn(&str) -> Option<OsString>) -> Mode {
    match env("CANVAS_HEADLESS") {
        Some(value) if value == "1" => Mode::Headless,
        Some(value) if value == "render" => Mode::Rendering,
        _ => Mode::Window,
    }
}

/// The canvas with its window: the person's view of the boards, whose contents a loader reads from `store`.
fn with_window(
    app: &mut App,
    env: impl Fn(&str) -> Option<OsString>,
    store: &Store,
) -> Result<control::Waker, String> {
    let path = state_dir(env).map(|dir| dir.join("window.json"));
    let geometry = path
        .as_deref()
        .and_then(window_state::load)
        .unwrap_or(Geometry::DEFAULT);
    app.insert_resource(WinitSettings {
        focused_mode: quiet(),
        unfocused_mode: quiet(),
    })
    .add_plugins(DefaultPlugins.set(WindowPlugin {
        primary_window: Some(geometry.window()),
        ..default()
    }))
    .add_plugins(EguiPlugin::default())
    .insert_resource(Remembered { path, geometry })
    .insert_resource(Frames {
        drawn: 0,
        since: Instant::now(),
    })
    .add_systems(Startup, (say_versions, spawn_camera))
    .add_systems(EguiPrimaryContextPass, ui::draw)
    .add_plugins((window_state::plugin, snapshot::plugin))
    .add_systems(Update, say_focus)
    // After Bevy's exit systems, which end the app in `Last` when its window closes, so that the last frame is
    // counted and said.
    .add_systems(Last, (count_frames, say_frames).chain().after(ExitSystems));
    let waker = control::Waker::window(app);
    app.insert_resource(shown::Loader::start(store.clone(), waker.clone())?)
        .init_resource::<shown::Shown>();
    Ok(waker)
}

/// The canvas without a window, for tests: the socket, the log and Ctrl+C, and a loop that sleeps until something
/// wakes it ([`run_headless`]). One that `renders` has the window's renderer and egui too, without winit, which only a
/// window needs: it draws nothing of its own, and takes snapshots as the canvas with a window takes them
/// ([`snapshot`]), each in its own egui context.
fn without_window(app: &mut App, renders: bool) -> control::Waker {
    let (wake, wakes) = mpsc::channel();
    let ctrl_c = wake.clone();
    TerminalCtrlCHandlerPlugin::register_exit_handler(move || {
        // INTENTIONAL: a loop that has ended needs no waking.
        let _ = ctrl_c.send(());
    });
    if renders {
        app.add_plugins(
            DefaultPlugins
                .set(WindowPlugin {
                    primary_window: None,
                    // With no window, the default would end the app at its first frame.
                    exit_condition: ExitCondition::DontExit,
                    ..default()
                })
                // A pipeline is compiled in the frame that first needs it, before that frame renders. egui draws
                // nothing while its pipeline is being compiled, and without a window no display paces the frames:
                // a picture's few settled frames could pass, and the picture be read back empty, while a software
                // renderer still compiled.
                .set(RenderPlugin {
                    synchronous_pipeline_compilation: true,
                    ..default()
                })
                .disable::<WinitPlugin>(),
        )
        .add_plugins(EguiPlugin::default())
        // Only a picture's camera has an egui context, made with it; none is the primary.
        .insert_resource(EguiGlobalSettings {
            auto_create_primary_context: false,
            ..default()
        })
        .add_plugins(snapshot::plugin);
    } else {
        app.add_plugins((
            TaskPoolPlugin::default(),
            LogPlugin::default(),
            TerminalCtrlCHandlerPlugin,
        ));
    }
    app.add_systems(Startup, say_versions)
        .set_runner(move |app| run_headless(app, &wakes));
    control::Waker::Headless(wake)
}

/// The headless canvas's loop: a frame, then sleep until something wakes it, as the window's loop sleeps until an
/// event: a call, Ctrl+C, and in a canvas that renders a picture under way, frame after frame, and the loaders of what
/// it shows. Wake-ups that come during a frame make one more frame between them.
fn run_headless(mut app: App, wakes: &mpsc::Receiver<()>) -> AppExit {
    // As Bevy's own runners do: plugins that build their parts in the background finish first.
    if app.plugins_state() != PluginsState::Cleaned {
        while app.plugins_state() == PluginsState::Adding {
            bevy::tasks::tick_global_task_pools_on_main_thread();
        }
        app.finish();
        app.cleanup();
    }
    loop {
        app.update();
        if let Some(exit) = app.should_exit() {
            return exit;
        }
        if wakes.recv().is_err() {
            error!("nothing can wake the headless canvas any more; it ends");
            return AppExit::error();
        }
        while wakes.try_recv().is_ok() {}
    }
}

/// How the window's loop waits between frames: for the person's input in the window, a window event or a wake-up,
/// with no timer of its own, so that an idle canvas draws nothing (docs/plan.md, "Quiet when idle"). Device events,
/// such as the mouse moving over other windows, do not wake it.
fn quiet() -> UpdateMode {
    UpdateMode::reactive_low_power(Duration::MAX)
}

/// Logs the app's version and the protocol version it speaks, so that the log says which build is running.
fn say_versions() {
    info!(
        "symbios-canvas {}, protocol {PROTOCOL_VERSION}",
        env!("CARGO_PKG_VERSION")
    );
}

/// Logs, at `debug` level, each time the window gains or loses the keyboard focus, so that the log shows whether
/// it ever took the focus without the person (docs/plan.md, "Quiet when idle").
fn say_focus(mut focus: MessageReader<WindowFocused>) {
    for event in focus.read() {
        debug!(
            "the window {} the keyboard focus",
            if event.focused { "has" } else { "lost" }
        );
    }
}

/// The camera the canvas's panels are drawn through.
fn spawn_camera(mut commands: Commands) {
    commands.spawn(Camera2d);
}

/// How many frames the app has drawn since it started, which it says when it ends: the measure of "quiet when
/// idle".
#[derive(Resource)]
struct Frames {
    drawn: u64,
    since: Instant,
}

/// Counts the frame, and at `trace` level logs it, so that `RUST_LOG=symbios_canvas=trace` shows when each frame
/// was drawn.
fn count_frames(mut frames: ResMut<Frames>) {
    frames.drawn += 1;
    trace!("frame {}", frames.drawn);
}

fn say_frames(mut exits: MessageReader<AppExit>, frames: Res<Frames>) {
    if exits.read().next().is_some() {
        info!(
            "drew {} frames in {:.0} s",
            frames.drawn,
            frames.since.elapsed().as_secs_f64()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_canvas_started_for_tests_takes_stand_in_input() {
        let with = |value: &'static str| {
            move |name: &str| (name == "CANVAS_HEADLESS").then(|| OsString::from(value))
        };
        assert_eq!(mode(|_| None), Mode::Window);
        assert_eq!(mode(with("1")), Mode::Headless);
        assert_eq!(mode(with("render")), Mode::Rendering);
        assert_eq!(mode(with("yes")), Mode::Window);
        assert_eq!(mode(with("")), Mode::Window);
        assert!(!Mode::Window.takes_stand_in());
        assert!(Mode::Headless.takes_stand_in());
        assert!(Mode::Rendering.takes_stand_in());
    }
}
