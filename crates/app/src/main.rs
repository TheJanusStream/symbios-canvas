//! symbios-canvas: a canvas that stays open on a person's desktop, which AI agents fill through the `canvas`
//! command line (docs/plan.md).
//!
//! The app shell: one window that draws a frame only on the person's input, a window event or a wake-up, never asks
//! for the keyboard focus, and remembers its size and place. Each board gets a tab, marked while an agent has
//! changed it since the person last looked. The control socket, the boards and their items arrive with milestone
//! M1, speaking the protocol of `symbios-canvas-protocol`.

mod tabs;
mod ui;
mod window_state;

use std::time::{Duration, Instant};

use bevy::prelude::*;
use bevy::window::{ExitSystems, WindowFocused};
use bevy::winit::{UpdateMode, WinitSettings};
use bevy_egui::{EguiPlugin, EguiPrimaryContextPass};
use symbios_canvas_protocol::PROTOCOL_VERSION;

use crate::tabs::Tabs;
use crate::window_state::{Geometry, Remembered};

fn main() -> AppExit {
    let path = window_state::path_from(|name| std::env::var_os(name));
    let geometry = path
        .as_deref()
        .and_then(window_state::load)
        .unwrap_or(Geometry::DEFAULT);
    App::new()
        .insert_resource(WinitSettings {
            focused_mode: quiet(),
            unfocused_mode: quiet(),
        })
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(geometry.window()),
            ..default()
        }))
        .add_plugins(EguiPlugin::default())
        .init_resource::<Tabs>()
        .insert_resource(Remembered { path, geometry })
        .insert_resource(Frames {
            drawn: 0,
            since: Instant::now(),
        })
        .add_systems(Startup, (say_versions, spawn_camera))
        .add_systems(EguiPrimaryContextPass, ui::draw)
        .add_plugins(window_state::plugin)
        .add_systems(Update, say_focus)
        // After Bevy's exit systems, which end the app in `Last` when its window closes, so that the last frame
        // is counted and said.
        .add_systems(Last, (count_frames, say_frames).chain().after(ExitSystems))
        .run()
}

/// How the app waits between frames: for the person's input in the window, a window event or a wake-up, with no
/// timer of its own, so that an idle canvas draws nothing (docs/plan.md, "Quiet when idle"). Device events, such
/// as the mouse moving over other windows, do not wake it.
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
