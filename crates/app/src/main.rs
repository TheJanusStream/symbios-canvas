//! symbios-canvas: a canvas that stays open on a person's desktop, which AI agents fill through the `canvas`
//! command line (docs/plan.md).
//!
//! This first build opens the window, draws a frame only on input or a change, and says that no board is open
//! yet. The control socket, the boards and their items arrive with milestone M1.

use bevy::prelude::*;
use bevy::winit::WinitSettings;
use bevy_egui::{EguiContexts, EguiPlugin, EguiPrimaryContextPass, egui};

fn main() -> AppExit {
    App::new()
        // Frames only on input or a change, so an idle canvas costs next to nothing (docs/plan.md, "Quiet when
        // idle").
        .insert_resource(WinitSettings::desktop_app())
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "symbios-canvas".into(),
                ..default()
            }),
            ..default()
        }))
        .add_plugins(EguiPlugin::default())
        .add_systems(Startup, spawn_camera)
        .add_systems(EguiPrimaryContextPass, draw_canvas)
        .run()
}

/// The camera the canvas's panels are drawn through.
fn spawn_camera(mut commands: Commands) {
    commands.spawn(Camera2d);
}

/// Draws the canvas: for now, the note that no board is open.
///
/// Since egui 0.36 a panel is shown inside a `Ui`, so the canvas draws into one root `Ui` over the whole
/// viewport, as bevy_egui's own side-panel example does.
fn draw_canvas(mut contexts: EguiContexts) {
    let Ok(ctx) = contexts.ctx_mut() else {
        return;
    };
    let mut root = egui::Ui::new(
        ctx.clone(),
        egui::Id::new("canvas"),
        egui::UiBuilder::new()
            .layer_id(egui::LayerId::background())
            .max_rect(ctx.viewport_rect()),
    );
    egui::CentralPanel::default().show(&mut root, |ui| {
        ui.centered_and_justified(|ui| {
            ui.label("No boards yet. An agent puts one here with the canvas command line.");
        });
    });
}
