//! The kit: commands that turn a few arguments into a board document, which the command line applies as `canvas
//! board apply` applies one read from a file (docs/plan.md, "The kit").
//!
//! A kit command only writes. It names the board ([`Kit::board`]), and then writes the document, the JSON a person
//! could write for `board apply` ([`crate::document`] reads it), and says what it adds to the canvas's answer
//! ([`Written`]). The command line checks the session between the two, so that nothing is opened for a call the
//! canvas would refuse, then reads and checks the document as it reads a file's, sends the contents the canvas's
//! store lacks, and applies the board in one call. So a kit command asks nothing new of the canvas, and is tested by
//! the document it writes. A problem with what it was given is said as a problem of that document, at the item
//! written for it.
//!
//! A kit command's module holds the whole of it: what it takes, what `canvas help` says it does, with an example,
//! and what it writes.

pub mod show;

use serde_json::{Map, Value};
use symbios_canvas_protocol::{Failure, Id};

use crate::words::Words;

/// A kit command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kit {
    /// `canvas show`: files on a board, each as the kind its name or its first bytes say ([`show`]).
    Show,
}

impl Kit {
    /// The board the kit command applies, as its words name it, made for the session when it lacks one of that id:
    /// known before anything is written, as it reads no file.
    pub fn board(self, words: &Words) -> Result<Id, Failure> {
        match self {
            Self::Show => show::board(words),
        }
    }

    /// What the kit command writes from its words, or why it writes nothing.
    pub fn write(self, words: &Words) -> Result<Written, Failure> {
        match self {
            Self::Show => show::write(words),
        }
    }
}

/// What a kit command writes: the document its board is to become, and what the agent is told once it has.
#[derive(Debug, Clone, PartialEq)]
pub struct Written {
    /// The document, as `canvas board apply` reads one from a file.
    pub document: Value,
    /// Whether the board's tab comes to the front inside the canvas in the same call, as `--show` asks of `board
    /// apply`.
    pub show: bool,
    /// The fields added to the canvas's answer once the board is applied: what the agent could not tell from that
    /// answer, and needs for its next change, such as the ids the command gave.
    pub adds: Map<String, Value>,
}
