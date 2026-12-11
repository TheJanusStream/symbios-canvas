//! The tabs: one per board, in the order the boards were made, with the tab in front and the marks the person has
//! not yet seen.

use std::borrow::Cow;

use bevy::prelude::Resource;
use symbios_canvas_protocol::Id;

use crate::shown::cut;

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

/// How many characters of a title a tab shows.
const TAB_TITLE_CHARS: usize = 40;

/// How many characters of a title the board in front shows as its heading.
const HEADING_CHARS: usize = 300;

/// A board's title as the board in front shows it, in the window and in a snapshot: without space around it, cut
/// after [`HEADING_CHARS`] characters, and the board's id when the title is blank, as a title is free text.
pub fn heading<'a>(title: &'a str, board: &'a Id) -> Cow<'a, str> {
    let title = title.trim();
    if title.is_empty() {
        Cow::Borrowed(board.as_str())
    } else {
        cut(title, HEADING_CHARS)
    }
}

impl Tab {
    /// Whether the tab is marked: an agent changed its board, or asked the person to look at it, since the person
    /// last looked.
    pub fn is_marked(&self) -> bool {
        self.revision > self.seen || self.called
    }

    /// The title as the board in front shows it ([`heading`]).
    pub fn heading(&self) -> Cow<'_, str> {
        heading(&self.title, &self.board)
    }

    /// The title as the tab shows it: on one line, cut after [`TAB_TITLE_CHARS`] characters, and the board's id
    /// when the title is blank.
    pub fn label(&self) -> String {
        let line = self
            .heading()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        match line.char_indices().nth(TAB_TITLE_CHARS) {
            Some((cut, _)) => format!("{}…", line[..cut].trim_end()),
            None => line,
        }
    }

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

    /// Opens a tab, at the end, for a board the canvas kept from its last run, unmarked: what changed before the
    /// restart is not news, and every tab marked at once would say nothing.
    pub fn restore(&mut self, session: &Id, board: &Id, title: &str, revision: u64) {
        self.put(session, board, title, revision);
        if let Some(index) = self.find(session, board) {
            self.tabs[index].seen = revision;
        }
    }

    /// Closes the board's tab. When it was in front, the tab to its right comes to the front, or else the one to its
    /// left. Whether there was such a tab.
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
    fn a_restored_tab_comes_unmarked_and_a_change_after_it_marks_it() {
        let mut tabs = Tabs::default();
        tabs.restore(&id("s1"), &id("plan"), "The plan", 6);
        tabs.restore(&id("s2"), &id("plan"), "Road layout", 2);

        assert_eq!(
            seen(&tabs),
            (vec![("plan", false), ("plan", false)], Some("plan")),
            "restored, unmarked"
        );
        tabs.put(&id("s2"), &id("plan"), "Road layout", 3);

        assert_eq!(seen(&tabs).0, [("plan", false), ("plan", true)]);
    }

    #[test]
    fn a_tab_shows_a_title_on_one_line_cut_when_long_and_the_id_when_blank() {
        let mut tabs = Tabs::default();
        let long = "A plan with a title that goes on far longer than a tab can hold";
        let endless = "word ".repeat(1_000);
        for (board, title) in [
            ("plan", "The plan"),
            ("blank", " \n "),
            ("lines", "Two\n  lines"),
            ("long", long),
            ("endless", &endless),
        ] {
            tabs.put(&id("s1"), &id(board), title, 1);
        }
        let shown: Vec<(String, String)> = tabs
            .tabs()
            .iter()
            .map(|tab| (tab.label(), tab.heading().into_owned()))
            .collect();
        let pair = |label: &str, heading: &str| (label.to_owned(), heading.to_owned());

        assert_eq!(shown[0], pair("The plan", "The plan"));
        assert_eq!(shown[1], pair("blank", "blank"));
        assert_eq!(shown[2], pair("Two lines", "Two\n  lines"));
        assert_eq!(
            shown[3],
            pair("A plan with a title that goes on far lon…", long)
        );
        assert_eq!(
            shown[4].1.chars().count(),
            HEADING_CHARS + 1,
            "the heading is cut, with its mark"
        );
        assert!(shown[4].1.ends_with('…'));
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
