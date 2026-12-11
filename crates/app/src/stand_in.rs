//! The stand-in (canvas #41): input in the person's place, which only a canvas started for tests takes (`stand_in`),
//! so that a test presses, drags and types through a board's controls as the person would. A canvas with a window
//! refuses it, as the person's input is the person's ([`StandIn`] is there only in a canvas started for tests).
//!
//! The stand-in draws the board's page in an egui context of its own, not one of bevy_egui's: it needs no renderer,
//! so it works without one (`CANVAS_HEADLESS=1`) as well as with one (`CANVAS_HEADLESS=render`). The page is drawn as
//! the window draws the board in front, at the call's size, at 1 pixel per point and in the dark theme, with its
//! contents made ready by loaders of its own, as a snapshot's are. Each step is fed to it as raw input over as many
//! passes as egui needs to see it, a pass with the pointer over the spot before a press and one after the release, so
//! that the real widgets answer it: a slider takes the value of the spot clicked, a field the text typed. What the
//! controls change goes to the board's values as the person's changes go, marked as the stand-in's
//! ([`Source::StandIn`]). The context stays with its board from one call to the next, so that what has the keyboard
//! focus stays as well, and goes when the board goes ([`StandIn::forget`]).

use std::collections::{HashMap, hash_map};
use std::thread;
use std::time::{Duration, Instant};

use bevy::log::debug;
use bevy::prelude::{Mut, Resource, World};
use bevy_egui::egui;
use symbios_canvas_protocol::{Code, Failure, HeldContent, Id, Size, State, StateRead, Step};

use crate::boards::{Boards, Source, no_such_board};
use crate::control::Waker;
use crate::controls::{Controls, Place};
use crate::shown::{Loader, Shown};
use crate::store::Store;
use crate::{tabs, ui};

/// The size of the page the steps meet when the call names none, as a snapshot's without a window.
const DEFAULT_SIZE: Size = Size {
    width: 1280,
    height: 800,
};

/// How far the page's clock moves in a pass, in seconds: a frame at 60 frames a second.
const PASS_SECS: f64 = 1.0 / 60.0;

/// How far the page's clock moves before each step, in seconds: past the time in which egui takes two clicks for a
/// double click, so that each step is one of its own.
const STEP_GAP_SECS: f64 = 1.0;

/// How many moves a drag takes from its start to its end, each in a pass of its own, as a hand's would.
const DRAG_MOVES: u32 = 8;

/// The least passes the page is drawn before the first step of a call: a new context lays out its fonts in its first,
/// and a layout can take another to settle.
const SETTLE_PASSES: u32 = 2;

/// How long the page waits for its contents to be ready before the steps run all the same, as the place of a control
/// below a text follows from the text.
const SETTLE_WITHIN: Duration = Duration::from_secs(10);

/// The stand-in's pages, one for each board it has met, by session and board. It is a resource only of a canvas
/// started for tests, which is how such a canvas is told from the person's.
#[derive(Resource, Default)]
pub struct StandIn {
    pages: HashMap<(Id, Id), Page>,
}

impl StandIn {
    /// Drops the page of the session's board, as the board goes.
    pub fn forget(&mut self, session: &Id, board: &Id) {
        self.pages.remove(&(session.clone(), board.clone()));
    }

    /// Whether the stand-in holds a page of the session's board.
    #[cfg(test)]
    pub fn has_page(&self, session: &Id, board: &Id) -> bool {
        self.pages.contains_key(&(session.clone(), board.clone()))
    }
}

/// One board's page as the stand-in draws it: its own egui context, which keeps what has the keyboard focus, its own
/// contents and the loaders that make them ready, its clock, and where each control was drawn in the last pass.
struct Page {
    ctx: egui::Context,
    shown: Shown,
    /// The page's own loaders: what they make ready goes to the page that asked, never to another page, which would
    /// leave this one waiting for it. Their threads end as the page goes.
    loader: Loader,
    /// The time of the next pass, in seconds since the page was made.
    time: f64,
    places: HashMap<Id, Place>,
}

impl Page {
    /// A page whose loaders read from `store` and wake the loop with `waker`.
    fn new(store: Store, waker: Waker) -> Result<Self, Failure> {
        let loader = Loader::start(store, waker).map_err(|why| {
            Failure::new(
                Code::Internal,
                format!("the stand-in's page could not start its loaders: {why}"),
                "the canvas's log may say more",
            )
        })?;
        let ctx = egui::Context::default();
        ctx.set_theme(egui::Theme::Dark);
        // As in the window, where a blinking cursor would keep drawing frames.
        ctx.all_styles_mut(|style| style.visuals.text_cursor.blink = false);
        Ok(Self {
            ctx,
            shown: Shown::default(),
            loader,
            time: 0.0,
            places: HashMap::new(),
        })
    }
}

/// What one pass of a page is drawn for: the board and the page's size.
struct Pass<'a> {
    session: &'a Id,
    board: &'a Id,
    size: Size,
}

impl Pass<'_> {
    /// Draws the board's page once, as it is now, with `events`, and gives the board's values what its controls
    /// changed, as the stand-in's changes ([`Boards::operate`]). Each value goes on its own, so that one the board
    /// refuses, such as text past its caps, leaves the others, as in the window.
    fn draw(
        &self,
        world: &mut World,
        page: &mut Page,
        events: Vec<egui::Event>,
    ) -> Result<(), Failure> {
        let boards = world.resource::<Boards>();
        let found = boards
            .find(self.session, self.board)
            .ok_or_else(|| no_such_board(self.board))?;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(self.size.width as f32, self.size.height as f32),
            )),
            time: Some(page.time),
            events,
            ..egui::RawInput::default()
        };
        page.time += PASS_SECS;
        page.shown.take_ready(&page.loader, &page.ctx);
        let heading = tabs::heading(&found.title, self.board);
        let shows = ui::Page {
            heading: &heading,
            session: self.session,
            board: self.board,
            revision: found.revision,
            items: &found.items,
            layout: found.layout.as_ref(),
        };
        let mut controls = Controls::live(
            &found.values,
            egui::Id::new(("board", self.session, self.board)),
        );
        let (shown, loader) = (&mut page.shown, &page.loader);
        page.ctx
            .run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui::page(ui, &shows, shown, loader, &mut controls);
                });
            })
            .drop_without_applying_deltas();
        let drawn = controls.finish();
        page.places = drawn.places;
        for (name, value) in drawn.changed {
            if let Err(failure) = world.resource_mut::<Boards>().operate(
                Source::StandIn,
                self.session,
                self.board,
                &State::from([(name, value)]),
            ) {
                debug!(
                    "board {}/{}: a change the stand-in made is not taken: {}",
                    self.session, self.board, failure.message
                );
            }
        }
        Ok(())
    }

    /// Draws the page until every content it shows is ready, at least [`SETTLE_PASSES`] times, and at most for
    /// [`SETTLE_WITHIN`]: a control's place follows from what is above it.
    fn settle(&self, world: &mut World, page: &mut Page) -> Result<(), Failure> {
        let until = Instant::now() + SETTLE_WITHIN;
        let mut passes = 0;
        loop {
            self.draw(world, page, Vec::new())?;
            passes += 1;
            if passes >= SETTLE_PASSES && (!page.shown.waiting() || Instant::now() >= until) {
                return Ok(());
            }
            if page.shown.waiting() {
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    /// Runs one step on the page, the `index`th of its call.
    fn run(
        &self,
        world: &mut World,
        page: &mut Page,
        index: usize,
        step: &Step,
    ) -> Result<(), Failure> {
        page.time += STEP_GAP_SECS;
        match step {
            Step::Click { item, at } => {
                let spot = self.spot_now(page, index, item, at.unwrap_or([0.5, 0.5]))?;
                self.draw(world, page, vec![egui::Event::PointerMoved(spot)])?;
                self.draw(world, page, vec![button(spot, true)])?;
                self.draw(world, page, vec![button(spot, false)])?;
            }
            Step::Drag { item, from, to } => {
                let start = self.spot_now(page, index, item, *from)?;
                let end = self.spot_now(page, index, item, *to)?;
                self.draw(world, page, vec![egui::Event::PointerMoved(start)])?;
                self.draw(world, page, vec![button(start, true)])?;
                for done in 1..=DRAG_MOVES {
                    let at = start.lerp(end, done as f32 / DRAG_MOVES as f32);
                    self.draw(world, page, vec![egui::Event::PointerMoved(at)])?;
                }
                self.draw(world, page, vec![button(end, false)])?;
            }
            Step::Type { text } => {
                self.draw(world, page, vec![egui::Event::Text(text.clone())])?;
            }
            Step::Key { key, ctrl, shift } => {
                let named = key_named(index, key)?;
                let held = egui::Modifiers {
                    ctrl: *ctrl,
                    shift: *shift,
                    command: *ctrl,
                    ..egui::Modifiers::NONE
                };
                let key = |pressed| egui::Event::Key {
                    key: named,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: held,
                };
                self.draw(
                    world,
                    page,
                    vec![egui::Event::ModifiersChanged(held), key(true)],
                )?;
                self.draw(
                    world,
                    page,
                    vec![
                        key(false),
                        egui::Event::ModifiersChanged(egui::Modifiers::NONE),
                    ],
                )?;
            }
        }
        // A pass after the step, so that what the step asked for, such as the keyboard focus, has come.
        self.draw(world, page, Vec::new())
    }

    /// The spot of the item's control at `at`, two fractions of its width and height from its top left corner, as
    /// the last pass drew it; refused when the control is not in sight there.
    fn spot(
        &self,
        page: &Page,
        index: usize,
        item: &Id,
        at: [f64; 2],
    ) -> Result<egui::Pos2, Failure> {
        let place = page.places.get(item).ok_or_else(|| {
            Failure::new(
                Code::Internal,
                format!("input[{index}]: the stand-in's page did not draw the control `{item}`"),
                "this is a bug in the canvas: report it with the command",
            )
        })?;
        // Inside the control's rect by half a point, so that a spot on its edge is on it.
        let rect = place.rect.shrink(0.5);
        let spot = rect.min + egui::vec2(at[0] as f32 * rect.width(), at[1] as f32 * rect.height());
        if place.seen.contains(spot) {
            return Ok(spot);
        }
        Err(Failure::new(
            Code::BadRequest,
            format!(
                "input[{index}]: the control `{item}` is out of sight on the stand-in's page of {}",
                self.size
            ),
            format!(
                "give `size` a height that reaches down to it, such as {}x{}",
                self.size.width,
                (place.rect.bottom().ceil() as u32 + 64).clamp(Size::MIN, Size::MAX)
            ),
        ))
    }

    /// [`Self::spot`] for a step about to run. Its control was in sight before the call's first step ran, so a
    /// failure here means that a step before it moved the control out of sight, as text typed into a field of several
    /// lines grows the field: the failure says that those steps ran, as what they changed stays.
    fn spot_now(
        &self,
        page: &Page,
        index: usize,
        item: &Id,
        at: [f64; 2],
    ) -> Result<egui::Pos2, Failure> {
        self.spot(page, index, item, at).map_err(|failure| Failure {
            message: format!(
                "{}, where a step before it moved it; the steps before it ran, and what they changed stays",
                failure.message
            ),
            ..failure
        })
    }
}

/// A press, or a release, of the primary button at `spot`.
fn button(spot: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos: spot,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

/// The key egui names `name`, for the `index`th step of a call.
fn key_named(index: usize, name: &str) -> Result<egui::Key, Failure> {
    egui::Key::from_name(name).ok_or_else(|| {
        Failure::new(
            Code::BadRequest,
            format!("input[{index}]: egui names no key `{name}`"),
            "name a key as egui does, such as Enter, Tab, Backspace, ArrowLeft or A",
        )
    })
}

/// The failure for a `stand_in` that reached a canvas with a window.
fn refused() -> Failure {
    Failure::new(
        Code::BadRequest,
        "only a canvas started for tests takes stand-in input, as the person's input is the person's, and this \
         canvas has a window",
        "start a canvas for tests, with CANVAS_HEADLESS=1 or CANVAS_HEADLESS=render and a socket of its own in \
         CANVAS_SOCKET, and send it there",
    )
}

/// Answers a `stand_in` of the session's board: runs `input`'s steps on the board's page, at `size`, and answers the
/// board's values after them. A canvas with a window refuses it ([`StandIn`]). A call that cannot run whole is
/// refused before any step runs: one of more than [`Step::MOST_IN_A_CALL`] steps, of a size out of range, or with a
/// step that aims at an item the board lacks or at an item that is no control, names a key egui does not, or aims at
/// a control out of sight on the page as it stands before the steps. A step can still move a later step's control out
/// of sight, as text typed into a field of several lines grows the field: the later step then fails the call, after
/// the steps before it ran, and what they changed stays ([`Pass::spot_now`]).
pub fn answer(
    world: &mut World,
    session: &Id,
    board: &Id,
    input: &[Step],
    size: Option<Size>,
) -> Result<StateRead, Failure> {
    if !world.contains_resource::<StandIn>() {
        return Err(refused());
    }
    if input.len() > Step::MOST_IN_A_CALL {
        return Err(Failure::new(
            Code::TooLarge,
            format!(
                "the stand-in takes at most {} steps a call, and this one has {}",
                Step::MOST_IN_A_CALL,
                input.len()
            ),
            "send the steps in several calls: the page keeps what has the keyboard focus from one to the next",
        ));
    }
    let size = size.unwrap_or(DEFAULT_SIZE);
    size.check().map_err(|failure| Failure {
        message: format!("a stand-in's page of {size} is out of range"),
        ..failure
    })?;
    let found = world
        .resource::<Boards>()
        .find(session, board)
        .ok_or_else(|| no_such_board(board))?;
    for (index, step) in input.iter().enumerate() {
        if let Some(item) = step.item() {
            let held = found
                .items
                .iter()
                .find(|held| held.id == *item)
                .ok_or_else(|| {
                    Failure::new(
                        Code::NoSuchItem,
                        format!("input[{index}]: board `{board}` has no item `{item}`"),
                        format!("`canvas board get {board}` lists the board's items"),
                    )
                })?;
            if !matches!(held.content, HeldContent::Control(_)) {
                return Err(Failure::new(
                    Code::BadRequest,
                    format!(
                        "input[{index}]: the item `{item}` is a {}, and a step aims at a control",
                        held.content.kind()
                    ),
                    format!(
                        "aim a `click` or a `drag` at a button, a toggle, a choice, a slider, a number or a field; \
                         `canvas board get {board}` lists the board's items with their kinds"
                    ),
                ));
            }
        }
        if let Step::Key { key, .. } = step {
            key_named(index, key)?;
        }
    }
    let store = world.resource::<Store>().clone();
    let waker = world.resource::<Waker>().clone();
    world.resource_scope(|world, mut stand_in: Mut<StandIn>| {
        let page = match stand_in.pages.entry((session.clone(), board.clone())) {
            hash_map::Entry::Occupied(page) => page.into_mut(),
            hash_map::Entry::Vacant(place) => place.insert(Page::new(store, waker)?),
        };
        let pass = Pass {
            session,
            board,
            size,
        };
        pass.settle(world, page)?;
        // Each control a step aims at is in sight on the page as it stands before any step runs.
        for (index, step) in input.iter().enumerate() {
            match step {
                Step::Click { item, at } => {
                    pass.spot(page, index, item, at.unwrap_or([0.5, 0.5]))?;
                }
                Step::Drag { item, from, to } => {
                    pass.spot(page, index, item, *from)?;
                    pass.spot(page, index, item, *to)?;
                }
                Step::Type { .. } | Step::Key { .. } => {}
            }
        }
        for (index, step) in input.iter().enumerate() {
            pass.run(world, page, index, step)?;
        }
        Ok::<(), Failure>(())
    })?;
    let state = world
        .resource::<Boards>()
        .find(session, board)
        .map(|found| found.values.clone())
        .unwrap_or_default();
    Ok(StateRead {
        board: board.clone(),
        state,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use serde_json::json;
    use symbios_canvas_protocol::{HeldItem, MAX_STORE_BYTES, StateValue};

    use super::*;
    use crate::boards::Document;
    use crate::control::tests::TestDir;

    fn id(name: &str) -> Id {
        Id::new(name).unwrap()
    }

    /// The world of a canvas started for tests, with a store of its own, whose session `s1` has the board `song`
    /// holding `items` and declaring `state`.
    fn canvas(dir: &TestDir, items: Vec<HeldItem>, state: &serde_json::Value) -> World {
        let mut world = World::new();
        world.insert_resource(Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap());
        // Nothing waits on the loop's end: the stand-in draws its pages itself, in the call.
        world.insert_resource(Waker::Headless(mpsc::channel().0));
        world.init_resource::<StandIn>();
        let mut boards = Boards::default();
        let document = Document {
            title: "Song".into(),
            items,
            layout: None,
            state: serde_json::from_value(state.clone()).unwrap(),
        };
        boards
            .apply(&id("s1"), &id("song"), document, false)
            .unwrap();
        world.insert_resource(boards);
        world
    }

    fn control(item: &str, wire: serde_json::Value) -> HeldItem {
        HeldItem {
            id: id(item),
            title: None,
            caption: None,
            content: serde_json::from_value(wire).unwrap(),
        }
    }

    /// A control of each kind, each on a value [`start`] declares.
    fn controls() -> Vec<HeldItem> {
        vec![
            control(
                "play",
                json!({"kind": "button", "label": "Play", "value": "plays"}),
            ),
            control(
                "loop",
                json!({"kind": "toggle", "label": "Loop", "value": "looped"}),
            ),
            control(
                "chord",
                json!({"kind": "choice", "label": "Chord", "value": "chord", "style": "list",
                       "options": ["C", "G", {"value": "Am", "label": "A minor"}]}),
            ),
            control(
                "level",
                json!({"kind": "slider", "label": "Level", "value": "level", "min": 0, "max": 100, "step": 25}),
            ),
            control(
                "tempo",
                json!({"kind": "number", "label": "Tempo", "value": "bpm", "min": 40, "max": 400, "step": 1}),
            ),
            control(
                "notes",
                json!({"kind": "field", "label": "Notes", "value": "notes", "placeholder": "What the song is"}),
            ),
        ]
    }

    /// The state [`controls`] show.
    fn start() -> serde_json::Value {
        json!({"plays": 0, "looped": false, "chord": "C", "level": 0, "bpm": 90, "notes": ""})
    }

    /// Runs the steps `input` on the board `song` of session `s1`, at `size`.
    fn run(
        world: &mut World,
        input: serde_json::Value,
        size: Option<Size>,
    ) -> Result<State, Failure> {
        let input: Vec<Step> = serde_json::from_value(input).unwrap();
        answer(world, &id("s1"), &id("song"), &input, size).map(|read| read.state)
    }

    #[test]
    fn each_control_changes_its_value_as_the_stand_in_clicks_drags_and_types_through_it() {
        let dir = TestDir::new("stand-in-controls");
        let mut world = canvas(&dir, controls(), &start());

        let pressed = run(
            &mut world,
            json!([{"click": "play"}, {"click": "play"}, {"click": "loop"}]),
            None,
        )
        .unwrap();
        // The third option, one per line, and three quarters along a slider from 0 to 100 by 25.
        let picked = run(
            &mut world,
            json!([{"click": "chord", "at": [0.1, 0.85]}, {"click": "level", "at": [0.75, 0.5]}]),
            None,
        )
        .unwrap();
        let dragged = run(
            &mut world,
            json!([{"drag": "tempo", "from": [0.5, 0.5], "to": [1.0, 0.5]}]),
            None,
        )
        .unwrap();
        let typed = run(
            &mut world,
            json!([{"click": "notes"}, {"type": "hello"}]),
            None,
        )
        .unwrap();
        // The field keeps the keyboard focus from one call to the next.
        let more = run(
            &mut world,
            json!([{"type": " world"}, {"key": "Backspace"}]),
            None,
        )
        .unwrap();

        let value = |state: &State, name: &str| state[&id(name)].clone();
        assert_eq!(
            value(&pressed, "plays"),
            StateValue::Number(2.0),
            "each press adds 1"
        );
        assert_eq!(value(&pressed, "looped"), StateValue::Bool(true));
        assert_eq!(value(&picked, "chord"), StateValue::Text("Am".into()));
        assert_eq!(value(&picked, "level"), StateValue::Number(75.0));
        let StateValue::Number(bpm) = value(&dragged, "bpm") else {
            panic!("{dragged:?}");
        };
        assert!(
            bpm > 90.0 && bpm <= 400.0 && bpm.fract() == 0.0,
            "dragged to {bpm}"
        );
        assert_eq!(value(&typed, "notes"), StateValue::Text("hello".into()));
        assert_eq!(value(&more, "notes"), StateValue::Text("hello worl".into()));
        let boards = world.resource::<Boards>();
        let board = boards.find(&id("s1"), &id("song")).unwrap();
        assert_eq!(board.revision, 1, "a control's change is no revision");
        assert_eq!(board.values, more);
        assert!(
            boards.has_unsaved(),
            "kept as the person's are, by the end of the frame"
        );
    }

    #[test]
    fn a_call_that_cannot_run_whole_is_refused_before_any_step_runs() {
        let dir = TestDir::new("stand-in-refused");
        let mut items = controls();
        items.push(HeldItem {
            id: id("words"),
            title: None,
            caption: None,
            content: HeldContent::Text {
                hash: crate::store::content_hash(b"words"),
                size: 5,
            },
        });
        let mut world = canvas(&dir, items, &start());
        let mut refused = |input: serde_json::Value, size: Option<Size>| {
            run(&mut world, input, size).unwrap_err()
        };
        let press = json!({"click": "play"});

        let ghost = refused(json!([press, {"click": "ghost"}]), None);
        let words = refused(
            json!([press, {"drag": "words", "from": [0, 0], "to": [1, 1]}]),
            None,
        );
        let key = refused(json!([press, {"key": "Hyper"}]), None);
        let many = refused(json!(vec![press.clone(); Step::MOST_IN_A_CALL + 1]), None);
        let tiny = refused(
            json!([press]),
            Some(Size {
                width: 8,
                height: 8,
            }),
        );
        let below = refused(
            json!([press, {"type": "x"}, {"click": "notes"}]),
            Some(Size {
                width: 1280,
                height: 160,
            }),
        );
        let input: Vec<Step> = serde_json::from_value(json!([press])).unwrap();
        let elsewhere = answer(&mut world, &id("s2"), &id("song"), &input, None).unwrap_err();

        assert_eq!(
            (ghost.code, ghost.message.as_str()),
            (
                Code::NoSuchItem,
                "input[1]: board `song` has no item `ghost`"
            )
        );
        assert_eq!(
            (words.code, words.message.as_str()),
            (
                Code::BadRequest,
                "input[1]: the item `words` is a text, and a step aims at a control"
            )
        );
        assert_eq!(
            (key.code, key.message.as_str()),
            (Code::BadRequest, "input[1]: egui names no key `Hyper`")
        );
        assert_eq!(many.code, Code::TooLarge);
        assert_eq!(
            (tiny.code, tiny.message.as_str()),
            (Code::BadContent, "a stand-in's page of 8x8 is out of range")
        );
        assert_eq!(below.code, Code::BadRequest);
        assert!(
            below.message.starts_with(
                "input[2]: the control `notes` is out of sight on the stand-in's page of 1280x160"
            ),
            "{}",
            below.message
        );
        assert_eq!(elsewhere.code, Code::NoSuchBoard);
        let board = world
            .resource::<Boards>()
            .find(&id("s1"), &id("song"))
            .unwrap();
        assert_eq!(
            board.values,
            serde_json::from_value::<State>(start()).unwrap(),
            "no step ran"
        );
    }

    #[test]
    fn a_number_typed_counts_whole_once_enter_is_pressed() {
        let dir = TestDir::new("stand-in-typed-number");
        let items = vec![control(
            "count",
            json!({"kind": "number", "label": "Count", "value": "count", "step": 5}),
        )];
        let mut world = canvas(&dir, items, &json!({"count": 20}));

        // A click gives the box the keyboard focus with its text selected, which what is typed takes the place of,
        // a key at a time, as a person types.
        let typed = run(
            &mut world,
            json!([{"click": "count"}, {"type": "1"}, {"type": "5"}]),
            None,
        )
        .unwrap();
        let entered = run(&mut world, json!([{"key": "Enter"}]), None).unwrap();

        // Taken a key at a time, "1" would have been kept to the step as 0, which egui then shows in place of the
        // text typed, and "5" typed after it would have made 5.
        assert_eq!(
            typed[&id("count")],
            StateValue::Number(20.0),
            "nothing typed counts before Enter"
        );
        assert_eq!(entered[&id("count")], StateValue::Number(15.0));
    }

    #[test]
    fn a_step_whose_control_an_earlier_step_moved_out_of_sight_fails_the_call_with_the_earlier_steps_done()
     {
        let dir = TestDir::new("stand-in-moved");
        let items = vec![
            control(
                "notes",
                json!({"kind": "field", "label": "Notes", "value": "notes", "lines": 3}),
            ),
            control(
                "go",
                json!({"kind": "button", "label": "Go", "value": "goes"}),
            ),
        ];
        let mut world = canvas(&dir, items, &json!({"notes": "", "goes": 0}));
        let tall = Size {
            width: 1280,
            height: 2000,
        };
        run(&mut world, json!([]), Some(tall)).unwrap();
        let bottom = world.resource::<StandIn>().pages[&(id("s1"), id("song"))].places[&id("go")]
            .rect
            .bottom();
        // A page that ends a little below the button, which a field grown by many lines pushes past its end.
        let short = Size {
            width: 1280,
            height: bottom.ceil() as u32 + 16,
        };
        let words = "a word or two ".repeat(200);

        let moved = run(
            &mut world,
            json!([{"click": "notes"}, {"type": words}, {"click": "go"}]),
            Some(short),
        )
        .unwrap_err();

        assert_eq!(moved.code, Code::BadRequest);
        assert!(
            moved
                .message
                .starts_with("input[2]: the control `go` is out of sight")
                && moved.message.ends_with(
                    "where a step before it moved it; the steps before it ran, and what they changed stays"
                ),
            "{}",
            moved.message
        );
        let board = world
            .resource::<Boards>()
            .find(&id("s1"), &id("song"))
            .unwrap();
        assert_eq!(board.values[&id("notes")], StateValue::Text(words));
        assert_eq!(board.values[&id("goes")], StateValue::Number(0.0));
    }
}
