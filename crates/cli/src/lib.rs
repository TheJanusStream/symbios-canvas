//! `canvas`: the command line with which AI agents show their human partner things on a symbios-canvas, as a
//! library, so that tests and later an MCP server can run its commands as the binary does.
//!
//! Every command prints ONE JSON object on stdout, an [`Output`]; anything meant for a person goes to stderr. The
//! exit code is 0 when the command worked and 1 when it did not. [`run`] runs one command line in the surroundings
//! an [`Env`] gives: the binary hands it its process's, a test its own.
//!
//! - [`client`] sends one call to the running canvas and reads its answer.
//! - [`launch`] starts, stops and restarts the canvas.

pub mod client;
mod commands;
mod content;
mod document;
mod env;
mod kit;
mod known;
pub mod launch;
mod words;

pub use commands::{Output, run, run_os};
pub use env::Env;
