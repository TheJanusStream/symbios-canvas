//! What the window draws: a tab per board, and the board in front.

use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use bevy_egui::{EguiContexts, egui};

use crate::boards::{Board, Boards};
use crate::shown::{Loader, Shown};
use crate::tabs::{Tab, Tabs};

/// Draws the tabs and the board in front, and takes the person's pick of a tab. The tab in front counts as seen
/// while the person is in the window.
///
/// Since egui 0.36 a panel is shown inside a `Ui`, so the canvas draws into one root `Ui` over the whole viewport,
/// as bevy_egui's own side-panel example does.
pub fn draw(
    mut contexts: EguiContexts,
    mut tabs: ResMut<Tabs>,
    boards: Res<Boards>,
    mut shown: ResMut<Shown>,
    loader: Res<Loader>,
    windows: Query<&Window, With<PrimaryWindow>>,
) {
    let Ok(ctx) = contexts.ctx_mut() else {
        return;
    };
    shown.take_ready(&loader, ctx);
    // Read through the resource first, so that a frame with nothing to clear leaves it unchanged.
    let in_window = windows.single().is_ok_and(|window| window.focused);
    if in_window && tabs.front_tab().is_some_and(Tab::is_marked) {
        tabs.look();
    }

    let mut root = egui::Ui::new(
        ctx.clone(),
        egui::Id::new("canvas"),
        egui::UiBuilder::new()
            .layer_id(egui::LayerId::background())
            .max_rect(ctx.viewport_rect()),
    );
    let mut picked = None;
    if !tabs.tabs().is_empty() {
        egui::Panel::top("tabs")
            .resizable(false)
            .show(&mut root, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (index, tab) in tabs.tabs().iter().enumerate() {
                        if tab_button(ui, tab, tabs.front() == Some(index)).clicked() {
                            picked = Some(index);
                        }
                    }
                });
            });
    }
    egui::CentralPanel::default().show(&mut root, |ui| match tabs.front_tab() {
        Some(tab) => board(
            ui,
            tab,
            boards.find(&tab.session, &tab.board),
            &mut shown,
            &loader,
        ),
        None => {
            ui.centered_and_justified(|ui| {
                ui.label("No boards yet. An agent puts one here with the canvas command line.");
            });
        }
    });
    if let Some(index) = picked {
        tabs.pick(index);
    }
}

/// One tab: the board's title, then its session in small type, with a dot in the corner while it is marked.
fn tab_button(ui: &mut egui::Ui, tab: &Tab, in_front: bool) -> egui::Response {
    let mut label = egui::text::LayoutJob::default();
    label.append(
        &tab.label(),
        0.0,
        egui::TextFormat::simple(
            egui::TextStyle::Button.resolve(ui.style()),
            ui.visuals().text_color(),
        ),
    );
    label.append(
        tab.session.as_str(),
        8.0,
        egui::TextFormat::simple(
            egui::TextStyle::Small.resolve(ui.style()),
            ui.visuals().weak_text_color(),
        ),
    );
    let response = ui.selectable_label(in_front, label).on_hover_text(format!(
        "board `{}` of session `{}`, revision {}",
        tab.board, tab.session, tab.revision
    ));
    if tab.is_marked() {
        let corner = response.rect.right_top() + egui::vec2(-4.0, 4.0);
        ui.painter()
            .circle_filled(corner, 3.5, ui.visuals().warn_fg_color);
    }
    response
}

/// The board in front: its title, where it comes from, and its items as its layout places them, in an area that
/// scrolls.
fn board(ui: &mut egui::Ui, tab: &Tab, found: Option<&Board>, shown: &mut Shown, loader: &Loader) {
    ui.heading(tab.heading());
    ui.label(
        egui::RichText::new(format!(
            "{} / {}, revision {}",
            tab.session, tab.board, tab.revision
        ))
        .weak(),
    );
    ui.separator();
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| match found {
            Some(board) if !board.items.is_empty() => {
                shown.draw(ui, &board.items, board.layout.as_ref(), loader);
            }
            _ => {
                ui.weak("No items yet. An agent puts them here with `canvas item put`.");
            }
        });
}
