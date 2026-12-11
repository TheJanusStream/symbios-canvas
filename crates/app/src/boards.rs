//! The boards: every session's pages, in the order they were made, which is the order of their tabs. A session
//! reaches only its own boards; two sessions can each have a board of one id.
//!
//! A board here is its document at its latest revision: its title, its items, its layout and the names of its state
//! with their starting values; and the values of its state now, which are no revision. An item names its content,
//! which the store keeps, by hash. Each revision is kept on disk as it is made ([`Disk`]), and the values whenever
//! they change: the boards come back at their latest revisions, with their values, when the canvas starts again, and
//! an older revision reads back from there.
//!
//! A board's values follow its document by one rule, whatever declares the names ([`keep_or_start`]): a name keeps
//! its value while the document declares it with a starting value of the value's type, and starts from its starting
//! value when it is new, when its type changes, or when an apply says to start again; a name the document declares no
//! more goes with its value.
//!
//! A change is made to a draft of the board ([`Draft`]): the changes of a patch one after another, or the one change
//! of a put, a remove, a layout or a title, which is a patch of one change. The draft becomes the board's next
//! revision once that is kept on disk, and the values it changes with it ([`Boards::keep`]): what the disk cannot keep
//! changes nothing and fails, so that the window never shows what a restart would lose.
//!
//! A control on a board shows a value its state declares, of the control's type: a put of one meets the state as the
//! changes before it left it, and a change that takes away a name a control shows, or gives it another type, fails
//! ([`Draft::shows`], [`Draft::declare`]). What the person changes through a control comes in one way, with where it
//! came from ([`Boards::operate`]), and is written at the end of the frame, at most every [`WRITE_EVERY`] while the
//! person keeps changing it.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io;
use std::thread;
use std::time::{Duration, Instant};

use bevy::app::AppExit;
use bevy::log::{debug, warn};
use bevy::prelude::{MessageReader, Res, ResMut, Resource};
use symbios_canvas_protocol::control::Shows;
use symbios_canvas_protocol::{
    Board as BoardAnswer, BoardApplied, BoardCreated, BoardList, BoardPatched, BoardRemoved,
    BoardSummary, Change, Code, Failure, HeldContent, HeldItem, Id, ItemRemoved, ItemSet,
    ItemWritten, LayoutWritten, MAX_BOARD_ITEMS, MAX_STATE_NAMES, Node, Problem, State, StateRead,
    StateType, StateValue, StateWritten, check_label, check_state_change, check_state_len,
};

use crate::control::Waker;
use crate::persist::{Disk, Saved};

/// One board: whose it is, its document at its latest revision, and the values of its state now.
#[derive(Debug, Clone, PartialEq)]
pub struct Board {
    /// The session the board belongs to.
    pub session: Id,
    /// The board's id in its session.
    pub id: Id,
    /// Where the board stands in the order the boards were made.
    pub made: u64,
    /// The title on its tab.
    pub title: String,
    /// Its latest revision: 1 when it was made, one more with each change.
    pub revision: u64,
    /// Its layout; `None` for the default, one column.
    pub layout: Option<Node>,
    /// Its items, in the order they were put.
    pub items: Vec<HeldItem>,
    /// The names of its state its document declares, each with its starting value.
    pub state: State,
    /// The values of its state now: one for each name `state` declares, of the type of its starting value.
    pub values: State,
    /// Whether its values have changed since they were last kept on disk: those a call changes are kept before it
    /// answers, and those that could not be moved into place behind a kept revision ([`Boards::keep`]) are written
    /// again a moment later ([`Boards::save_values`]), and at the latest when the canvas ends ([`keep_values`]).
    pub unsaved: bool,
    /// When its values were last written at the end of a frame, for the person's changes or a retry: the person's
    /// changes wait until [`WRITE_EVERY`] after it to be written again ([`Boards::save_values`]).
    pub written: Option<Instant>,
}

impl Board {
    fn is(&self, session: &Id, board: &Id) -> bool {
        self.session == *session && self.id == *board
    }

    fn summary(&self) -> BoardSummary {
        BoardSummary {
            board: self.id.clone(),
            session: self.session.clone(),
            title: self.title.clone(),
            revision: self.revision,
            items: u32::try_from(self.items.len()).unwrap_or(u32::MAX),
        }
    }

    fn answer(&self) -> BoardAnswer {
        BoardAnswer {
            board: self.id.clone(),
            session: self.session.clone(),
            title: self.title.clone(),
            revision: self.revision,
            layout: self.layout.clone(),
            items: self.items.clone(),
            state: self.state.clone(),
        }
    }

    /// The board as its revision on disk holds it.
    fn saved(&self) -> Saved {
        Saved {
            session: self.session.clone(),
            board: self.id.clone(),
            made: self.made,
            title: self.title.clone(),
            revision: self.revision,
            layout: self.layout.clone(),
            items: self.items.clone(),
            state: self.state.clone(),
        }
    }
}

/// A board as its revision on disk holds it, its values its starting values.
impl From<Saved> for Board {
    fn from(saved: Saved) -> Self {
        Self {
            session: saved.session,
            id: saved.board,
            made: saved.made,
            title: saved.title,
            revision: saved.revision,
            layout: saved.layout,
            items: saved.items,
            values: saved.state.clone(),
            state: saved.state,
            unsaved: false,
            written: None,
        }
    }
}

/// The values a board's state holds once its document declares `declared`: for each name, its value in `held` when
/// that is of the type of the name's starting value and keeps its caps, unless `reset`, and its starting value
/// otherwise. A name `declared` does not have is gone, with its value.
pub fn keep_or_start(declared: &State, held: &State, reset: bool) -> State {
    declared
        .iter()
        .map(|(name, start)| {
            let kept = held.get(name).filter(|value| {
                !reset && value.type_of() == start.type_of() && value.check(name.as_str()).is_ok()
            });
            (name.clone(), kept.unwrap_or(start).clone())
        })
        .collect()
}

/// Every board, in the order the boards were made, and the disk that keeps their revisions and their values.
#[derive(Resource, Debug, Default)]
pub struct Boards {
    boards: Vec<Board>,
    /// Where each revision is kept; none for boards kept in memory only, as in tests.
    disk: Option<Disk>,
    /// The place in the order of making that the next new board takes.
    next_made: u64,
    /// When values the disk could not keep are tried again, so that a disk that keeps failing is not tried, and
    /// told of in the log, in every frame.
    retry_at: Option<Instant>,
    /// The time a thread waits to wake the canvas at, for values that wait ([`Boards::wake_when_due`]), so that one
    /// waits at a time.
    waking: Option<Instant>,
}

/// How long values the disk could not keep wait before they are written again.
const RETRY_AFTER: Duration = Duration::from_secs(1);

/// The least time between two writes of a board's values that the person's changes make: while the person keeps
/// dragging a slider or typing, the values are written at most four times a second, and the last change always.
pub const WRITE_EVERY: Duration = Duration::from_millis(250);

/// Where a change of a board's values that no call makes comes from: the person, through a control in the window, or
/// the stand-in, which a canvas started for tests takes in the person's place (`stand_in`). The events of milestone
/// M2 (canvas #17) are to say which.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The person, in the window.
    Person,
    /// The stand-in, in place of the person, for tests.
    StandIn,
}

impl Source {
    /// Who it is, as the log says it.
    fn who(self) -> &'static str {
        match self {
            Self::Person => "the person",
            Self::StandIn => "the stand-in",
        }
    }
}

impl Boards {
    /// The boards that `disk` keeps, each at its latest revision that reads, with the values of its state that the
    /// disk keeps for the names that revision declares, each of its type; any other name starts from its starting
    /// value. Every revision made from now on, and every value set, is kept there.
    pub fn open(disk: Disk) -> Result<Self, String> {
        let mut boards: Vec<Board> = disk.load()?.into_iter().map(Board::from).collect();
        for board in &mut boards {
            if let Some(values) = disk.load_values(&board.session, &board.id)? {
                board.values = keep_or_start(&board.state, &values, false);
            }
        }
        let next_made = boards
            .iter()
            .map(|board| board.made.saturating_add(1))
            .max()
            .unwrap_or(0);
        Ok(Self {
            boards,
            disk: Some(disk),
            next_made,
            retry_at: None,
            waking: None,
        })
    }

    /// Every board, in the order the boards were made.
    pub fn all(&self) -> &[Board] {
        &self.boards
    }

    /// Makes the session's board `board` with `title`, or gives the session's board of that id the title. A new
    /// title is a change, and makes a revision; the title it has already changes nothing, so that running the
    /// command twice leaves the board as it was.
    pub fn make(&mut self, session: &Id, board: &Id, title: &str) -> Result<BoardCreated, Failure> {
        if let Some(found) = self.find(session, board) {
            let mut draft = Draft::of(found, board);
            title.clone_into(&mut draft.title);
            let (revision, _) = self.keep(session, board, draft, false)?;
            return Ok(BoardCreated {
                board: board.clone(),
                revision,
                created: false,
            });
        }
        self.create(session, board, title, Vec::new(), None, State::new())?;
        Ok(BoardCreated {
            board: board.clone(),
            revision: 1,
            created: true,
        })
    }

    /// Makes the session's board `board` what a document says: its title, its items in their order, its layout and
    /// the names of its state with their starting values, each checked already ([`crate::items::keep_document`]). A
    /// board the session does not have is made at revision 1, its values its starting values; on one it has, the
    /// document replaces all four, the items it does not name go, and its values follow the names it declares
    /// ([`keep_or_start`]), each starting again when `reset`. A document the board is already makes no revision,
    /// and leaves its values as they are, unless `reset`.
    pub fn apply(
        &mut self,
        session: &Id,
        board: &Id,
        document: Document,
        reset: bool,
    ) -> Result<BoardApplied, Failure> {
        if self.find(session, board).is_none() {
            let Document {
                title,
                items,
                layout,
                state,
            } = document;
            self.create(session, board, &title, items, layout, state)?;
            return Ok(BoardApplied {
                board: board.clone(),
                revision: 1,
                created: true,
                changed: true,
            });
        }
        let draft = Draft::new(board, document);
        let (revision, changed) = self.keep(session, board, draft, reset)?;
        Ok(BoardApplied {
            board: board.clone(),
            revision,
            created: false,
            changed,
        })
    }

    /// Changes the session's board by a patch's changes, in their order, each meeting the board as those before it
    /// left it, with what the socket's thread kept of each ([`crate::items::keep_patch`]): together, as one
    /// revision, or not at all. A patch that leaves the board as it was makes no revision. One with problems changes
    /// nothing, and fails with every problem found, each at its change ([`Failure::patch`]); each change is checked
    /// as if those before it had worked, so that a put with a problem is not told again as a problem of a later
    /// change that names its item.
    pub fn patch(
        &mut self,
        session: &Id,
        board: &Id,
        changes: &[Change],
        kept: Vec<Result<Option<HeldItem>, Failure>>,
    ) -> Result<BoardPatched, Failure> {
        let found = self
            .find(session, board)
            .ok_or_else(|| no_such_board(board))?;
        if kept.len() != changes.len() {
            return Err(not_kept_for(format!(
                "with what was kept for {} of its {} changes",
                kept.len(),
                changes.len()
            )));
        }
        let mut draft = Draft::of(found, board);
        let mut problems = Vec::new();
        for (index, (change, kept)) in changes.iter().zip(kept).enumerate() {
            let mut problem = |failure| {
                problems.push(Problem::new(
                    format!("changes[{index}]"),
                    change.item(),
                    failure,
                ));
            };
            match (change, kept) {
                (Change::Put(item), Ok(Some(held))) => {
                    if let Err(failure) = draft.shows(&held).and_then(|()| draft.put(held)) {
                        draft.stand_in(&item.id, item.content.kind());
                        problem(failure);
                    }
                }
                // A put with a problem of its own is told as well when the board has no room for it, which is to
                // be mended too.
                (Change::Put(item), Err(failure)) => {
                    problem(failure);
                    if let Err(full) = draft.room_for(&item.id) {
                        problem(full);
                    }
                    draft.stand_in(&item.id, item.content.kind());
                }
                (Change::Put(_), Ok(None)) => {
                    return Err(not_kept_for(format!(
                        "without the item of its put at changes[{index}]"
                    )));
                }
                (Change::Remove(id), _) => {
                    draft.remove(id);
                }
                (Change::Set(set), _) => {
                    if let Err(failure) = draft.set(set) {
                        problem(failure);
                    }
                }
                (Change::Layout(layout), _) => {
                    if let Err(failure) = draft.lay_out(layout.clone()) {
                        problem(failure);
                    }
                }
                (Change::Title(title), _) => {
                    if let Err(failure) = draft.retitle(title) {
                        problem(failure);
                    }
                }
                (Change::State(names), _) => {
                    if let Err(failure) = draft.declare(names) {
                        problem(failure);
                    }
                }
            }
        }
        if !problems.is_empty() {
            return Err(Failure::patch(problems));
        }
        let (revision, changed) = self.keep(session, board, draft, false)?;
        Ok(BoardPatched {
            board: board.clone(),
            revision,
            changed,
        })
    }

    /// Makes a board the session does not have, at revision 1, with what it holds, its values its starting values,
    /// and keeps that revision on disk. Its values need no file of their own until they change: a board without one
    /// starts from its starting values.
    fn create(
        &mut self,
        session: &Id,
        board: &Id,
        title: &str,
        items: Vec<HeldItem>,
        layout: Option<Node>,
        state: State,
    ) -> Result<(), Failure> {
        let made = Board {
            session: session.clone(),
            id: board.clone(),
            made: self.next_made,
            title: title.to_owned(),
            revision: 1,
            layout,
            items,
            values: state.clone(),
            state,
            unsaved: false,
            written: None,
        };
        if let Some(disk) = &self.disk {
            // A board made anew starts with no revisions on disk. A directory a board of its id left, whose
            // revisions did not read as the boards loaded, is set aside rather than written over.
            if let Some(aside) = disk
                .set_aside(session, board)
                .map_err(|error| not_kept(&made, &error))?
            {
                warn!(
                    "board {session}/{board} is made anew; what was on disk under its id is kept at {}",
                    aside.display()
                );
            }
            disk.save(&made.saved())
                .map_err(|error| not_kept(&made, &error))?;
        }
        self.boards.push(made);
        self.next_made = self.next_made.saturating_add(1);
        Ok(())
    }

    /// The session's boards, or with no session every board, in the order of their tabs.
    pub fn list(&self, session: Option<&Id>) -> BoardList {
        BoardList {
            boards: self
                .boards
                .iter()
                .filter(|board| session.is_none_or(|session| board.session == *session))
                .map(Board::summary)
                .collect(),
        }
    }

    /// The session's board at its latest revision, or at an earlier one, which the disk reads back.
    pub fn get(
        &self,
        session: &Id,
        board: &Id,
        revision: Option<u64>,
    ) -> Result<BoardAnswer, Failure> {
        let found = self
            .find(session, board)
            .ok_or_else(|| no_such_board(board))?;
        match revision {
            Some(0) => Err(Failure::new(
                Code::NoSuchRevision,
                format!("board `{board}` has no revision 0: revisions start at 1"),
                format!("run `canvas board get {board}` for the latest"),
            )),
            Some(asked) if asked > found.revision => Err(Failure::new(
                Code::NoSuchRevision,
                format!(
                    "board `{board}` has no revision {asked}: its latest is {}",
                    found.revision
                ),
                format!("run `canvas board get {board}` for the latest"),
            )),
            Some(asked) if asked < found.revision => self.past(found, asked),
            _ => Ok(found.answer()),
        }
    }

    /// An earlier revision of a board, read back from the disk.
    fn past(&self, found: &Board, asked: u64) -> Result<BoardAnswer, Failure> {
        let board = &found.id;
        let read = match &self.disk {
            Some(disk) => disk.read(&found.session, board, asked),
            None => Ok(None),
        };
        match read {
            Ok(Some(saved)) => Ok(BoardAnswer {
                board: saved.board,
                session: saved.session,
                title: saved.title,
                revision: saved.revision,
                layout: saved.layout,
                items: saved.items,
                state: saved.state,
            }),
            Ok(None) => Err(Failure::new(
                Code::NoSuchRevision,
                format!(
                    "board `{board}` no longer has revision {asked} on disk; its latest is {}",
                    found.revision
                ),
                format!("run `canvas board get {board}` for the latest"),
            )),
            Err(error) => Err(Failure::new(
                Code::Io,
                format!("revision {asked} of board `{board}` does not read: {error}"),
                format!("the latest revision reads as it is: run `canvas board get {board}`"),
            )),
        }
    }

    /// Puts an item, its content already kept, on the session's board: a new id at the end, and one the board has
    /// already in its place, which keeps its place in the layout too. A put that changes nothing makes no revision.
    /// A board that holds [`MAX_BOARD_ITEMS`] takes no new item, but its items can still be replaced. It is a patch
    /// of one change, `put`.
    pub fn put_item(
        &mut self,
        session: &Id,
        board: &Id,
        item: HeldItem,
    ) -> Result<ItemWritten, Failure> {
        let found = self
            .find(session, board)
            .ok_or_else(|| no_such_board(board))?;
        let id = item.id.clone();
        let mut draft = Draft::of(found, board);
        // A control meets the board's state as it is, at the place of its value in the call.
        draft.shows(&item).map_err(|failure| {
            Failure::values(vec![Problem::new("item.content.value", Some(&id), failure)])
        })?;
        let replaced = draft.put(item)?;
        let (revision, _) = self.keep(session, board, draft, false)?;
        Ok(ItemWritten {
            board: board.clone(),
            item: id,
            revision,
            replaced,
        })
    }

    /// Removes an item from the session's board, and from its layout, with any row or column it leaves empty.
    /// Removing one that is not there is no failure, and makes no revision. It is a patch of one change, `remove`.
    pub fn remove_item(
        &mut self,
        session: &Id,
        board: &Id,
        item: &Id,
    ) -> Result<ItemRemoved, Failure> {
        let found = self
            .find(session, board)
            .ok_or_else(|| no_such_board(board))?;
        let mut draft = Draft::of(found, board);
        let removed = draft.remove(item);
        let (revision, _) = self.keep(session, board, draft, false)?;
        Ok(ItemRemoved {
            board: board.clone(),
            item: item.clone(),
            revision,
            removed,
        })
    }

    /// Sets the layout of the session's board, or with none goes back to the default, one column. The layout's
    /// shape is checked ([`Node::check`]), and every item it names must be on the board. The layout the board has
    /// already changes nothing, and makes no revision. It is a patch of one change, `layout`.
    pub fn set_layout(
        &mut self,
        session: &Id,
        board: &Id,
        layout: Option<Node>,
    ) -> Result<LayoutWritten, Failure> {
        let found = self
            .find(session, board)
            .ok_or_else(|| no_such_board(board))?;
        let mut draft = Draft::of(found, board);
        draft.lay_out(layout)?;
        let (revision, _) = self.keep(session, board, draft, false)?;
        Ok(LayoutWritten {
            board: board.clone(),
            revision,
        })
    }

    /// The values of the session's board's state now: every one, or those `names` names. A name the board's
    /// document does not declare fails, with every such name asked for, each once. The request that names them
    /// names at most [`MAX_STATE_NAMES`], as it is read.
    pub fn state(&self, session: &Id, board: &Id, names: &[Id]) -> Result<StateRead, Failure> {
        let found = self
            .find(session, board)
            .ok_or_else(|| no_such_board(board))?;
        if names.is_empty() {
            return Ok(StateRead {
                board: board.clone(),
                state: found.values.clone(),
            });
        }
        let mut unknown: Vec<&Id> = Vec::new();
        let mut told: HashSet<&Id> = HashSet::new();
        for name in names {
            if !found.values.contains_key(name) && told.insert(name) {
                unknown.push(name);
            }
        }
        if !unknown.is_empty() {
            let listed: Vec<String> = unknown.iter().map(|name| format!("`{name}`")).collect();
            let message = match listed.as_slice() {
                [one] => format!("board `{board}` declares no {one} in its state"),
                many => format!(
                    "board `{board}` declares none of {} in its state",
                    many.join(", ")
                ),
            };
            return Err(Failure::new(
                Code::NoSuchState,
                message,
                format!(
                    "run `canvas state get {board}` for the names it declares; a name is declared in the document's \
                     `state`, with its starting value, by `canvas board apply` or a patch's `state` change"
                ),
            ));
        }
        Ok(StateRead {
            board: board.clone(),
            state: names
                .iter()
                .filter_map(|name| Some((name.clone(), found.values.get(name)?.clone())))
                .collect(),
        })
    }

    /// Sets values of the session's board's state, together or not at all, as [`Boards::with_values`] checks them.
    /// The values are kept on disk first, and the board takes them once they are there, so that values the disk
    /// cannot keep change nothing, and fail. Values set to what they are change nothing, and nothing is written.
    /// They make no revision. Answers whether a value changed.
    pub fn set_state(
        &mut self,
        session: &Id,
        board: &Id,
        values: &State,
    ) -> Result<StateWritten, Failure> {
        let index = self
            .position(session, board)
            .ok_or_else(|| no_such_board(board))?;
        let next = self.with_values(index, values)?;
        let changed = next != self.boards[index].values;
        if changed {
            self.write_values(index, next)?;
        }
        Ok(StateWritten {
            board: board.clone(),
            changed,
        })
    }

    /// Sets values of the session's board that a control changed, which came from `source`, checked as the agent's are
    /// ([`Boards::with_values`]): together or not at all. They make no revision and mark no tab, and they are kept by
    /// marking the board's values unsaved, which the end of the frame writes ([`keep_values`]), at most every
    /// [`WRITE_EVERY`] while they keep changing. Every change the person makes comes here, and every change the
    /// stand-in makes in the person's place, so that what comes of one can say where it came from. Answers whether a
    /// value changed.
    pub fn operate(
        &mut self,
        source: Source,
        session: &Id,
        board: &Id,
        values: &State,
    ) -> Result<bool, Failure> {
        let index = self
            .position(session, board)
            .ok_or_else(|| no_such_board(board))?;
        let next = self.with_values(index, values)?;
        let found = &mut self.boards[index];
        if next == found.values {
            return Ok(false);
        }
        debug!(
            "board {session}/{board}: {} changed {}",
            source.who(),
            values.keys().map(Id::as_str).collect::<Vec<_>>().join(", ")
        );
        found.values = next;
        found.unsaved = true;
        Ok(true)
    }

    /// The values of the board at `index` once `values` are set: each name must be one its latest document declares,
    /// and each value of the type of the name's starting value and within its caps. Values with problems fail with
    /// every problem found, each at its value's place ([`Failure::values`]); and values that would leave the board's
    /// text past [`MAX_STATE_BYTES`](symbios_canvas_protocol::MAX_STATE_BYTES) together fail with that, at
    /// `values`. The agent's values come here before they are written at once ([`Boards::set_state`]), and the values
    /// a control changes before they are kept by marking the board's values unsaved ([`Boards::operate`]).
    fn with_values(&self, index: usize, values: &State) -> Result<State, Failure> {
        let found = &self.boards[index];
        let mut problems = Vec::new();
        for (name, value) in values {
            let failure = match found.state.get(name) {
                None => Some(undeclared(&found.id, name)),
                Some(start) if start.type_of() != value.type_of() => {
                    Some(of_another_type(name, start.type_of(), value.type_of()))
                }
                Some(_) => value.check(name.as_str()).err(),
            };
            if let Some(failure) = failure {
                problems.push(Problem::new(format!("values.{name}"), None, failure));
            }
        }
        if !problems.is_empty() {
            return Err(Failure::values(problems));
        }
        let mut next = found.values.clone();
        next.extend(
            values
                .iter()
                .map(|(name, value)| (name.clone(), value.clone())),
        );
        check_state_len(
            &format!("the values of board `{}` would hold", found.id),
            next.values(),
        )
        .map_err(|failure| Failure::values(vec![Problem::new("values", None, failure)]))?;
        Ok(next)
    }

    /// Writes `values` to disk as the values of the board at `index`, and gives the board them once they are there:
    /// values the disk cannot keep change nothing, and fail.
    fn write_values(&mut self, index: usize, values: State) -> Result<(), Failure> {
        let found = &self.boards[index];
        if let Some(disk) = &self.disk {
            disk.save_values(&found.session, &found.id, &values)
                .map_err(|error| values_not_kept(&found.id, &error))?;
        }
        let board = &mut self.boards[index];
        board.values = values;
        board.unsaved = false;
        Ok(())
    }

    /// Whether a board's values wait to be kept on disk ([`Boards::save_values`]).
    pub fn has_unsaved(&self) -> bool {
        self.boards.iter().any(|board| board.unsaved)
    }

    /// Keeps on disk the values of every board whose values have changed since they were last kept, each board's in
    /// one file: what a frame changed is written once, however often it changed, and a board's values written less
    /// than [`WRITE_EVERY`] before `now` wait until then, so that the person's changes write them at most four times
    /// a second. Values the disk cannot keep stay in the board, are told of in the log, and are tried again
    /// [`RETRY_AFTER`] later, not before. The end of the frame wakes an idle canvas when values that wait are due
    /// ([`keep_values`]), and the canvas's end writes them whatever the wait.
    pub fn save_values(&mut self, now: Instant) {
        if self.retry_at.is_some_and(|at| now < at) {
            return;
        }
        self.retry_at = None;
        if !self.write_unsaved(now, false) {
            self.retry_at = Some(now + RETRY_AFTER);
        }
    }

    /// Keeps on disk, as the canvas ends, the values of every board whose values wait to be kept, however long
    /// [`Boards::save_values`] would wait for a disk that failed or for the person's changes to settle: the last
    /// chance to keep them.
    pub fn save_at_exit(&mut self) {
        self.retry_at = None;
        self.write_unsaved(Instant::now(), true);
    }

    /// Writes the values of every board whose values wait to be kept and are due at `now`, each board's in one file,
    /// or every one at the canvas's `end`; and tells of those the disk cannot keep in the log, as tried again or, at
    /// the `end`, as lost. Whether every one written was kept.
    fn write_unsaved(&mut self, now: Instant, end: bool) -> bool {
        let Some(disk) = &self.disk else {
            for board in &mut self.boards {
                board.unsaved = false;
            }
            return true;
        };
        let mut kept = true;
        let due = |board: &Board| {
            end || board
                .written
                .is_none_or(|written| now >= written + WRITE_EVERY)
        };
        for board in self
            .boards
            .iter_mut()
            .filter(|board| board.unsaved && due(board))
        {
            board.written = Some(now);
            match disk.save_values(&board.session, &board.id, &board.values) {
                Ok(()) => board.unsaved = false,
                Err(error) => {
                    let then = if end {
                        "and are lost as the canvas ends"
                    } else {
                        "and are tried again"
                    };
                    warn!(
                        "the values of board {}/{} could not be kept on disk, {then}: {error}",
                        board.session, board.id
                    );
                    kept = false;
                }
            }
        }
        kept
    }

    /// When the values that wait to be kept are next due to be written: those the disk could not keep when they are
    /// to be tried again, and otherwise the first of those the person's changes hold back ([`WRITE_EVERY`]).
    fn due(&self) -> Option<Instant> {
        self.retry_at.or_else(|| {
            self.boards
                .iter()
                .filter(|board| board.unsaved)
                .filter_map(|board| Some(board.written? + WRITE_EVERY))
                .min()
        })
    }

    /// Wakes the canvas, through `waker`, when values that wait are due to be written ([`Boards::due`]), as an idle
    /// canvas draws no frame of its own: a thread sleeps until then. One at a time: none starts while one that wakes
    /// the canvas by then still sleeps, and the frame it wakes looks again.
    fn wake_when_due(&mut self, now: Instant, waker: &Waker) {
        let Some(at) = self.due() else {
            return;
        };
        if self
            .waking
            .is_some_and(|waking| waking > now && waking <= at)
        {
            return;
        }
        let wake = waker.clone();
        let spawned = thread::Builder::new()
            .name("values-due".into())
            .spawn(move || {
                thread::sleep(at.saturating_duration_since(Instant::now()));
                wake.wake();
            });
        match spawned {
            Ok(_) => self.waking = Some(at),
            Err(error) => warn!(
                "nothing wakes the canvas to keep the values that wait; the next call or input does: {error}"
            ),
        }
    }

    /// Removes the session's board, if it has one, with every revision of it on disk.
    pub fn remove(&mut self, session: &Id, board: &Id) -> Result<BoardRemoved, Failure> {
        let Some(index) = self.position(session, board) else {
            return Ok(BoardRemoved {
                board: board.clone(),
                removed: false,
            });
        };
        if let Some(disk) = &self.disk {
            disk.remove(session, board).map_err(|error| {
                Failure::new(
                    Code::Io,
                    format!("the canvas could not remove board `{board}` from disk: {error}"),
                    "the board is still there; the canvas's log may say more",
                )
            })?;
        }
        self.boards.remove(index);
        Ok(BoardRemoved {
            board: board.clone(),
            removed: true,
        })
    }

    /// The session's board of that id.
    pub fn find(&self, session: &Id, board: &Id) -> Option<&Board> {
        self.boards.iter().find(|held| held.is(session, board))
    }

    fn position(&self, session: &Id, board: &Id) -> Option<usize> {
        self.boards.iter().position(|held| held.is(session, board))
    }

    /// Keeps `draft` of the session's board as its next revision, when it differs from the board, with the values
    /// its names leave ([`keep_or_start`]), each starting again when `reset`, or when the draft declared it no more
    /// or gave it another type on the way ([`Draft::done`]). Values past
    /// [`MAX_STATE_BYTES`](symbios_canvas_protocol::MAX_STATE_BYTES) of text together change nothing, and fail.
    ///
    /// Nothing changes until the disk keeps it, so that the window never shows what a restart would lose: values
    /// that change with a revision are written beside their place first ([`Disk::prepare_values`]), the revision
    /// next, and the values are moved into place last. Values or a revision the disk cannot write change nothing,
    /// and fail; only when the last step fails, which a disk that wrote both beside it hardly does, the board keeps
    /// the revision with its values waiting, written again a moment later ([`Boards::save_values`]) and when the
    /// canvas ends. A draft that is the board already makes no revision; values it starts again are kept on disk
    /// before the board takes them, as a `state_set`'s are. Answers the board's revision now, and whether the draft
    /// changed it. A draft that stands in for an item ([`Draft::stand_in`]) belongs to a patch with problems, and
    /// never comes here.
    fn keep(
        &mut self,
        session: &Id,
        board: &Id,
        draft: Draft<'_>,
        reset: bool,
    ) -> Result<(u64, bool), Failure> {
        let index = self
            .position(session, board)
            .ok_or_else(|| no_such_board(board))?;
        let (
            Document {
                title,
                items,
                layout,
                state,
            },
            restarted,
        ) = draft.done();
        let found = &self.boards[index];
        let values = if restarted.is_empty() {
            keep_or_start(&state, &found.values, reset)
        } else {
            let held: State = found
                .values
                .iter()
                .filter(|(name, _)| !restarted.contains(*name))
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect();
            keep_or_start(&state, &held, reset)
        };
        check_state_len(
            &format!("the values of board `{board}` would hold"),
            values.values(),
        )
        .map_err(|mut failure| {
            failure.hint = format!(
                "start them again from their starting values with `canvas board apply --reset-state`, or set the \
                 long values shorter with `canvas state set {board}` first"
            );
            failure
        })?;
        if title == found.title
            && items == found.items
            && layout == found.layout
            && state == found.state
        {
            let revision = found.revision;
            if values != found.values {
                self.write_values(index, values)?;
            }
            return Ok((revision, false));
        }
        let changes_values = values != found.values;
        let mut next = Board {
            session: found.session.clone(),
            id: found.id.clone(),
            made: found.made,
            title,
            revision: found.revision + 1,
            layout,
            items,
            state,
            values,
            unsaved: found.unsaved && !changes_values,
            written: found.written,
        };
        if let Some(disk) = &self.disk {
            let prepared = if changes_values {
                Some(
                    disk.prepare_values(&next.session, &next.id, &next.values)
                        .map_err(|error| values_not_kept(&next.id, &error))?,
                )
            } else {
                None
            };
            // Values prepared for a revision the disk cannot keep are removed as they drop.
            disk.save(&next.saved())
                .map_err(|error| not_kept(&next, &error))?;
            if let Some(Err(error)) = prepared.map(|prepared| prepared.commit()) {
                warn!(
                    "board {}/{}: revision {} is kept, and its values could not be moved into place; they are tried \
                     again: {error}",
                    next.session, next.id, next.revision
                );
                next.unsaved = true;
                self.retry_at
                    .get_or_insert_with(|| Instant::now() + RETRY_AFTER);
            }
        }
        let revision = next.revision;
        self.boards[index] = next;
        Ok((revision, true))
    }

    /// How many sessions have boards.
    pub fn sessions(&self) -> u32 {
        let sessions: BTreeSet<&Id> = self.boards.iter().map(|board| &board.session).collect();
        u32::try_from(sessions.len()).unwrap_or(u32::MAX)
    }

    /// How many boards there are.
    pub fn count(&self) -> u32 {
        u32::try_from(self.boards.len()).unwrap_or(u32::MAX)
    }
}

/// Keeps on disk, at the end of a frame, the values of the boards whose values changed since they were last kept
/// ([`Boards::save_values`]): a frame in which none did costs a look at each board, and changes nothing. Values that
/// wait, for a disk that failed or for the person's changes to settle, wake the canvas, through `waker`, when they
/// are due ([`Boards::wake_when_due`]). In the frame the app ends in, every value that waits is written, the wait
/// passed over ([`Boards::save_at_exit`]), as the window's geometry is kept then.
pub fn keep_values(
    mut exits: MessageReader<AppExit>,
    mut boards: ResMut<Boards>,
    waker: Res<Waker>,
) {
    if exits.read().next().is_some() {
        if boards.has_unsaved() {
            boards.save_at_exit();
        }
        return;
    }
    if boards.has_unsaved() {
        let now = Instant::now();
        boards.save_values(now);
        if boards.has_unsaved() {
            boards.wake_when_due(now, &waker);
        }
    }
}

/// A board's document as a board takes it, each part checked already: its title, its items, its layout, and the
/// names of its state with their starting values.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    /// The title on the board's tab.
    pub title: String,
    /// Its items, in their order.
    pub items: Vec<HeldItem>,
    /// Its layout; `None` for the default, one column.
    pub layout: Option<Node>,
    /// The names of its state, each with its starting value.
    pub state: State,
}

/// A document of `title`, `items` and `layout` that declares no state, as tests apply it.
#[cfg(test)]
pub fn document(title: &str, items: Vec<HeldItem>, layout: Option<Node>) -> Document {
    Document {
        title: title.to_owned(),
        items,
        layout,
        state: State::new(),
    }
}

/// A board's document while changes are made to it, before any is kept ([`Boards::keep`]): the changes of a patch,
/// one after another, or the one change of an `item_put`, an `item_remove`, a `layout_set` or a new title, each
/// meeting the board as those before it left it.
struct Draft<'b> {
    /// The board's id, for what a change's failure says.
    board: &'b Id,
    title: String,
    items: Vec<HeldItem>,
    layout: Option<Node>,
    /// The names of the board's state, each with its starting value.
    state: State,
    /// The items whose put in a patch had a problem, each with the kind it would have been: the changes after it are
    /// checked as if it had worked, so that its problem is not told again as theirs.
    stand_ins: Vec<(Id, &'static str)>,
    /// The ids of the items the draft has and of those it stands in for, so that each name a layout gives is looked
    /// up at once, however many items the board holds.
    names: HashSet<Id>,
    /// The items removed since the layout was last set, which leave it together when the draft is done
    /// ([`Draft::done`]), as taking each out on its own would cost a pass over the layout for every one.
    removed: HashSet<Id>,
    /// The names of the board's state that a change declared no more, or declared with a starting value of another
    /// type: each starts from its starting value when the draft still declares it at the end, whatever the changes
    /// after declared, as each change meets the board as those before it left it.
    restarted: BTreeSet<Id>,
}

impl<'b> Draft<'b> {
    /// A draft of the board `board` that holds `document`, to change.
    fn new(board: &'b Id, document: Document) -> Self {
        let Document {
            title,
            items,
            layout,
            state,
        } = document;
        let names = items.iter().map(|item| item.id.clone()).collect();
        Self {
            board,
            title,
            items,
            layout,
            state,
            stand_ins: Vec::new(),
            names,
            removed: HashSet::new(),
            restarted: BTreeSet::new(),
        }
    }

    /// The board as it is, to change.
    fn of(found: &Board, board: &'b Id) -> Self {
        Self::new(
            board,
            Document {
                title: found.title.clone(),
                items: found.items.clone(),
                layout: found.layout.clone(),
                state: found.state.clone(),
            },
        )
    }

    /// The board's document as the changes left it, the items they removed taken out of the layout with any row or
    /// column they leave empty; and the names of its state that start again ([`Draft::restarted`]).
    fn done(self) -> (Document, BTreeSet<Id>) {
        let layout = if self.removed.is_empty() {
            self.layout
        } else {
            self.layout
                .and_then(|layout| layout.without_items(&self.removed))
        };
        (
            Document {
                title: self.title,
                items: self.items,
                layout,
                state: self.state,
            },
            self.restarted,
        )
    }

    /// The kind of the item `id`, when the draft has it or stands in for it.
    fn kind_of(&self, id: &Id) -> Option<&'static str> {
        self.items
            .iter()
            .find(|held| held.id == *id)
            .map(|held| held.content.kind())
            .or_else(|| {
                self.stand_ins
                    .iter()
                    .find(|(stand_in, _)| stand_in == id)
                    .map(|(_, kind)| *kind)
            })
    }

    /// How many items the draft has, those it stands in for counted.
    fn count(&self) -> usize {
        self.items.len() + self.stand_ins.len()
    }

    /// Puts an item in place of the item of its id, which keeps its place, or at the end; a board that holds
    /// [`MAX_BOARD_ITEMS`] takes no new item. Answers whether it replaced one.
    fn put(&mut self, item: HeldItem) -> Result<bool, Failure> {
        self.stand_ins.retain(|(stand_in, _)| *stand_in != item.id);
        if let Some(held) = self.items.iter_mut().find(|held| held.id == item.id) {
            *held = item;
            return Ok(true);
        }
        self.room_for(&item.id)?;
        self.names.insert(item.id.clone());
        self.items.push(item);
        Ok(false)
    }

    /// Whether the draft has room for a put of the item `id`: one it has or stands in for takes that one's place,
    /// and a new one needs a board that holds fewer than [`MAX_BOARD_ITEMS`].
    fn room_for(&self, id: &Id) -> Result<(), Failure> {
        if self.count() < MAX_BOARD_ITEMS || self.kind_of(id).is_some() {
            return Ok(());
        }
        Err(Failure::new(
            Code::TooLarge,
            format!(
                "board `{}` holds {MAX_BOARD_ITEMS} items, the most a board holds",
                self.board
            ),
            "remove items it no longer needs, with `canvas item remove` or a `remove` before this change in a patch, \
             or put the rest on a board of their own",
        ))
    }

    /// Whether the board's state, as the draft has it, declares the value that `item` shows, when it is a control, of
    /// the control's type ([`Shows::check`]). Any other item shows none.
    fn shows(&self, item: &HeldItem) -> Result<(), Failure> {
        let HeldContent::Control(control) = &item.content else {
            return Ok(());
        };
        let shows = control.shows();
        shows.check(self.state.get(shows.name).map(StateValue::type_of))
    }

    /// Stands in for the item of a put that had a problem, as the kind it would have been, so that the changes after
    /// it meet the board as if the put had worked: an item of its id the draft has makes room for it.
    fn stand_in(&mut self, id: &Id, kind: &'static str) {
        self.items.retain(|held| held.id != *id);
        self.stand_ins.retain(|(stand_in, _)| stand_in != id);
        self.stand_ins.push((id.clone(), kind));
        self.names.insert(id.clone());
    }

    /// Removes the item `id`, which leaves the layout, with any row or column it leaves empty, when the draft is done
    /// ([`Draft::done`]). Answers whether the draft had it: one it does not have is no failure.
    fn remove(&mut self, id: &Id) -> bool {
        let before = self.count();
        self.items.retain(|held| held.id != *id);
        self.stand_ins.retain(|(stand_in, _)| stand_in != id);
        self.names.remove(id);
        let removed = self.count() < before;
        if removed {
            self.removed.insert(id.clone());
        }
        removed
    }

    /// Gives the item that `set` names its new words, once they are checked ([`ItemSet::check`]): the board must
    /// have the item, and an item given `alt` must be an image.
    fn set(&mut self, set: &ItemSet) -> Result<(), Failure> {
        set.check()?;
        let board = self.board;
        let kind = self.kind_of(&set.item).ok_or_else(|| {
            Failure::new(
                Code::NoSuchItem,
                format!("board `{board}` has no item `{}`", set.item),
                format!(
                    "put it on the board first, before this change in a patch or with `canvas item put`; `canvas \
                     board get {board}` lists the board's items"
                ),
            )
        })?;
        if set.alt.is_some() && kind != "image" {
            return Err(Failure::new(
                Code::BadDocument,
                format!(
                    "`alt` is for an image, and the item `{}` is a {kind}",
                    set.item
                ),
                "leave `alt` out of the `set`, or set it on an image",
            ));
        }
        // An item stood in for has nothing to change.
        let Some(held) = self.items.iter_mut().find(|held| held.id == set.item) else {
            return Ok(());
        };
        if let Some(title) = &set.title {
            held.title.clone_from(title);
        }
        if let Some(caption) = &set.caption {
            held.caption.clone_from(caption);
        }
        if let (Some(alt), HeldContent::Image { alt: words, .. }) = (&set.alt, &mut held.content) {
            words.clone_from(alt);
        }
        Ok(())
    }

    /// Sets the layout, or with none goes back to the default, one column. Its shape is checked ([`Node::check`]),
    /// and every item it names must be on the board.
    fn lay_out(&mut self, layout: Option<Node>) -> Result<(), Failure> {
        if let Some(layout) = &layout {
            layout.check()?;
            if let Some(missing) = layout
                .items()
                .into_iter()
                .find(|id| !self.names.contains(*id))
            {
                let board = self.board;
                return Err(Failure::new(
                    Code::BadLayout,
                    format!(
                        "the layout names the item `{missing}`, which board `{board}` does not have"
                    ),
                    format!(
                        "put that item on the board first, or leave it out of the layout; `canvas board get {board}` \
                         lists the board's items"
                    ),
                ));
            }
        }
        // The new layout names only items the draft has now, among them one a change before it removed and put
        // again, which stays in it.
        self.removed.clear();
        self.layout = layout;
        Ok(())
    }

    /// Sets the title on the board's tab, once it is checked ([`check_label`]).
    fn retitle(&mut self, title: &str) -> Result<(), Failure> {
        check_label("title", title)?;
        title.clone_into(&mut self.title);
        Ok(())
    }

    /// Declares names of the board's state, each with its starting value, or with none declares a name no more, once
    /// the change is checked ([`check_state_change`]): the board's state holds at most [`MAX_STATE_NAMES`] names
    /// after it, their starting values at most
    /// [`MAX_STATE_BYTES`](symbios_canvas_protocol::MAX_STATE_BYTES) of text together. A name the board does not
    /// declare, declared no more, is no failure. A name it declares, declared no more or with a starting value of
    /// another type, starts again ([`Draft::restarted`]); a name a control on the board shows cannot be declared no
    /// more, nor given a starting value of another type than the control shows, while the control is there.
    fn declare(&mut self, names: &BTreeMap<Id, Option<StateValue>>) -> Result<(), Failure> {
        check_state_change(names)?;
        for held in &self.items {
            let HeldContent::Control(control) = &held.content else {
                continue;
            };
            let shows = control.shows();
            match names.get(shows.name) {
                Some(None) if self.state.contains_key(shows.name) => {
                    return Err(shown_by(&held.id, shows, None));
                }
                Some(Some(start)) if start.type_of() != shows.needs => {
                    return Err(shown_by(&held.id, shows, Some(start.type_of())));
                }
                _ => {}
            }
        }
        let added = names
            .iter()
            .filter(|(name, start)| start.is_some() && !self.state.contains_key(*name))
            .count();
        let gone = names
            .iter()
            .filter(|(name, start)| start.is_none() && self.state.contains_key(*name))
            .count();
        let after = self.state.len() + added - gone;
        if after > MAX_STATE_NAMES {
            return Err(Failure::new(
                Code::TooLarge,
                format!(
                    "board `{}` would declare {after} names in its state, past the {MAX_STATE_NAMES} a board's state \
                     holds",
                    self.board
                ),
                "declare names no more with null in a `state` change, before the change that adds names",
            ));
        }
        let declared = self
            .state
            .iter()
            .filter(|(name, _)| !names.contains_key(*name))
            .map(|(_, start)| start)
            .chain(names.values().flatten());
        check_state_len(
            &format!("the starting values of board `{}` would hold", self.board),
            declared,
        )?;
        for (name, start) in names {
            let before = match start {
                Some(start) => self.state.insert(name.clone(), start.clone()),
                None => self.state.remove(name),
            };
            if before.is_some_and(|before| {
                start
                    .as_ref()
                    .is_none_or(|start| start.type_of() != before.type_of())
            }) {
                self.restarted.insert(name.clone());
            }
        }
        Ok(())
    }
}

/// The failure for a `state` change that declares a name no more, when `given` is `None`, or gives it a starting value
/// of the type `given`, while the control `item` shows it as `shows` says.
fn shown_by(item: &Id, shows: Shows<'_>, given: Option<StateType>) -> Failure {
    let Shows { kind, name, needs } = shows;
    let (message, hint) = match given {
        None => (
            format!(
                "the change declares `{name}` no more, and the {kind} control `{item}` shows it"
            ),
            format!(
                "remove the control `{item}`, or put it on another value, before this change; or keep `{name}` \
                 declared"
            ),
        ),
        Some(given) => (
            format!(
                "the change makes `{name}` {}, and the {kind} control `{item}` shows {}",
                given.a_value(),
                needs.a_value()
            ),
            format!(
                "give `{name}` a starting value of the control's type, or remove the control `{item}`, or put it on \
                 another value, before this change"
            ),
        ),
    };
    Failure::new(Code::BadDocument, message, hint)
}

/// The failure for a patch that reached its board without what the socket's thread keeps for each change, as `amiss`
/// says: a bug.
fn not_kept_for(amiss: String) -> Failure {
    Failure::new(
        Code::Internal,
        format!("a patch reached its board {amiss}"),
        "this is a bug in the canvas: report it with the command",
    )
}

/// The failure for a name a `state_set` gives that the board's document does not declare.
fn undeclared(board: &Id, name: &Id) -> Failure {
    Failure::new(
        Code::NoSuchState,
        format!("board `{board}` declares no `{name}` in its state"),
        format!(
            "declare it in the document's `state`, with its starting value, by `canvas board apply` or a patch's \
             `state` change; `canvas state get {board}` lists the names the board declares"
        ),
    )
}

/// The failure for a value of the type `given` that a `state_set` gives the name `name`, of the type `declared`.
fn of_another_type(name: &Id, declared: StateType, given: StateType) -> Failure {
    let wanted = match declared {
        StateType::Number => "a number",
        StateType::Bool => "true or false",
        StateType::Text => "a string",
    };
    Failure::new(
        Code::BadDocument,
        format!(
            "`{name}` is {}, and this value is {}",
            declared.a_value(),
            given.a_value()
        ),
        format!(
            "set `{name}` to {wanted}: a name keeps the type of the starting value its document declares, and a \
             document that declares it with another starting value changes its type"
        ),
    )
}

/// The failure for a board the session does not have, though another session may.
pub fn no_such_board(board: &Id) -> Failure {
    Failure::new(
        Code::NoSuchBoard,
        format!("the session has no board `{board}`"),
        "run `canvas board list` for the session's boards",
    )
}

/// The failure for values of a board's state the disk could not keep.
fn values_not_kept(board: &Id, error: &io::Error) -> Failure {
    Failure::new(
        Code::Io,
        format!("the canvas could not keep the values of board `{board}` on disk: {error}"),
        "the board and its state are as they were before the change; check that the disk has room, and the canvas's \
         log",
    )
}

/// The failure for a revision the disk could not keep.
fn not_kept(board: &Board, error: &io::Error) -> Failure {
    Failure::new(
        Code::Io,
        format!(
            "the canvas could not keep revision {} of board `{}` on disk: {error}",
            board.revision, board.id
        ),
        "the board is as it was before the change; check that the disk has room, and the canvas's log",
    )
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Duration;

    use super::*;
    use crate::control::tests::TestDir;
    use serde_json::json;
    use symbios_canvas_protocol::{
        Content, ImageFormat, Item, MAX_LABEL_BYTES, MAX_STATE_TEXT_BYTES,
    };

    fn id(name: &str) -> Id {
        Id::new(name).unwrap()
    }

    #[test]
    fn a_board_is_made_once_and_a_new_title_is_its_next_revision() {
        let mut boards = Boards::default();

        let made = boards.make(&id("s1"), &id("plan"), "The plan").unwrap();
        let again = boards.make(&id("s1"), &id("plan"), "The plan").unwrap();
        let renamed = boards.make(&id("s1"), &id("plan"), "The plan, v2").unwrap();

        assert_eq!((made.revision, made.created), (1, true));
        assert_eq!(
            (again.revision, again.created),
            (1, false),
            "the same title changes nothing"
        );
        assert_eq!((renamed.revision, renamed.created), (2, false));
        assert_eq!(
            boards.find(&id("s1"), &id("plan")).unwrap().title,
            "The plan, v2"
        );
    }

    #[test]
    fn two_sessions_keep_boards_of_one_id_side_by_side() {
        let mut boards = Boards::default();
        boards.make(&id("s1"), &id("plan"), "The plan").unwrap();
        boards.make(&id("s2"), &id("plan"), "Road layout").unwrap();
        boards.make(&id("s1"), &id("notes"), "Notes").unwrap();

        let removed_by_s2 = boards.remove(&id("s2"), &id("notes")).unwrap();

        assert!(!removed_by_s2.removed, "s2 has no board `notes`");
        let own: Vec<(String, String)> = boards
            .list(Some(&id("s1")))
            .boards
            .into_iter()
            .map(|board| (board.board.to_string(), board.title))
            .collect();
        assert_eq!(
            own,
            [
                ("plan".to_owned(), "The plan".to_owned()),
                ("notes".to_owned(), "Notes".to_owned())
            ]
        );
        let all: Vec<(String, String)> = boards
            .list(None)
            .boards
            .into_iter()
            .map(|board| (board.session.to_string(), board.board.to_string()))
            .collect();
        assert_eq!(
            all,
            [
                ("s1".to_owned(), "plan".to_owned()),
                ("s2".to_owned(), "plan".to_owned()),
                ("s1".to_owned(), "notes".to_owned())
            ]
        );
        assert_eq!((boards.sessions(), boards.count()), (2, 3));
        assert_eq!(
            boards.get(&id("s2"), &id("plan"), None).unwrap().title,
            "Road layout"
        );
    }

    #[test]
    fn a_board_reads_at_its_latest_revision_and_says_which_others_it_lacks() {
        let mut boards = Boards::default();
        boards.make(&id("s1"), &id("plan"), "The plan").unwrap();
        boards.make(&id("s1"), &id("plan"), "The plan, v2").unwrap();

        let latest = boards.get(&id("s1"), &id("plan"), None).unwrap();
        let asked = boards.get(&id("s1"), &id("plan"), Some(2)).unwrap();
        let past = boards.get(&id("s1"), &id("plan"), Some(1)).unwrap_err();
        let future = boards.get(&id("s1"), &id("plan"), Some(3)).unwrap_err();
        let zero = boards.get(&id("s1"), &id("plan"), Some(0)).unwrap_err();
        let missing = boards.get(&id("s1"), &id("plans"), None).unwrap_err();

        assert_eq!(
            (latest.revision, latest.layout, latest.items),
            (2, None, vec![])
        );
        assert_eq!(asked.revision, 2);
        assert_eq!(
            past.code,
            Code::NoSuchRevision,
            "boards in memory only keep no others"
        );
        assert!(
            past.message.contains("no longer has revision 1"),
            "{}",
            past.message
        );
        assert_eq!(future.code, Code::NoSuchRevision);
        assert!(future.message.contains("latest is 2"), "{}", future.message);
        assert_eq!(zero.code, Code::NoSuchRevision);
        assert!(zero.message.contains("start at 1"), "{}", zero.message);
        assert_eq!(missing, no_such_board(&id("plans")));
    }

    fn held(item: &str, text: &str) -> HeldItem {
        HeldItem {
            id: id(item),
            title: None,
            caption: None,
            content: HeldContent::Text {
                hash: crate::store::content_hash(text.as_bytes()),
                size: text.len() as u64,
            },
        }
    }

    #[test]
    fn an_item_is_put_at_the_end_replaced_in_place_and_only_a_change_makes_a_revision() {
        let mut boards = Boards::default();
        boards.make(&id("s1"), &id("plan"), "The plan").unwrap();

        let first = boards
            .put_item(&id("s1"), &id("plan"), held("intro", "a"))
            .unwrap();
        boards
            .put_item(&id("s1"), &id("plan"), held("notes", "b"))
            .unwrap();
        let same = boards
            .put_item(&id("s1"), &id("plan"), held("intro", "a"))
            .unwrap();
        let changed = boards
            .put_item(&id("s1"), &id("plan"), held("intro", "c"))
            .unwrap();

        assert_eq!((first.revision, first.replaced), (2, false));
        assert_eq!((same.revision, same.replaced), (3, true));
        assert_eq!((changed.revision, changed.replaced), (4, true));
        let board = boards.get(&id("s1"), &id("plan"), None).unwrap();
        let order: Vec<&str> = board.items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(
            order,
            ["intro", "notes"],
            "the replaced item keeps its place"
        );
        assert_eq!(board.items[0], held("intro", "c"));
    }

    #[test]
    fn removing_an_item_takes_it_out_of_the_layout_and_one_not_there_changes_nothing() {
        let mut boards = Boards::default();
        boards.make(&id("s1"), &id("plan"), "The plan").unwrap();
        for item in ["before", "after"] {
            boards
                .put_item(&id("s1"), &id("plan"), held(item, item))
                .unwrap();
        }
        boards.boards[0].layout = Some(
            serde_json::from_value(
                serde_json::json!({"row": [{"item": "before"}, {"item": "after"}]}),
            )
            .unwrap(),
        );

        let removed = boards
            .remove_item(&id("s1"), &id("plan"), &id("before"))
            .unwrap();
        let again = boards
            .remove_item(&id("s1"), &id("plan"), &id("before"))
            .unwrap();

        assert_eq!((removed.revision, removed.removed), (4, true));
        assert_eq!((again.revision, again.removed), (4, false));
        let board = boards.get(&id("s1"), &id("plan"), None).unwrap();
        assert_eq!(
            serde_json::to_value(board.layout).unwrap(),
            serde_json::json!({"row": [{"item": "after"}]})
        );
    }

    fn layout(wire: serde_json::Value) -> Node {
        serde_json::from_value(wire).unwrap()
    }

    #[test]
    fn a_layout_is_a_revision_the_same_one_changes_nothing_and_none_is_the_default_again() {
        let mut boards = Boards::default();
        boards.make(&id("s1"), &id("plan"), "The plan").unwrap();
        for item in ["before", "after"] {
            boards
                .put_item(&id("s1"), &id("plan"), held(item, item))
                .unwrap();
        }
        let two_up = layout(serde_json::json!({"row": [{"item": "before"}, {"item": "after"}]}));

        let set = boards
            .set_layout(&id("s1"), &id("plan"), Some(two_up.clone()))
            .unwrap();
        let same = boards
            .set_layout(&id("s1"), &id("plan"), Some(two_up.clone()))
            .unwrap();
        let shown = boards.get(&id("s1"), &id("plan"), None).unwrap();
        let default = boards.set_layout(&id("s1"), &id("plan"), None).unwrap();
        let default_again = boards.set_layout(&id("s1"), &id("plan"), None).unwrap();

        assert_eq!(set.revision, 4);
        assert_eq!(
            same.revision, 4,
            "the layout it has already changes nothing"
        );
        assert_eq!(shown.layout, Some(two_up));
        assert_eq!((default.revision, default_again.revision), (5, 5));
        assert_eq!(boards.find(&id("s1"), &id("plan")).unwrap().layout, None);
    }

    #[test]
    fn a_layout_naming_an_item_the_board_lacks_or_of_a_bad_shape_is_refused_and_changes_nothing() {
        let mut boards = Boards::default();
        boards.make(&id("s1"), &id("plan"), "The plan").unwrap();
        boards
            .put_item(&id("s1"), &id("plan"), held("intro", "a"))
            .unwrap();

        let unknown = boards
            .set_layout(
                &id("s1"),
                &id("plan"),
                Some(layout(
                    serde_json::json!({"column": [{"item": "intro"}, {"item": "figure"}]}),
                )),
            )
            .unwrap_err();
        let empty = boards
            .set_layout(
                &id("s1"),
                &id("plan"),
                Some(layout(
                    serde_json::json!({"column": [{"item": "intro"}, {"row": []}]}),
                )),
            )
            .unwrap_err();
        let elsewhere = boards
            .set_layout(
                &id("s2"),
                &id("plan"),
                Some(layout(serde_json::json!({"item": "intro"}))),
            )
            .unwrap_err();

        assert_eq!(unknown.code, Code::BadLayout);
        assert!(
            unknown.message.contains("`figure`") && unknown.hint.contains("canvas board get plan"),
            "{unknown:?}"
        );
        assert_eq!(empty.code, Code::BadLayout);
        assert_eq!(elsewhere, no_such_board(&id("plan")));
        let board = boards.find(&id("s1"), &id("plan")).unwrap();
        assert_eq!((board.revision, &board.layout), (2, &None));
    }

    #[test]
    fn an_item_reaches_only_a_board_of_the_session_it_comes_from() {
        let mut boards = Boards::default();
        boards.make(&id("s1"), &id("plan"), "The plan").unwrap();

        let put = boards
            .put_item(&id("s2"), &id("plan"), held("intro", "a"))
            .unwrap_err();
        let removed = boards
            .remove_item(&id("s2"), &id("plan"), &id("intro"))
            .unwrap_err();

        assert_eq!(put, no_such_board(&id("plan")));
        assert_eq!(removed, no_such_board(&id("plan")));
        assert_eq!(boards.find(&id("s1"), &id("plan")).unwrap().revision, 1);
    }

    #[test]
    fn a_full_board_takes_no_new_item_but_its_items_can_still_be_replaced() {
        let mut boards = Boards::default();
        boards.make(&id("s1"), &id("plan"), "The plan").unwrap();
        for number in 0..MAX_BOARD_ITEMS {
            boards
                .put_item(&id("s1"), &id("plan"), held(&format!("i{number}"), "a"))
                .unwrap();
        }

        let refused = boards
            .put_item(&id("s1"), &id("plan"), held("one-more", "a"))
            .unwrap_err();
        let replaced = boards
            .put_item(&id("s1"), &id("plan"), held("i0", "b"))
            .unwrap();

        assert_eq!(refused.code, Code::TooLarge);
        assert!(
            refused.message.contains("holds 1000 items"),
            "{}",
            refused.message
        );
        assert!(replaced.replaced);
        assert_eq!(
            boards.find(&id("s1"), &id("plan")).unwrap().items.len(),
            MAX_BOARD_ITEMS
        );
    }

    #[test]
    fn removing_a_board_that_is_not_there_is_no_failure() {
        let mut boards = Boards::default();
        boards.make(&id("s1"), &id("plan"), "The plan").unwrap();

        let removed = boards.remove(&id("s1"), &id("plan")).unwrap();
        let again = boards.remove(&id("s1"), &id("plan")).unwrap();

        assert!(removed.removed);
        assert!(!again.removed);
        assert_eq!((boards.sessions(), boards.count()), (0, 0));
    }

    #[test]
    fn every_revision_is_kept_on_disk_and_the_boards_come_back_at_their_latest_in_their_order() {
        let dir = TestDir::new("boards-disk");
        let path = dir.join("boards");
        let kept = {
            let mut boards = Boards::open(Disk::open(&path, Duration::ZERO).unwrap()).unwrap();
            boards.make(&id("s2"), &id("roads"), "Roads").unwrap();
            boards.make(&id("s1"), &id("plan"), "The plan").unwrap();
            boards
                .put_item(&id("s1"), &id("plan"), held("intro", "a"))
                .unwrap();
            boards
                .put_item(&id("s1"), &id("plan"), held("intro", "b"))
                .unwrap();
            boards
                .set_layout(
                    &id("s1"),
                    &id("plan"),
                    Some(layout(serde_json::json!({"row": [{"item": "intro"}]}))),
                )
                .unwrap();
            boards.make(&id("s1"), &id("gone"), "Gone soon").unwrap();
            boards.remove(&id("s1"), &id("gone")).unwrap();
            boards.all().to_vec()
        };

        let mut boards = Boards::open(Disk::open(&path, Duration::ZERO).unwrap()).unwrap();
        let first = boards.get(&id("s1"), &id("plan"), Some(2)).unwrap();
        let made = boards.make(&id("s1"), &id("notes"), "Notes").unwrap();
        let remade = boards.make(&id("s1"), &id("gone"), "Back").unwrap();

        assert_eq!(
            boards.all()[..2],
            kept[..],
            "every board, at its latest revision, in the order they were made"
        );
        assert_eq!(kept[1].revision, 4);
        assert!(
            kept[1].layout.is_some(),
            "the layout is kept with its revision"
        );
        assert_eq!((first.revision, first.items), (2, vec![held("intro", "a")]));
        assert!(made.created);
        assert_eq!(remade.revision, 1, "a board made again starts anew");
        let order: Vec<&str> = boards.all().iter().map(|board| board.id.as_str()).collect();
        assert_eq!(
            order,
            ["roads", "plan", "notes", "gone"],
            "new boards go after those kept"
        );
    }

    #[test]
    fn a_document_makes_the_board_replaces_what_it_holds_and_the_same_document_changes_nothing() {
        let mut boards = Boards::default();
        let (s1, plan) = (id("s1"), id("plan"));
        let row = || {
            Some(layout(
                serde_json::json!({"row": [{"item": "a"}, {"item": "b"}]}),
            ))
        };

        let made = boards
            .apply(
                &s1,
                &plan,
                document("The plan", vec![held("a", "1"), held("b", "2")], row()),
                false,
            )
            .unwrap();
        let again = boards
            .apply(
                &s1,
                &plan,
                document("The plan", vec![held("a", "1"), held("b", "2")], row()),
                false,
            )
            .unwrap();
        // The items the document does not name go; the order is the document's.
        let changed = boards
            .apply(
                &s1,
                &plan,
                document("The plan", vec![held("c", "3"), held("a", "1")], None),
                false,
            )
            .unwrap();
        let reordered = boards
            .apply(
                &s1,
                &plan,
                document("The plan", vec![held("a", "1"), held("c", "3")], None),
                false,
            )
            .unwrap();
        let retitled = boards
            .apply(
                &s1,
                &plan,
                document("Plan B", vec![held("a", "1"), held("c", "3")], None),
                false,
            )
            .unwrap();

        let answer = |revision, created, changed| BoardApplied {
            board: plan.clone(),
            revision,
            created,
            changed,
        };
        assert_eq!(made, answer(1, true, true));
        assert_eq!(again, answer(1, false, false));
        assert_eq!(changed, answer(2, false, true));
        assert_eq!(reordered, answer(3, false, true));
        assert_eq!(retitled, answer(4, false, true));
        let board = boards.get(&s1, &plan, None).unwrap();
        assert_eq!(
            (board.title.as_str(), board.items, board.layout),
            ("Plan B", vec![held("a", "1"), held("c", "3")], None)
        );
    }

    #[test]
    fn a_document_is_one_revision_on_disk_and_the_board_comes_back_as_it_says() {
        let dir = TestDir::new("boards-apply-disk");
        let path = dir.join("boards");
        let (s1, plan) = (id("s1"), id("plan"));
        let kept = {
            let mut boards = Boards::open(Disk::open(&path, Duration::ZERO).unwrap()).unwrap();
            boards.make(&s1, &plan, "The plan").unwrap();
            boards.put_item(&s1, &plan, held("old", "x")).unwrap();
            boards
                .apply(
                    &s1,
                    &plan,
                    document("The plan", vec![held("a", "1")], None),
                    false,
                )
                .unwrap();
            boards.find(&s1, &plan).unwrap().clone()
        };

        let boards = Boards::open(Disk::open(&path, Duration::ZERO).unwrap()).unwrap();
        let before = boards.get(&s1, &plan, Some(2)).unwrap();

        assert_eq!(boards.find(&s1, &plan), Some(&kept));
        assert_eq!(kept.revision, 3, "the whole document is one revision");
        assert_eq!(before.items, vec![held("old", "x")]);
    }

    #[test]
    fn a_change_the_disk_cannot_keep_is_undone_and_fails() {
        let dir = TestDir::new("boards-full");
        let path = dir.join("boards");
        let mut boards = Boards::open(Disk::open(&path, Duration::ZERO).unwrap()).unwrap();
        boards.make(&id("s1"), &id("plan"), "The plan").unwrap();
        // A file where the board's directory belongs: no revision can be written there.
        let board_dir = path.join("s1").join("plan");
        fs::remove_dir_all(&board_dir).unwrap();
        fs::write(&board_dir, b"in the way").unwrap();

        let put = boards
            .put_item(&id("s1"), &id("plan"), held("intro", "a"))
            .unwrap_err();
        let renamed = boards.make(&id("s1"), &id("plan"), "Renamed").unwrap_err();

        assert_eq!(put.code, Code::Io);
        assert!(
            put.message.contains("revision 2 of board `plan`"),
            "{}",
            put.message
        );
        assert_eq!(renamed.code, Code::Io);
        let board = boards.find(&id("s1"), &id("plan")).unwrap();
        assert_eq!(
            (board.revision, board.title.as_str(), board.items.len()),
            (1, "The plan", 0),
            "the board is as it was"
        );
    }

    /// An image as a board holds it, whose words a `set` can change.
    fn picture(item: &str) -> HeldItem {
        HeldItem {
            id: id(item),
            title: None,
            caption: None,
            content: HeldContent::Image {
                hash: crate::store::content_hash(item.as_bytes()),
                format: ImageFormat::Png,
                size: 1,
                width: 1,
                height: 1,
                alt: None,
            },
        }
    }

    fn set(item: &str) -> ItemSet {
        ItemSet {
            item: id(item),
            title: None,
            caption: None,
            alt: None,
        }
    }

    fn put(item: &str) -> Change {
        Change::Put(Item {
            id: id(item),
            title: None,
            caption: None,
            content: Content::Text { text: "put".into() },
        })
    }

    /// What the socket's thread keeps for each change: a put's item, as `held` makes it.
    fn kept(changes: &[Change]) -> Vec<Result<Option<HeldItem>, Failure>> {
        changes
            .iter()
            .map(|change| {
                Ok(match change {
                    Change::Put(item) => Some(held(item.id.as_str(), "put")),
                    _ => None,
                })
            })
            .collect()
    }

    #[test]
    fn a_patch_makes_its_changes_in_their_order_as_one_revision_and_one_that_changes_nothing_none()
    {
        let mut boards = Boards::default();
        let (s1, plan) = (id("s1"), id("plan"));
        boards
            .apply(
                &s1,
                &plan,
                document("The plan", vec![picture("a"), held("b", "2")], None),
                false,
            )
            .unwrap();
        let changes = [
            Change::Set(ItemSet {
                caption: Some(Some("0.26.3".into())),
                alt: Some(Some("a bridge".into())),
                ..set("a")
            }),
            put("c"),
            Change::Layout(Some(layout(
                json!({"row": [{"item": "a"}, {"item": "c"}, {"item": "b"}]}),
            ))),
            Change::Remove(id("b")),
            Change::Remove(id("gone")),
            Change::Title("Plan B".into()),
        ];
        let caption = [Change::Set(ItemSet {
            caption: Some(Some("0.26.3".into())),
            ..set("a")
        })];
        let taken = [Change::Set(ItemSet {
            caption: Some(None),
            ..set("a")
        })];

        let patched = boards.patch(&s1, &plan, &changes, kept(&changes)).unwrap();
        let board = boards.find(&s1, &plan).unwrap().clone();
        let again = boards.patch(&s1, &plan, &caption, kept(&caption)).unwrap();
        let nothing = boards.patch(&s1, &plan, &[], Vec::new()).unwrap();
        let away = boards.patch(&s1, &plan, &taken, kept(&taken)).unwrap();

        let answer = |revision, changed| BoardPatched {
            board: plan.clone(),
            revision,
            changed,
        };
        assert_eq!(patched, answer(2, true), "six changes are one revision");
        assert_eq!(again, answer(2, false));
        assert_eq!(nothing, answer(2, false));
        assert_eq!(away, answer(3, true));
        let mut a = picture("a");
        a.caption = Some("0.26.3".into());
        if let HeldContent::Image { alt, .. } = &mut a.content {
            *alt = Some("a bridge".into());
        }
        assert_eq!(board.title, "Plan B");
        assert_eq!(board.items, vec![a, held("c", "put")]);
        assert_eq!(
            board.layout,
            Some(layout(json!({"row": [{"item": "a"}, {"item": "c"}]}))),
            "the item removed after the layout left it"
        );
        assert_eq!(boards.find(&s1, &plan).unwrap().items[0].caption, None);
    }

    #[test]
    fn a_patch_with_problems_changes_nothing_and_tells_each_once_at_its_change() {
        let mut boards = Boards::default();
        let (s1, plan) = (id("s1"), id("plan"));
        boards
            .apply(
                &s1,
                &plan,
                document("The plan", vec![picture("a"), held("b", "2")], None),
                false,
            )
            .unwrap();
        let changes = [
            Change::Set(ItemSet {
                caption: Some(Some("x".into())),
                ..set("gone")
            }),
            Change::Set(ItemSet {
                alt: Some(Some("words".into())),
                ..set("b")
            }),
            Change::Set(set("a")),
            put("broken"),
            // Checked as if the put before had worked: no problem of its own.
            Change::Set(ItemSet {
                caption: Some(Some("fine".into())),
                ..set("broken")
            }),
            Change::Layout(Some(layout(
                json!({"row": [{"item": "broken"}, {"item": "missing"}]}),
            ))),
            Change::Title("x".repeat(MAX_LABEL_BYTES + 1)),
            Change::Remove(id("a")),
            Change::Set(ItemSet {
                title: Some(Some("t".into())),
                ..set("a")
            }),
        ];
        let mut kept = kept(&changes);
        kept[3] = Err(Failure::new(
            Code::NoSuchContent,
            "the canvas's store has no content",
            "put it first",
        ));
        let before = boards.find(&s1, &plan).unwrap().clone();

        let failure = boards.patch(&s1, &plan, &changes, kept).unwrap_err();
        let elsewhere = boards.patch(&s1, &id("nope"), &[], Vec::new()).unwrap_err();

        assert_eq!(failure.code, Code::BadDocument);
        assert!(
            failure.message.starts_with("the patch has 7 problems"),
            "{}",
            failure.message
        );
        let found: Vec<(&str, Option<&str>, Code)> = failure
            .problems
            .iter()
            .map(|problem| {
                (
                    problem.at.as_str(),
                    problem.item.as_ref().map(Id::as_str),
                    problem.code,
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                ("changes[0]", Some("gone"), Code::NoSuchItem),
                ("changes[1]", Some("b"), Code::BadDocument),
                ("changes[2]", Some("a"), Code::BadDocument),
                ("changes[3]", Some("broken"), Code::NoSuchContent),
                ("changes[5]", None, Code::BadLayout),
                ("changes[6]", None, Code::TooLarge),
                ("changes[8]", Some("a"), Code::NoSuchItem),
            ]
        );
        assert!(
            failure.problems[4].message.contains("`missing`"),
            "{}",
            failure.problems[4].message
        );
        assert_eq!(boards.find(&s1, &plan), Some(&before), "nothing changed");
        assert_eq!(elsewhere.code, Code::NoSuchBoard);
    }

    #[test]
    fn a_full_board_takes_a_new_item_in_a_patch_once_a_remove_before_it_makes_room() {
        let mut boards = Boards::default();
        let (s1, plan) = (id("s1"), id("plan"));
        let full = (0..MAX_BOARD_ITEMS)
            .map(|n| held(&format!("i{n}"), "x"))
            .collect();
        boards
            .apply(&s1, &plan, document("Full", full, None), false)
            .unwrap();
        let crowded = [put("new")];
        let room = [
            Change::Remove(id("i0")),
            put("new"),
            Change::Set(ItemSet {
                caption: Some(Some("in".into())),
                ..set("new")
            }),
        ];

        let refused = boards
            .patch(&s1, &plan, &crowded, kept(&crowded))
            .unwrap_err();
        let patched = boards.patch(&s1, &plan, &room, kept(&room)).unwrap();

        let found: Vec<(&str, Code)> = refused
            .problems
            .iter()
            .map(|problem| (problem.at.as_str(), problem.code))
            .collect();
        assert_eq!(found, [("changes[0]", Code::TooLarge)]);
        assert_eq!((patched.revision, patched.changed), (2, true));
        let board = boards.find(&s1, &plan).unwrap();
        assert_eq!(board.items.len(), MAX_BOARD_ITEMS);
        assert_eq!(
            board.items[MAX_BOARD_ITEMS - 1].caption.as_deref(),
            Some("in")
        );
    }

    #[test]
    fn a_put_with_a_problem_of_its_own_on_a_full_board_is_told_that_the_board_is_full_as_well() {
        let mut boards = Boards::default();
        let (s1, plan) = (id("s1"), id("plan"));
        let full = (0..MAX_BOARD_ITEMS)
            .map(|n| held(&format!("i{n}"), "x"))
            .collect();
        boards
            .apply(&s1, &plan, document("Full", full, None), false)
            .unwrap();
        let changes = [put("new"), put("i0")];
        let missing = || {
            Err(Failure::new(
                Code::NoSuchContent,
                "the canvas's store has no content",
                "put it first",
            ))
        };

        let refused = boards
            .patch(&s1, &plan, &changes, vec![missing(), missing()])
            .unwrap_err();

        let found: Vec<(&str, Code)> = refused
            .problems
            .iter()
            .map(|problem| (problem.at.as_str(), problem.code))
            .collect();
        assert_eq!(
            found,
            [
                ("changes[0]", Code::NoSuchContent),
                ("changes[0]", Code::TooLarge),
                // An item the board has takes its own place.
                ("changes[1]", Code::NoSuchContent),
            ]
        );
    }

    #[test]
    fn the_items_a_patch_removes_leave_its_layout_together_and_one_put_again_is_in_it_once_a_layout_names_it()
     {
        let mut boards = Boards::default();
        let (s1, plan) = (id("s1"), id("plan"));
        boards
            .apply(
                &s1,
                &plan,
                document(
                    "The plan",
                    vec![
                        held("a", "1"),
                        held("b", "2"),
                        held("c", "3"),
                        held("d", "4"),
                    ],
                    Some(layout(json!({"column": [
                        {"row": [{"item": "a"}, {"item": "b"}]},
                        {"column": [{"item": "c"}, {"item": "d"}]}
                    ]}))),
                ),
                false,
            )
            .unwrap();
        let removes = [
            Change::Remove(id("c")),
            Change::Remove(id("d")),
            Change::Remove(id("a")),
            put("a"),
        ];
        let named_again = [
            Change::Remove(id("b")),
            put("b"),
            Change::Layout(Some(layout(json!({"row": [{"item": "a"}, {"item": "b"}]})))),
        ];
        let after_a_layout = [
            Change::Layout(Some(layout(json!({"row": [{"item": "b"}, {"item": "a"}]})))),
            Change::Remove(id("a")),
        ];
        let mut patched = |changes: &[Change]| {
            boards.patch(&s1, &plan, changes, kept(changes)).unwrap();
            let board = boards.find(&s1, &plan).unwrap();
            let items: Vec<String> = board.items.iter().map(|item| item.id.to_string()).collect();
            (board.layout.clone(), items, board.revision)
        };

        assert_eq!(
            patched(&removes),
            (
                Some(layout(json!({"column": [{"row": [{"item": "b"}]}]}))),
                vec!["b".to_owned(), "a".to_owned()],
                2
            ),
            "the column they emptied goes, and `a`, put again, follows below the layout"
        );
        assert_eq!(
            patched(&named_again),
            (
                Some(layout(json!({"row": [{"item": "a"}, {"item": "b"}]}))),
                vec!["a".to_owned(), "b".to_owned()],
                3
            )
        );
        assert_eq!(
            patched(&after_a_layout),
            (
                Some(layout(json!({"row": [{"item": "b"}]}))),
                vec!["b".to_owned()],
                4
            )
        );
    }

    /// A document of no items that declares `state`, each name with its starting value.
    fn stated(title: &str, state: State) -> Document {
        Document {
            state,
            ..document(title, Vec::new(), None)
        }
    }

    /// The state of `pairs`, each a name with its value.
    fn state_of<const N: usize>(pairs: [(&str, StateValue); N]) -> State {
        pairs
            .into_iter()
            .map(|(name, value)| (id(name), value))
            .collect()
    }

    fn number(value: f64) -> StateValue {
        StateValue::Number(value)
    }

    fn text(value: &str) -> StateValue {
        StateValue::Text(value.to_owned())
    }

    /// Where each problem of `failure` is, with its code.
    fn places(failure: &Failure) -> Vec<(&str, Code)> {
        failure
            .problems
            .iter()
            .map(|problem| (problem.at.as_str(), problem.code))
            .collect()
    }

    #[test]
    fn an_apply_keeps_each_value_its_document_still_declares_of_its_type_and_starts_the_rest() {
        let mut boards = Boards::default();
        let (s1, song) = (id("s1"), id("song"));
        let first = || {
            stated(
                "Song",
                state_of([
                    ("bpm", number(90.0)),
                    ("key", text("Am")),
                    ("looped", StateValue::Bool(true)),
                ]),
            )
        };
        // `bpm` gets a new starting value of its type, `looped` one of another type; `key` goes, `swing` comes.
        let second = || {
            stated(
                "Song",
                state_of([
                    ("bpm", number(100.0)),
                    ("looped", text("twice")),
                    ("swing", number(0.5)),
                ]),
            )
        };
        let values = |boards: &Boards| boards.find(&s1, &song).unwrap().values.clone();

        let made = boards.apply(&s1, &song, first(), false).unwrap();
        let started = values(&boards);
        boards
            .set_state(
                &s1,
                &song,
                &state_of([("bpm", number(120.0)), ("key", text("C"))]),
            )
            .unwrap();
        let again = boards.apply(&s1, &song, first(), false).unwrap();
        let left_alone = values(&boards);
        let changed = boards.apply(&s1, &song, second(), false).unwrap();
        let followed = values(&boards);
        boards
            .set_state(&s1, &song, &state_of([("bpm", number(140.0))]))
            .unwrap();
        let reset = boards.apply(&s1, &song, second(), true).unwrap();
        let started_again = values(&boards);

        assert_eq!((made.revision, made.created), (1, true));
        assert_eq!(
            started,
            first().state,
            "a new board starts from its starting values"
        );
        assert_eq!((again.revision, again.changed), (1, false));
        assert_eq!(
            left_alone,
            state_of([
                ("bpm", number(120.0)),
                ("key", text("C")),
                ("looped", StateValue::Bool(true)),
            ]),
            "the same document leaves the values alone"
        );
        assert_eq!((changed.revision, changed.changed), (2, true));
        assert_eq!(
            followed,
            state_of([
                ("bpm", number(120.0)),
                ("looped", text("twice")),
                ("swing", number(0.5)),
            ])
        );
        assert_eq!(
            (reset.revision, reset.changed),
            (2, false),
            "starting again is no revision"
        );
        assert_eq!(started_again, second().state);
        assert_eq!(
            boards.get(&s1, &song, None).unwrap().state,
            second().state,
            "the board's answer gives its starting values"
        );
    }

    #[test]
    fn a_patch_declares_names_and_takes_them_away_by_the_same_rule_and_other_changes_leave_the_values()
     {
        let mut boards = Boards::default();
        let (s1, song) = (id("s1"), id("song"));
        boards
            .apply(
                &s1,
                &song,
                stated("Song", state_of([("bpm", number(90.0))])),
                false,
            )
            .unwrap();
        boards
            .set_state(&s1, &song, &state_of([("bpm", number(120.0))]))
            .unwrap();
        let declare = |names: Vec<(&str, Option<StateValue>)>| {
            Change::State(
                names
                    .into_iter()
                    .map(|(name, start)| (id(name), start))
                    .collect(),
            )
        };
        let mut patched = |change: Change| {
            let changes = [change];
            let patched = boards.patch(&s1, &song, &changes, kept(&changes)).unwrap();
            let board = boards.find(&s1, &song).unwrap();
            (patched.revision, patched.changed, board.values.clone())
        };

        let added = patched(declare(vec![
            ("bpm", Some(number(100.0))),
            ("key", Some(text("Am"))),
        ]));
        let gone = patched(declare(vec![("bpm", None)]));
        let back = patched(declare(vec![("bpm", Some(number(90.0)))]));
        let nothing = patched(declare(vec![("swing", None)]));
        boards
            .set_state(&s1, &song, &state_of([("bpm", number(150.0))]))
            .unwrap();
        boards.make(&s1, &song, "Song, v2").unwrap();
        boards.put_item(&s1, &song, held("a", "1")).unwrap();
        boards
            .set_layout(&s1, &song, Some(layout(json!({"row": [{"item": "a"}]}))))
            .unwrap();
        boards.remove_item(&s1, &song, &id("a")).unwrap();

        assert_eq!(
            added,
            (
                2,
                true,
                state_of([("bpm", number(120.0)), ("key", text("Am"))])
            )
        );
        assert_eq!(gone, (3, true, state_of([("key", text("Am"))])));
        assert_eq!(
            back,
            (
                4,
                true,
                state_of([("bpm", number(90.0)), ("key", text("Am"))])
            ),
            "a name declared again starts again"
        );
        assert_eq!(
            (nothing.0, nothing.1),
            (4, false),
            "a name the board does not declare, declared no more, changes nothing"
        );
        let board = boards.find(&s1, &song).unwrap();
        assert_eq!(
            (board.revision, &board.values),
            (8, &state_of([("bpm", number(150.0)), ("key", text("Am"))])),
            "a title, an item and a layout leave the values as they are"
        );
    }

    #[test]
    fn a_patch_that_would_declare_more_names_than_a_board_holds_is_refused_at_its_change() {
        let mut boards = Boards::default();
        let (s1, song) = (id("s1"), id("song"));
        let full: State = (0..MAX_STATE_NAMES)
            .map(|n| (id(&format!("n{n}")), number(0.0)))
            .collect();
        boards
            .apply(&s1, &song, stated("Song", full), false)
            .unwrap();
        let one_more = [Change::State(
            [(id("more"), Some(number(1.0)))].into_iter().collect(),
        )];
        let in_place = [Change::State(
            [(id("n0"), None), (id("more"), Some(number(1.0)))]
                .into_iter()
                .collect(),
        )];

        let refused = boards
            .patch(&s1, &song, &one_more, kept(&one_more))
            .unwrap_err();
        let swapped = boards
            .patch(&s1, &song, &in_place, kept(&in_place))
            .unwrap();

        assert_eq!(places(&refused), [("changes[0]", Code::TooLarge)]);
        assert!(
            refused.problems[0]
                .message
                .contains("would declare 1001 names"),
            "{}",
            refused.problems[0].message
        );
        assert_eq!((swapped.revision, swapped.changed), (2, true));
        let board = boards.find(&s1, &song).unwrap();
        assert_eq!(board.state.len(), MAX_STATE_NAMES);
        assert_eq!(board.values.get(&id("more")), Some(&number(1.0)));
    }

    #[test]
    fn values_are_set_together_or_not_at_all_each_of_its_names_type_and_make_no_revision() {
        let mut boards = Boards::default();
        let (s1, song) = (id("s1"), id("song"));
        boards
            .apply(
                &s1,
                &song,
                stated(
                    "Song",
                    state_of([("bpm", number(90.0)), ("key", text("Am"))]),
                ),
                false,
            )
            .unwrap();

        let set = boards
            .set_state(
                &s1,
                &song,
                &state_of([("bpm", number(120.0)), ("key", text("C"))]),
            )
            .unwrap();
        let same = boards
            .set_state(&s1, &song, &state_of([("bpm", number(120.0))]))
            .unwrap();
        let refused = boards
            .set_state(
                &s1,
                &song,
                &state_of([
                    ("bpm", text("fast")),
                    ("key", text("D")),
                    ("tempo", number(1.0)),
                ]),
            )
            .unwrap_err();
        let too_long = boards
            .set_state(
                &s1,
                &song,
                &state_of([("key", text(&"x".repeat(MAX_STATE_TEXT_BYTES + 1)))]),
            )
            .unwrap_err();
        let elsewhere = boards
            .set_state(&id("s2"), &song, &state_of([("bpm", number(1.0))]))
            .unwrap_err();

        let written = |changed| StateWritten {
            board: song.clone(),
            changed,
        };
        assert_eq!(set, written(true));
        assert_eq!(
            same,
            written(false),
            "values set to what they are change nothing"
        );
        assert_eq!(refused.code, Code::BadDocument);
        assert_eq!(
            places(&refused),
            [
                ("values.bpm", Code::BadDocument),
                ("values.tempo", Code::NoSuchState)
            ]
        );
        assert_eq!(
            refused.problems[0].message,
            "`bpm` is a number, and this value is text"
        );
        assert!(
            refused.problems[1].hint.contains("canvas board apply"),
            "{}",
            refused.problems[1].hint
        );
        assert_eq!(places(&too_long), [("values.key", Code::TooLarge)]);
        assert_eq!(elsewhere.code, Code::NoSuchBoard);
        let board = boards.find(&s1, &song).unwrap();
        assert_eq!(
            (board.revision, &board.values),
            (1, &state_of([("bpm", number(120.0)), ("key", text("C"))])),
            "values with problems change nothing, and values make no revision"
        );
    }

    #[test]
    fn state_get_gives_every_value_or_those_asked_for_and_names_each_name_the_board_does_not_declare()
     {
        let mut boards = Boards::default();
        let (s1, song) = (id("s1"), id("song"));
        let declared = state_of([
            ("bpm", number(90.0)),
            ("key", text("Am")),
            ("looped", StateValue::Bool(false)),
        ]);
        boards
            .apply(&s1, &song, stated("Song", declared.clone()), false)
            .unwrap();
        boards.make(&s1, &id("plain"), "Plain").unwrap();

        let every = boards.state(&s1, &song, &[]).unwrap();
        let asked = boards
            .state(&s1, &song, &[id("key"), id("bpm"), id("key")])
            .unwrap();
        let one = boards
            .state(&s1, &song, &[id("bpm"), id("tempo")])
            .unwrap_err();
        let many = boards
            .state(
                &s1,
                &song,
                &[id("tempo"), id("bpm"), id("mode"), id("tempo")],
            )
            .unwrap_err();
        let none = boards.state(&s1, &id("plain"), &[]).unwrap();
        let elsewhere = boards.state(&id("s2"), &song, &[]).unwrap_err();

        assert_eq!(
            every,
            StateRead {
                board: song.clone(),
                state: declared
            }
        );
        assert_eq!(
            asked.state,
            state_of([("bpm", number(90.0)), ("key", text("Am"))])
        );
        assert_eq!(one.code, Code::NoSuchState);
        assert_eq!(one.message, "board `song` declares no `tempo` in its state");
        assert_eq!(
            many.message,
            "board `song` declares none of `tempo`, `mode` in its state"
        );
        assert!(many.hint.contains("canvas state get song"), "{}", many.hint);
        assert!(
            none.state.is_empty(),
            "a board that declares no state has no values"
        );
        assert_eq!(elsewhere.code, Code::NoSuchBoard);
    }

    #[test]
    fn the_values_are_kept_beside_the_revisions_and_come_back_for_the_names_the_latest_revision_declares()
     {
        let dir = TestDir::new("boards-values");
        let path = dir.join("boards");
        let (s1, song) = (id("s1"), id("song"));
        let open = || Boards::open(Disk::open(&path, Duration::ZERO).unwrap()).unwrap();
        let file = path.join("s1").join("song").join("state.json");
        let declared = state_of([("bpm", number(90.0)), ("key", text("Am"))]);
        let at_first = {
            let mut boards = open();
            boards
                .apply(&s1, &song, stated("Song", declared.clone()), false)
                .unwrap();
            let at_first = file.exists();
            boards
                .set_state(&s1, &song, &state_of([("bpm", number(120.0))]))
                .unwrap();
            assert!(file.exists());
            // Values set to what they are, and the same document again, write nothing.
            fs::remove_file(&file).unwrap();
            boards
                .set_state(&s1, &song, &state_of([("bpm", number(120.0))]))
                .unwrap();
            boards
                .apply(&s1, &song, stated("Song", declared.clone()), false)
                .unwrap();
            assert!(!file.exists());
            boards
                .set_state(&s1, &song, &state_of([("key", text("C"))]))
                .unwrap();
            at_first
        };

        let back = open().find(&s1, &song).unwrap().values.clone();
        // Values that a later revision does not declare, or not with their type, give way to its starting values.
        let written = json!({"session": "s1", "board": "song", "values": {"bpm": "fast", "key": "D", "gone": 1}});
        fs::write(&file, written.to_string()).unwrap();
        let followed = open().find(&s1, &song).unwrap().values.clone();
        fs::write(&file, b"{\"values\": ").unwrap();
        let mut boards = open();
        let unread = boards.find(&s1, &song).unwrap().values.clone();
        boards
            .apply(
                &s1,
                &song,
                stated("Song", state_of([("bpm", number(60.0))])),
                false,
            )
            .unwrap();
        let first = boards.get(&s1, &song, Some(1)).unwrap();
        boards
            .set_state(&s1, &song, &state_of([("bpm", number(70.0))]))
            .unwrap();
        boards.remove(&s1, &song).unwrap();
        boards
            .apply(&s1, &song, stated("Song", declared.clone()), false)
            .unwrap();
        // One canvas at a time keeps a data directory.
        drop(boards);
        let remade = open().find(&s1, &song).unwrap().values.clone();

        assert!(
            !at_first,
            "a board at its starting values needs no file for them"
        );
        assert_eq!(back, state_of([("bpm", number(120.0)), ("key", text("C"))]));
        assert_eq!(
            followed,
            state_of([("bpm", number(90.0)), ("key", text("D"))])
        );
        assert_eq!(
            unread, declared,
            "values that do not read give way to the starting values"
        );
        assert_eq!(
            first.state, declared,
            "a revision keeps its starting values"
        );
        assert_eq!(
            remade, declared,
            "a board made again starts anew, its old values gone with it"
        );
    }

    #[test]
    fn values_the_disk_cannot_keep_change_nothing_or_wait_behind_a_kept_revision_for_a_later_frame()
    {
        let dir = TestDir::new("boards-values-full");
        let path = dir.join("boards");
        let (s1, song) = (id("s1"), id("song"));
        let mut boards = Boards::open(Disk::open(&path, Duration::ZERO).unwrap()).unwrap();
        let declared = state_of([("bpm", number(90.0)), ("key", text("Am"))]);
        boards
            .apply(&s1, &song, stated("Song", declared.clone()), false)
            .unwrap();
        // A directory where the values' file belongs: revisions can still be written, and values cannot.
        let file = path.join("s1").join("song").join("state.json");
        fs::create_dir(&file).unwrap();

        let refused = boards
            .set_state(&s1, &song, &state_of([("bpm", number(120.0))]))
            .unwrap_err();
        let unchanged = boards.find(&s1, &song).unwrap().values.clone();
        let applied = boards
            .apply(
                &s1,
                &song,
                stated("Song", state_of([("bpm", number(90.0))])),
                false,
            )
            .unwrap();
        let waiting = boards.has_unsaved();
        fs::remove_dir(&file).unwrap();
        let now = Instant::now();
        boards.save_values(now);
        let too_soon = file.exists();
        boards.save_values(now + RETRY_AFTER);

        assert_eq!(refused.code, Code::Io);
        assert!(
            refused.message.contains("values of board `song`"),
            "{}",
            refused.message
        );
        assert_eq!(unchanged, declared);
        assert_eq!((applied.revision, applied.changed), (2, true));
        assert!(waiting, "the revision is kept, and its values wait");
        assert!(!too_soon, "a disk that failed is not tried again at once");
        assert!(file.is_file() && !boards.has_unsaved());
        // One canvas at a time keeps a data directory.
        drop(boards);
        let back = Boards::open(Disk::open(&path, Duration::ZERO).unwrap()).unwrap();
        assert_eq!(
            back.find(&s1, &song).unwrap().values,
            state_of([("bpm", number(90.0))])
        );
    }

    #[test]
    fn a_name_a_patch_declares_no_more_or_gives_another_type_starts_again_though_a_later_change_declares_it_as_it_was()
     {
        let mut boards = Boards::default();
        let (s1, song) = (id("s1"), id("song"));
        let declared = state_of([("bpm", number(90.0)), ("key", text("Am"))]);
        boards
            .apply(&s1, &song, stated("Song", declared), false)
            .unwrap();
        let set = |boards: &mut Boards| {
            boards
                .set_state(
                    &s1,
                    &song,
                    &state_of([("bpm", number(120.0)), ("key", text("C"))]),
                )
                .unwrap();
        };
        let declare = |name: &str, start: Option<StateValue>| {
            Change::State([(id(name), start)].into_iter().collect())
        };
        let patched = |boards: &mut Boards, changes: &[Change]| {
            let patched = boards.patch(&s1, &song, changes, kept(changes)).unwrap();
            let board = boards.find(&s1, &song).unwrap();
            (patched.revision, patched.changed, board.values.clone())
        };

        set(&mut boards);
        let dropped = patched(
            &mut boards,
            &[declare("bpm", None), declare("bpm", Some(number(90.0)))],
        );
        set(&mut boards);
        let retyped = patched(
            &mut boards,
            &[
                declare("bpm", Some(text("fast"))),
                declare("bpm", Some(number(90.0))),
            ],
        );
        set(&mut boards);
        let moved = patched(
            &mut boards,
            &[declare("bpm", None), declare("bpm", Some(number(100.0)))],
        );

        let started = |bpm| state_of([("bpm", number(bpm)), ("key", text("C"))]);
        assert_eq!(
            dropped,
            (1, false, started(90.0)),
            "the document comes out as it was: the value starts again, and no revision is made"
        );
        assert_eq!(retyped, (1, false, started(90.0)));
        assert_eq!(
            moved,
            (2, true, started(100.0)),
            "a new starting value of the same type, after the name went, starts it again"
        );
    }

    /// The state of `count` names `t00`, `t01` and on, each holding a text of `len` bytes.
    fn texts(count: usize, len: usize) -> State {
        (0..count)
            .map(|n| (id(&format!("t{n:02}")), text(&"w".repeat(len))))
            .collect()
    }

    #[test]
    fn a_boards_starting_values_and_its_values_hold_at_most_a_mebibyte_of_text_each() {
        use symbios_canvas_protocol::MAX_STATE_BYTES;

        let mut boards = Boards::default();
        let (s1, song) = (id("s1"), id("song"));
        let full = MAX_STATE_BYTES / MAX_STATE_TEXT_BYTES;
        // One byte short of the cap in starting values, every name a text but `bpm`.
        let mut declared = texts(full - 1, MAX_STATE_TEXT_BYTES);
        declared.insert(id("last"), text(&"w".repeat(MAX_STATE_TEXT_BYTES - 1)));
        declared.insert(id("bpm"), number(90.0));
        boards
            .apply(&s1, &song, stated("Song", declared.clone()), false)
            .unwrap();
        let declare = |name: &str, start: &str| {
            Change::State([(id(name), Some(text(start)))].into_iter().collect())
        };
        let at_the_cap = [declare("one", "w")];
        let past = [
            Change::Title("Song, v2".into()),
            declare("two", "w"),
            Change::State([(id("two"), None)].into_iter().collect()),
        ];
        let in_place = [
            Change::State([(id("last"), None)].into_iter().collect()),
            declare("two", &"w".repeat(MAX_STATE_TEXT_BYTES - 1)),
        ];

        let patched = boards
            .patch(&s1, &song, &at_the_cap, kept(&at_the_cap))
            .unwrap();
        let refused = boards.patch(&s1, &song, &past, kept(&past)).unwrap_err();
        let swapped = boards
            .patch(&s1, &song, &in_place, kept(&in_place))
            .unwrap();

        assert_eq!((patched.revision, patched.changed), (2, true));
        assert_eq!(places(&refused), [("changes[1]", Code::TooLarge)]);
        assert_eq!(
            refused.problems[0].message,
            format!(
                "the starting values of board `song` would hold {} bytes of text together, past the cap of \
                 {MAX_STATE_BYTES} for a board's state",
                MAX_STATE_BYTES + 1
            )
        );
        assert_eq!(swapped.revision, 3, "a name taken away first makes room");

        // The values: the starting values of a board of short texts, set to the cap and one byte past it.
        let short = texts(full, 0)
            .into_iter()
            .chain([(id("more"), text(""))])
            .collect();
        boards
            .apply(&s1, &id("mix"), stated("Mix", short), false)
            .unwrap();
        let set_full = boards
            .set_state(&s1, &id("mix"), &texts(full, MAX_STATE_TEXT_BYTES))
            .unwrap();
        let set_past = boards
            .set_state(&s1, &id("mix"), &state_of([("more", text("w"))]))
            .unwrap_err();
        // A document that declares one more text keeps the values there, which would pass the cap with its own.
        let mut more = texts(full, 0);
        more.insert(id("more"), text(""));
        more.insert(id("new"), text("w"));
        let kept_past = boards
            .apply(&s1, &id("mix"), stated("Mix", more.clone()), false)
            .unwrap_err();
        let started = boards
            .apply(&s1, &id("mix"), stated("Mix", more), true)
            .unwrap();

        assert!(set_full.changed);
        assert_eq!(set_past.code, Code::BadDocument);
        assert_eq!(places(&set_past), [("values", Code::TooLarge)]);
        assert!(
            set_past.problems[0]
                .message
                .starts_with("the values of board `mix` would hold"),
            "{}",
            set_past.problems[0].message
        );
        assert_eq!(kept_past.code, Code::TooLarge);
        assert!(
            kept_past.hint.contains("--reset-state"),
            "{}",
            kept_past.hint
        );
        assert_eq!((started.revision, started.changed), (2, true));
        let mix = boards.find(&s1, &id("mix")).unwrap();
        assert_eq!(mix.values.get(&id("new")), Some(&text("w")));
        assert_eq!(mix.values.get(&id("t00")), Some(&text("")));
    }

    #[test]
    fn values_the_disk_cannot_write_beside_their_place_change_nothing_and_fail_the_change() {
        let dir = TestDir::new("boards-values-unwritten");
        let path = dir.join("boards");
        let (s1, song) = (id("s1"), id("song"));
        let mut boards = Boards::open(Disk::open(&path, Duration::ZERO).unwrap()).unwrap();
        let declared = state_of([("bpm", number(90.0))]);
        boards
            .apply(&s1, &song, stated("Song", declared.clone()), false)
            .unwrap();
        // A file where the board's directory belongs: nothing can be written there.
        let board_dir = path.join("s1").join("song");
        fs::remove_dir_all(&board_dir).unwrap();
        fs::write(&board_dir, b"in the way").unwrap();

        let refused = boards
            .apply(
                &s1,
                &song,
                stated("Song", state_of([("bpm", text("fast"))])),
                false,
            )
            .unwrap_err();

        assert_eq!(refused.code, Code::Io);
        assert!(
            refused.message.contains("the values of board `song`"),
            "the values are written first: {}",
            refused.message
        );
        let board = boards.find(&s1, &song).unwrap();
        assert_eq!(
            (board.revision, &board.state, &board.values, board.unsaved),
            (1, &declared, &declared, false),
            "the board is as it was"
        );
    }

    /// The names of the files in `dir`.
    fn files_in(dir: &std::path::Path) -> BTreeSet<String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn a_revision_the_disk_cannot_keep_leaves_the_values_on_disk_as_they_were() {
        let dir = TestDir::new("boards-values-revision");
        let path = dir.join("boards");
        let (s1, song) = (id("s1"), id("song"));
        let mut boards = Boards::open(Disk::open(&path, Duration::ZERO).unwrap()).unwrap();
        boards
            .apply(
                &s1,
                &song,
                stated("Song", state_of([("bpm", number(90.0))])),
                false,
            )
            .unwrap();
        boards
            .set_state(&s1, &song, &state_of([("bpm", number(120.0))]))
            .unwrap();
        let board_dir = path.join("s1").join("song");
        let file = board_dir.join("state.json");
        let before = fs::read(&file).unwrap();
        // A directory where revision 2 belongs: the values can be written beside their place, and the revision not.
        fs::create_dir(board_dir.join("2.json")).unwrap();

        let refused = boards
            .apply(
                &s1,
                &song,
                stated("Song", state_of([("bpm", text("fast"))])),
                false,
            )
            .unwrap_err();

        assert_eq!(refused.code, Code::Io);
        assert!(
            refused.message.contains("revision 2 of board `song`"),
            "{}",
            refused.message
        );
        assert_eq!(
            fs::read(&file).unwrap(),
            before,
            "the values file is untouched"
        );
        assert_eq!(
            files_in(&board_dir),
            BTreeSet::from([
                "1.json".to_owned(),
                "2.json".to_owned(),
                "state.json".to_owned()
            ]),
            "the values written beside their place are gone"
        );
        let board = boards.find(&s1, &song).unwrap();
        assert_eq!(
            (board.revision, &board.values),
            (1, &state_of([("bpm", number(120.0))]))
        );
    }

    #[test]
    fn values_that_wait_wake_the_canvas_to_be_tried_again_and_are_written_when_it_ends() {
        use std::sync::mpsc;

        use bevy::prelude::{App, Last};

        let dir = TestDir::new("boards-values-exit");
        let path = dir.join("boards");
        let (s1, song) = (id("s1"), id("song"));
        let mut boards = Boards::open(Disk::open(&path, Duration::ZERO).unwrap()).unwrap();
        boards
            .apply(
                &s1,
                &song,
                stated("Song", state_of([("bpm", number(90.0))])),
                false,
            )
            .unwrap();
        // A directory where the values' file belongs: the values are written beside it, and not moved there.
        let file = path.join("s1").join("song").join("state.json");
        fs::create_dir(&file).unwrap();
        let changed = state_of([("bpm", number(90.0)), ("key", text("Am"))]);
        let applied = boards
            .apply(&s1, &song, stated("Song", changed.clone()), false)
            .unwrap();
        assert_eq!((applied.revision, applied.changed), (2, true));
        assert!(
            boards.has_unsaved(),
            "the revision is kept, and its values wait"
        );
        let (wake, wakes) = mpsc::channel();
        let mut app = App::new();
        app.insert_resource(boards)
            .insert_resource(Waker::Headless(wake))
            .add_systems(Last, keep_values);

        let started = Instant::now();
        app.update();
        let woken = wakes.recv_timeout(Duration::from_secs(10));
        let waited = started.elapsed();
        // Tried again, it fails again, and waits once more; the canvas ends before that.
        app.update();
        fs::remove_dir(&file).unwrap();
        app.world_mut().write_message(AppExit::Success);
        app.update();

        assert!(woken.is_ok(), "an idle canvas is woken for the try");
        assert!(waited >= RETRY_AFTER / 2, "not at once: {waited:?}");
        let boards = app.world().resource::<Boards>();
        assert!(file.is_file() && !boards.has_unsaved());
        drop(app);
        let back = Boards::open(Disk::open(&path, Duration::ZERO).unwrap()).unwrap();
        assert_eq!(back.find(&s1, &song).unwrap().values, changed);
    }

    /// An item that is the control `wire` describes, as the board holds it.
    fn control(item: &str, wire: serde_json::Value) -> HeldItem {
        HeldItem {
            id: id(item),
            title: None,
            caption: None,
            content: serde_json::from_value(wire).unwrap(),
        }
    }

    /// A patch's put of the control `wire` describes, with what the socket's thread keeps for it.
    fn put_control(
        item: &str,
        wire: serde_json::Value,
    ) -> (Change, Result<Option<HeldItem>, Failure>) {
        let put = Change::Put(Item {
            id: id(item),
            title: None,
            caption: None,
            content: serde_json::from_value(wire.clone()).unwrap(),
        });
        (put, Ok(Some(control(item, wire))))
    }

    /// A patch's `state` change of `names`, each with its starting value or with none.
    fn declare<const N: usize>(
        names: [(&str, Option<StateValue>); N],
    ) -> (Change, Result<Option<HeldItem>, Failure>) {
        let names = names
            .into_iter()
            .map(|(name, start)| (id(name), start))
            .collect();
        (Change::State(names), Ok(None))
    }

    #[test]
    fn a_control_put_on_a_board_shows_a_value_its_state_declares_of_its_type() {
        let mut boards = Boards::default();
        let (s1, song) = (id("s1"), id("song"));
        boards
            .apply(
                &s1,
                &song,
                stated(
                    "Song",
                    state_of([("bpm", number(90.0)), ("key", text("Am"))]),
                ),
                false,
            )
            .unwrap();

        let undeclared = boards
            .put_item(
                &s1,
                &song,
                control(
                    "go",
                    json!({"kind": "button", "label": "Go", "value": "presses"}),
                ),
            )
            .unwrap_err();
        let retyped = boards
            .put_item(
                &s1,
                &song,
                control("loop", json!({"kind": "toggle", "value": "key"})),
            )
            .unwrap_err();
        let numbers = boards
            .put_item(
                &s1,
                &song,
                control(
                    "pick",
                    json!({"kind": "choice", "value": "key", "options": [1, 2]}),
                ),
            )
            .unwrap_err();
        let picked = boards
            .put_item(
                &s1,
                &song,
                control(
                    "pick",
                    json!({"kind": "choice", "value": "key", "options": ["Am", "C"]}),
                ),
            )
            .unwrap();

        assert_eq!(undeclared.code, Code::BadDocument);
        assert_eq!(
            places(&undeclared),
            [("item.content.value", Code::NoSuchState)]
        );
        assert_eq!(undeclared.problems[0].item, Some(id("go")));
        assert_eq!(
            places(&retyped),
            [("item.content.value", Code::BadDocument)]
        );
        assert_eq!(
            retyped.problems[0].message,
            "the toggle control shows `key`, which is text, and a toggle control shows true or false"
        );
        assert!(
            numbers.problems[0]
                .message
                .ends_with("this choice shows a number, as its options are"),
            "{}",
            numbers.problems[0].message
        );
        assert_eq!((picked.revision, picked.replaced), (2, false));
        assert_eq!(boards.find(&s1, &song).unwrap().items.len(), 1);
    }

    #[test]
    fn a_patch_may_declare_a_name_and_put_a_control_on_it_and_no_change_takes_away_a_name_a_control_shows()
     {
        let mut boards = Boards::default();
        let (s1, song) = (id("s1"), id("song"));
        boards.make(&s1, &song, "Song").unwrap();
        let tempo = || {
            put_control(
                "tempo",
                json!({"kind": "slider", "value": "bpm", "min": 40, "max": 200}),
            )
        };
        let mut patch = |changes: Vec<(Change, Result<Option<HeldItem>, Failure>)>| {
            let (changes, kept): (Vec<Change>, Vec<_>) = changes.into_iter().unzip();
            boards.patch(&s1, &song, &changes, kept)
        };

        let declared_and_put =
            patch(vec![declare([("bpm", Some(number(90.0)))]), tempo()]).unwrap();
        let taken_away = patch(vec![declare([("bpm", None)])]).unwrap_err();
        let retyped = patch(vec![declare([("bpm", Some(text("fast")))])]).unwrap_err();
        // A put before the change that declares its value is a problem; the same put after it is not.
        let early = patch(vec![
            put_control(
                "go",
                json!({"kind": "button", "label": "Go", "value": "presses"}),
            ),
            declare([("presses", Some(number(0.0)))]),
            put_control(
                "go",
                json!({"kind": "button", "label": "Go", "value": "presses"}),
            ),
        ])
        .unwrap_err();
        let removed_first = patch(vec![
            (Change::Remove(id("tempo")), Ok(None)),
            declare([("bpm", None)]),
        ])
        .unwrap();

        assert_eq!(
            (declared_and_put.revision, declared_and_put.changed),
            (2, true)
        );
        assert_eq!(places(&taken_away), [("changes[0]", Code::BadDocument)]);
        assert_eq!(
            taken_away.problems[0].message,
            "the change declares `bpm` no more, and the slider control `tempo` shows it"
        );
        assert_eq!(places(&retyped), [("changes[0]", Code::BadDocument)]);
        assert_eq!(
            retyped.problems[0].message,
            "the change makes `bpm` text, and the slider control `tempo` shows a number"
        );
        assert_eq!(places(&early), [("changes[0]", Code::NoSuchState)]);
        assert_eq!(early.problems[0].item, Some(id("go")));
        assert_eq!((removed_first.revision, removed_first.changed), (3, true));
        let board = boards.find(&s1, &song).unwrap();
        assert!(board.items.is_empty() && board.state.is_empty());
    }

    #[test]
    fn the_persons_changes_make_no_revision_and_are_written_at_most_four_times_a_second() {
        let dir = TestDir::new("boards-values-person");
        let path = dir.join("boards");
        let (s1, song) = (id("s1"), id("song"));
        let mut boards = Boards::open(Disk::open(&path, Duration::ZERO).unwrap()).unwrap();
        boards
            .apply(
                &s1,
                &song,
                stated("Song", state_of([("bpm", number(90.0))])),
                false,
            )
            .unwrap();
        let file = path.join("s1").join("song").join("state.json");
        let on_disk = || -> Option<State> {
            let written: serde_json::Value =
                serde_json::from_slice(&fs::read(&file).ok()?).unwrap();
            Some(serde_json::from_value(written["values"].clone()).unwrap())
        };
        let bpm = |value: f64| state_of([("bpm", number(value))]);
        let start = Instant::now();
        let at = |millis: u64| start + Duration::from_millis(millis);

        let changed = boards
            .operate(Source::Person, &s1, &song, &bpm(100.0))
            .unwrap();
        let again = boards
            .operate(Source::StandIn, &s1, &song, &bpm(100.0))
            .unwrap();
        let undeclared = boards
            .operate(
                Source::Person,
                &s1,
                &song,
                &state_of([("tempo", number(1.0))]),
            )
            .unwrap_err();
        let before = on_disk();
        boards.save_values(at(0));
        let first = on_disk();
        boards
            .operate(Source::Person, &s1, &song, &bpm(110.0))
            .unwrap();
        boards.save_values(at(100));
        boards
            .operate(Source::Person, &s1, &song, &bpm(120.0))
            .unwrap();
        boards.save_values(at(200));
        let held = (on_disk(), boards.due());
        boards.save_values(at(250));
        let due = (on_disk(), boards.has_unsaved(), boards.due());
        boards
            .operate(Source::Person, &s1, &song, &bpm(130.0))
            .unwrap();
        boards.save_at_exit();

        assert!(changed && !again);
        assert_eq!(places(&undeclared), [("values.tempo", Code::NoSuchState)]);
        let board = boards.find(&s1, &song).unwrap();
        assert_eq!(board.revision, 1, "a change by the person is no revision");
        assert_eq!(
            before, None,
            "a change writes nothing itself, and the starting values need no file"
        );
        assert_eq!(first, Some(bpm(100.0)));
        assert_eq!(held, (Some(bpm(100.0)), Some(at(250))));
        assert_eq!(due, (Some(bpm(120.0)), false, None));
        assert_eq!(
            on_disk(),
            Some(bpm(130.0)),
            "the canvas's end writes the last change"
        );
    }

    #[test]
    fn the_persons_changes_held_back_wake_the_canvas_when_they_are_due() {
        use std::sync::mpsc;

        use bevy::prelude::{App, Last};

        let dir = TestDir::new("boards-values-person-wake");
        let path = dir.join("boards");
        let (s1, song) = (id("s1"), id("song"));
        let mut boards = Boards::open(Disk::open(&path, Duration::ZERO).unwrap()).unwrap();
        boards
            .apply(
                &s1,
                &song,
                stated("Song", state_of([("bpm", number(90.0))])),
                false,
            )
            .unwrap();
        let (wake, wakes) = mpsc::channel();
        let mut app = App::new();
        app.insert_resource(boards)
            .insert_resource(Waker::Headless(wake))
            .add_systems(Last, keep_values);
        let set = |app: &mut App, value: f64| {
            app.world_mut()
                .resource_mut::<Boards>()
                .operate(
                    Source::Person,
                    &s1,
                    &song,
                    &state_of([("bpm", number(value))]),
                )
                .unwrap();
            app.update();
        };

        set(&mut app, 100.0);
        let written = app.world().resource::<Boards>().has_unsaved();
        let started = Instant::now();
        set(&mut app, 110.0);
        let held = app.world().resource::<Boards>().has_unsaved();
        let woken = wakes.recv_timeout(Duration::from_secs(10));
        let waited = started.elapsed();
        app.update();

        assert!(
            !written,
            "the first change is written at the end of its frame"
        );
        assert!(held, "the next, within a quarter of a second, waits");
        assert!(woken.is_ok(), "an idle canvas is woken when it is due");
        assert!(waited >= WRITE_EVERY / 2, "not at once: {waited:?}");
        assert!(!app.world().resource::<Boards>().has_unsaved());
        let file = path.join("s1").join("song").join("state.json");
        let kept: serde_json::Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        assert_eq!(kept["values"], json!({"bpm": 110}));
    }
}
