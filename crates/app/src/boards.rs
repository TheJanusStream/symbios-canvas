//! The boards: every session's pages, in the order they were made, which is the order of their tabs. A session
//! reaches only its own boards; two sessions can each have a board of one id.
//!
//! A board here is its document at its latest revision: its title, its items and its layout. An item names its
//! content, which the store keeps, by hash. Each revision is kept on disk as it is made ([`Disk`]): the boards come
//! back at their latest revisions when the canvas starts again, and an older revision reads back from there.
//!
//! A change is made to a draft of the board ([`Draft`]): the changes of a patch one after another, or the one change
//! of a put, a remove, a layout or a title, which is a patch of one change. The draft becomes the board's next
//! revision once that is kept on disk: a revision the disk cannot keep changes nothing and fails, so that the window
//! never shows what a restart would lose.

use std::collections::{BTreeSet, HashSet};
use std::io;

use bevy::log::warn;
use bevy::prelude::Resource;
use symbios_canvas_protocol::{
    Board as BoardAnswer, BoardApplied, BoardCreated, BoardList, BoardPatched, BoardRemoved,
    BoardSummary, Change, Code, Failure, HeldContent, HeldItem, Id, ItemRemoved, ItemSet,
    ItemWritten, LayoutWritten, MAX_BOARD_ITEMS, Node, Problem, check_label,
};

use crate::persist::{Disk, Saved};

/// One board: whose it is, and its document at its latest revision.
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
        }
    }
}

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
        }
    }
}

/// Every board, in the order the boards were made, and the disk that keeps their revisions.
#[derive(Resource, Debug, Default)]
pub struct Boards {
    boards: Vec<Board>,
    /// Where each revision is kept; none for boards kept in memory only, as in tests.
    disk: Option<Disk>,
    /// The place in the order of making that the next new board takes.
    next_made: u64,
}

impl Boards {
    /// The boards that `disk` keeps, each at its latest revision that reads, which keep every revision made from now
    /// on there.
    pub fn open(disk: Disk) -> Result<Self, String> {
        let boards: Vec<Board> = disk.load()?.into_iter().map(Board::from).collect();
        let next_made = boards
            .iter()
            .map(|board| board.made.saturating_add(1))
            .max()
            .unwrap_or(0);
        Ok(Self {
            boards,
            disk: Some(disk),
            next_made,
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
            let (revision, _) = self.keep(session, board, draft)?;
            return Ok(BoardCreated {
                board: board.clone(),
                revision,
                created: false,
            });
        }
        self.create(session, board, title, Vec::new(), None)?;
        Ok(BoardCreated {
            board: board.clone(),
            revision: 1,
            created: true,
        })
    }

    /// Makes the session's board `board` what a document says: its title, its items in their order, and its layout,
    /// each checked already ([`crate::items::keep_document`]). A board the session does not have is made at
    /// revision 1; on one it has, the document replaces all three, and the items it does not name go. A document
    /// the board is already makes no revision.
    pub fn apply(
        &mut self,
        session: &Id,
        board: &Id,
        title: &str,
        items: Vec<HeldItem>,
        layout: Option<Node>,
    ) -> Result<BoardApplied, Failure> {
        if self.find(session, board).is_none() {
            self.create(session, board, title, items, layout)?;
            return Ok(BoardApplied {
                board: board.clone(),
                revision: 1,
                created: true,
                changed: true,
            });
        }
        let draft = Draft::new(board, title.to_owned(), items, layout);
        let (revision, changed) = self.keep(session, board, draft)?;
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
                    if let Err(failure) = draft.put(held) {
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
            }
        }
        if !problems.is_empty() {
            return Err(Failure::patch(problems));
        }
        let (revision, changed) = self.keep(session, board, draft)?;
        Ok(BoardPatched {
            board: board.clone(),
            revision,
            changed,
        })
    }

    /// Makes a board the session does not have, at revision 1, with what it holds, and keeps that revision on disk.
    fn create(
        &mut self,
        session: &Id,
        board: &Id,
        title: &str,
        items: Vec<HeldItem>,
        layout: Option<Node>,
    ) -> Result<(), Failure> {
        let made = Board {
            session: session.clone(),
            id: board.clone(),
            made: self.next_made,
            title: title.to_owned(),
            revision: 1,
            layout,
            items,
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
        let replaced = draft.put(item)?;
        let (revision, _) = self.keep(session, board, draft)?;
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
        let (revision, _) = self.keep(session, board, draft)?;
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
        let (revision, _) = self.keep(session, board, draft)?;
        Ok(LayoutWritten {
            board: board.clone(),
            revision,
        })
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

    /// Keeps `draft` of the session's board as its next revision, when it differs from the board. The revision is
    /// kept on disk first, and the board takes it only once it is there, so that a revision the disk cannot keep
    /// changes nothing, and fails. Answers the board's revision now, and whether the draft changed it. A draft that
    /// stands in for an item ([`Draft::stand_in`]) belongs to a patch with problems, and never comes here.
    fn keep(&mut self, session: &Id, board: &Id, draft: Draft<'_>) -> Result<(u64, bool), Failure> {
        let index = self
            .position(session, board)
            .ok_or_else(|| no_such_board(board))?;
        let (title, items, layout) = draft.done();
        let found = &self.boards[index];
        if title == found.title && items == found.items && layout == found.layout {
            return Ok((found.revision, false));
        }
        let next = Board {
            session: found.session.clone(),
            id: found.id.clone(),
            made: found.made,
            title,
            revision: found.revision + 1,
            layout,
            items,
        };
        if let Some(disk) = &self.disk {
            disk.save(&next.saved())
                .map_err(|error| not_kept(&next, &error))?;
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

/// A board's document while changes are made to it, before any is kept ([`Boards::keep`]): the changes of a patch,
/// one after another, or the one change of an `item_put`, an `item_remove`, a `layout_set` or a new title, each
/// meeting the board as those before it left it.
struct Draft<'b> {
    /// The board's id, for what a change's failure says.
    board: &'b Id,
    title: String,
    items: Vec<HeldItem>,
    layout: Option<Node>,
    /// The items whose put in a patch had a problem, each with the kind it would have been: the changes after it are
    /// checked as if it had worked, so that its problem is not told again as theirs.
    stand_ins: Vec<(Id, &'static str)>,
    /// The ids of the items the draft has and of those it stands in for, so that each name a layout gives is looked
    /// up at once, however many items the board holds.
    names: HashSet<Id>,
    /// The items removed since the layout was last set, which leave it together when the draft is done
    /// ([`Draft::done`]), as taking each out on its own would cost a pass over the layout for every one.
    removed: HashSet<Id>,
}

impl<'b> Draft<'b> {
    /// A draft of the board `board` that holds these, to change.
    fn new(board: &'b Id, title: String, items: Vec<HeldItem>, layout: Option<Node>) -> Self {
        let names = items.iter().map(|item| item.id.clone()).collect();
        Self {
            board,
            title,
            items,
            layout,
            stand_ins: Vec::new(),
            names,
            removed: HashSet::new(),
        }
    }

    /// The board as it is, to change.
    fn of(found: &Board, board: &'b Id) -> Self {
        Self::new(
            board,
            found.title.clone(),
            found.items.clone(),
            found.layout.clone(),
        )
    }

    /// The board's title, items and layout as the changes left them, the items they removed taken out of the layout
    /// with any row or column they leave empty.
    fn done(self) -> (String, Vec<HeldItem>, Option<Node>) {
        let layout = if self.removed.is_empty() {
            self.layout
        } else {
            self.layout
                .and_then(|layout| layout.without_items(&self.removed))
        };
        (self.title, self.items, layout)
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

/// The failure for a board the session does not have, though another session may.
pub fn no_such_board(board: &Id) -> Failure {
    Failure::new(
        Code::NoSuchBoard,
        format!("the session has no board `{board}`"),
        "run `canvas board list` for the session's boards",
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
    use symbios_canvas_protocol::{Content, ImageFormat, Item, MAX_LABEL_BYTES};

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
                "The plan",
                vec![held("a", "1"), held("b", "2")],
                row(),
            )
            .unwrap();
        let again = boards
            .apply(
                &s1,
                &plan,
                "The plan",
                vec![held("a", "1"), held("b", "2")],
                row(),
            )
            .unwrap();
        // The items the document does not name go; the order is the document's.
        let changed = boards
            .apply(
                &s1,
                &plan,
                "The plan",
                vec![held("c", "3"), held("a", "1")],
                None,
            )
            .unwrap();
        let reordered = boards
            .apply(
                &s1,
                &plan,
                "The plan",
                vec![held("a", "1"), held("c", "3")],
                None,
            )
            .unwrap();
        let retitled = boards
            .apply(
                &s1,
                &plan,
                "Plan B",
                vec![held("a", "1"), held("c", "3")],
                None,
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
                .apply(&s1, &plan, "The plan", vec![held("a", "1")], None)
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
                "The plan",
                vec![picture("a"), held("b", "2")],
                None,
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
                "The plan",
                vec![picture("a"), held("b", "2")],
                None,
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
        boards.apply(&s1, &plan, "Full", full, None).unwrap();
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
        boards.apply(&s1, &plan, "Full", full, None).unwrap();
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
}
