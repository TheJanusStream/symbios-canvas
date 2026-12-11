//! What the window draws: a tab per board, and the board in front, whose controls the person operates.

use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use bevy_egui::{EguiContexts, egui};
use symbios_canvas_protocol::{HeldItem, Id, Node, State};

use crate::boards::{Boards, Source};
use crate::controls::Controls;
use crate::shown::{Loader, Shown};
use crate::tabs::{Tab, Tabs};

/// Draws the tabs and the board in front, and takes the person's pick of a tab and what the person changes through
/// the board's controls, which the board's values take in the same frame, after the page is drawn
/// ([`Boards::operate`]). The tab in front counts as seen while the person is in the window.
///
/// Since egui 0.36 a panel is shown inside a `Ui`, so the canvas draws into one root `Ui` over the whole viewport,
/// as bevy_egui's own side-panel example does.
pub fn draw(
    mut contexts: EguiContexts,
    mut tabs: ResMut<Tabs>,
    mut boards: ResMut<Boards>,
    mut shown: ResMut<Shown>,
    loader: Res<Loader>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut styled: Local<bool>,
) {
    let Ok(ctx) = contexts.ctx_mut() else {
        return;
    };
    if !*styled {
        // A text cursor that blinks would draw a frame every half second while a field has the keyboard focus.
        ctx.all_styles_mut(|style| style.visuals.text_cursor.blink = false);
        *styled = true;
    }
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
    let mut changed = None;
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
        Some(tab) => {
            let found = boards.find(&tab.session, &tab.board);
            let none = State::new();
            let mut controls = Controls::live(
                found.map_or(&none, |board| &board.values),
                egui::Id::new(("board", &tab.session, &tab.board)),
            );
            page(
                ui,
                &Page {
                    heading: &tab.heading(),
                    session: &tab.session,
                    board: &tab.board,
                    revision: tab.revision,
                    items: found
                        .map(|board| board.items.as_slice())
                        .unwrap_or_default(),
                    layout: found.and_then(|board| board.layout.as_ref()),
                },
                &mut shown,
                &loader,
                &mut controls,
            );
            let drawn = controls.finish();
            if !drawn.changed.is_empty() {
                changed = Some((tab.session.clone(), tab.board.clone(), drawn.changed));
            }
        }
        None => {
            ui.centered_and_justified(|ui| {
                ui.label("No boards yet. An agent puts one here with the canvas command line.");
            });
        }
    });
    if let Some(index) = picked {
        tabs.pick(index);
    }
    if let Some((session, board, values)) = changed {
        // Each value on its own, so that one the board refuses, such as text past its caps, leaves the others.
        for (name, value) in values {
            if let Err(failure) = boards.operate(
                Source::Person,
                &session,
                &board,
                &State::from([(name, value)]),
            ) {
                debug!(
                    "board {session}/{board}: a change the person made is not taken: {}",
                    failure.message
                );
            }
        }
        // What else on the page shows a changed value, such as the value beside a slider, shows it in the next frame.
        ctx.request_repaint();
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

/// What a board shows as a page: the board in front, or a board a snapshot draws (crate::snapshot), each from what
/// it is given rather than from the live board.
pub struct Page<'a> {
    /// Its heading ([`crate::tabs::heading`]).
    pub heading: &'a str,
    /// The session it belongs to.
    pub session: &'a Id,
    /// Its id in its session.
    pub board: &'a Id,
    /// The revision it shows.
    pub revision: u64,
    /// Its items, in the order they were put.
    pub items: &'a [HeldItem],
    /// Its layout; `None` for the default, one column.
    pub layout: Option<&'a Node>,
}

/// A board as a page: its heading, the line that says where it comes from, and its items as its layout places them,
/// in an area that scrolls; its controls drawn by `controls`, with the board's values.
pub fn page(
    ui: &mut egui::Ui,
    page: &Page<'_>,
    shown: &mut Shown,
    loader: &Loader,
    controls: &mut Controls<'_>,
) {
    ui.heading(page.heading);
    ui.label(
        egui::RichText::new(format!(
            "{} / {}, revision {}",
            page.session, page.board, page.revision
        ))
        .weak(),
    );
    ui.separator();
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            if page.items.is_empty() {
                ui.weak("No items yet. An agent puts them here with `canvas item put`.");
            } else {
                shown.draw(ui, page.items, page.layout, loader, controls);
            }
        });
}
