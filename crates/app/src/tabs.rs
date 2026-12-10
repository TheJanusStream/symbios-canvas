//! The tabs: one per board, in the order the boards were made, with the tab in front and the marks the person has
//! not yet seen.

use bevy::prelude::Resource;
use symbios_canvas_protocol::Id;

/// One board's tab.
#[derive(Debug, Clone, PartialEq)]
pub struct Tab {
    /// The session the board belongs to.
    pub session: Id,
    /// The board's id in its session.
    pub board: Id,
    /// The title on the tab.
    pub title: String,
    /// The board's latest revision.
    pub revision: u64,
    /// The latest revision the person has seen.
    seen: u64,
    /// Whether an agent asked the person to look, with `board show`, since the person last did.
    called: bool,
}

impl Tab {
    /// Whether the tab is marked: an agent changed its board, or asked the person to look at it, since the person
    /// last looked.
    pub fn is_marked(&self) -> bool {
        self.revision > self.seen || self.called
    }

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the boards of canvas #9 open, close and show tabs"
        )
    )]
    fn is(&self, session: &Id, board: &Id) -> bool {
        self.session == *session && self.board == *board
    }
}

/// Every board's tab, in the order the boards were made, and the tab in front.
///
/// The person looks at a tab by picking it, or by being in the window while it is in front: the window has the
/// keyboard focus then. A tab in front of a window the person is not in keeps its mark until they come back.
#[derive(Resource, Debug, Default)]
pub struct Tabs {
    tabs: Vec<Tab>,
    front: Option<usize>,
}

impl Tabs {
    /// The tabs, left to right.
    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    /// Where the tab in front stands; none when there are no tabs.
    pub fn front(&self) -> Option<usize> {
        self.front
    }

    /// The tab in front.
    pub fn front_tab(&self) -> Option<&Tab> {
        self.front.and_then(|front| self.tabs.get(front))
    }

    /// Opens a tab for a board, at the end, or brings the board's tab up to date: its title and its revision. A new
    /// tab comes to the front only when there is no other: an agent's board never pushes aside the one the person is
    /// looking at. `board show` brings a tab to the front ([`Tabs::show`]).
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the boards of canvas #9 open, close and show tabs"
        )
    )]
    pub fn put(&mut self, session: &Id, board: &Id, title: &str, revision: u64) {
        if let Some(index) = self.find(session, board) {
            let tab = &mut self.tabs[index];
            if tab.title != title {
                title.clone_into(&mut tab.title);
            }
            tab.revision = revision;
            return;
        }
        self.tabs.push(Tab {
            session: session.clone(),
            board: board.clone(),
            title: title.to_owned(),
            revision,
            seen: 0,
            called: false,
        });
        self.front.get_or_insert(self.tabs.len() - 1);
    }

    /// Closes the board's tab. When it was in front, the tab to its right comes to the front, or else the one to its
    /// left. Whether there was such a tab.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the boards of canvas #9 open, close and show tabs"
        )
    )]
    pub fn remove(&mut self, session: &Id, board: &Id) -> bool {
        let Some(index) = self.find(session, board) else {
            return false;
        };
        self.tabs.remove(index);
        self.front = match self.front {
            _ if self.tabs.is_empty() => None,
            Some(front) if front > index => Some(front - 1),
            Some(front) if front == index => Some(index.min(self.tabs.len() - 1)),
            front => front,
        };
        true
    }

    /// Brings the board's tab to the front inside the window and marks it, as `board show` asks. The window itself
    /// is never raised over the person's work. Whether there was such a tab.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the boards of canvas #9 open, close and show tabs"
        )
    )]
    pub fn show(&mut self, session: &Id, board: &Id) -> bool {
        let Some(index) = self.find(session, board) else {
            return false;
        };
        self.front = Some(index);
        self.tabs[index].called = true;
        true
    }

    /// The person picked a tab: it comes to the front, and the person has seen it.
    pub fn pick(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.front = Some(index);
            self.look();
        }
    }

    /// The person is looking at the window: the tab in front is seen, as far as its latest revision.
    pub fn look(&mut self) {
        if let Some(tab) = self.front.and_then(|front| self.tabs.get_mut(front)) {
            tab.seen = tab.revision;
            tab.called = false;
        }
    }

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the boards of canvas #9 open, close and show tabs"
        )
    )]
    fn find(&self, session: &Id, board: &Id) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.is(session, board))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(name: &str) -> Id {
        Id::new(name).unwrap()
    }

    /// The tabs as (board, marked) pairs, left to right, and the board in front.
    fn seen(tabs: &Tabs) -> (Vec<(&str, bool)>, Option<&str>) {
        let all = tabs
            .tabs()
            .iter()
            .map(|tab| (tab.board.as_str(), tab.is_marked()))
            .collect();
        (all, tabs.front_tab().map(|tab| tab.board.as_str()))
    }

    #[test]
    fn boards_open_tabs_in_the_order_they_were_made_and_the_first_comes_to_the_front() {
        let mut tabs = Tabs::default();
        assert_eq!(seen(&tabs), (vec![], None));
        tabs.put(&id("s1"), &id("plan"), "The plan", 1);
        tabs.put(&id("s2"), &id("plan"), "Road layout", 1);
        tabs.put(&id("s1"), &id("notes"), "Notes", 1);
        // A new board is marked, and never pushes aside the tab in front.
        assert_eq!(
            seen(&tabs),
            (
                vec![("plan", true), ("plan", true), ("notes", true)],
                Some("plan")
            )
        );
        assert_eq!(tabs.front_tab().unwrap().session, id("s1"));
    }

    #[test]
    fn a_change_marks_a_tab_until_the_person_looks_at_it() {
        let mut tabs = Tabs::default();
        tabs.put(&id("s1"), &id("plan"), "The plan", 1);
        tabs.put(&id("s1"), &id("notes"), "Notes", 1);
        tabs.look();
        assert_eq!(
            seen(&tabs),
            (vec![("plan", false), ("notes", true)], Some("plan"))
        );

        tabs.pick(1);
        assert_eq!(
            seen(&tabs),
            (vec![("plan", false), ("notes", false)], Some("notes"))
        );

        // The board behind changes: its tab is marked, with its new title, and stays where it is.
        tabs.put(&id("s1"), &id("plan"), "The plan, again", 2);
        assert_eq!(
            seen(&tabs),
            (vec![("plan", true), ("notes", false)], Some("notes"))
        );
        assert_eq!(tabs.tabs()[0].title, "The plan, again");
        assert_eq!(tabs.tabs()[0].revision, 2);

        // The board in front changes while the person is away, and is seen when they come back.
        tabs.put(&id("s1"), &id("notes"), "Notes", 2);
        assert_eq!(
            seen(&tabs),
            (vec![("plan", true), ("notes", true)], Some("notes"))
        );
        tabs.look();
        assert_eq!(
            seen(&tabs),
            (vec![("plan", true), ("notes", false)], Some("notes"))
        );
    }

    #[test]
    fn board_show_brings_a_tab_to_the_front_and_marks_it_until_the_person_looks() {
        let mut tabs = Tabs::default();
        tabs.put(&id("s1"), &id("plan"), "The plan", 1);
        tabs.put(&id("s1"), &id("notes"), "Notes", 1);
        tabs.pick(1);
        tabs.pick(0);
        assert_eq!(
            seen(&tabs),
            (vec![("plan", false), ("notes", false)], Some("plan"))
        );

        assert!(tabs.show(&id("s1"), &id("notes")));
        assert_eq!(
            seen(&tabs),
            (vec![("plan", false), ("notes", true)], Some("notes"))
        );
        tabs.look();
        assert_eq!(
            seen(&tabs),
            (vec![("plan", false), ("notes", false)], Some("notes"))
        );

        // Another session's board of the same name is not this one.
        assert!(!tabs.show(&id("s2"), &id("notes")));
    }

    #[test]
    fn closing_the_tab_in_front_brings_its_right_neighbour_or_else_its_left() {
        let mut tabs = Tabs::default();
        for board in ["a", "b", "c"] {
            tabs.put(&id("s1"), &id(board), board, 1);
        }
        tabs.pick(1);
        assert!(tabs.remove(&id("s1"), &id("b")));
        assert_eq!(seen(&tabs).1, Some("c"));
        assert!(tabs.remove(&id("s1"), &id("c")));
        assert_eq!(seen(&tabs).1, Some("a"));

        // Closing a tab left of the one in front keeps that one in front.
        tabs.put(&id("s1"), &id("d"), "d", 1);
        tabs.pick(1);
        assert!(tabs.remove(&id("s1"), &id("a")));
        assert_eq!(seen(&tabs).1, Some("d"));

        assert!(!tabs.remove(&id("s1"), &id("a")));
        assert!(tabs.remove(&id("s1"), &id("d")));
        assert_eq!(seen(&tabs), (vec![], None));
    }
}
