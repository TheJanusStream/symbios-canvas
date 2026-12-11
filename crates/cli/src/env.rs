//! What a command reads from its surroundings.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A command's surroundings: the environment's variables, where its own program is, and its standard input. The
/// binary takes them from its process; a test makes its own, so that it never has to change the process's
/// environment, nor read its input.
#[derive(Debug, Clone, Default)]
pub struct Env {
    vars: BTreeMap<OsString, OsString>,
    exe: Option<PathBuf>,
    input: Input,
}

/// Where a command's standard input comes from.
#[derive(Debug, Clone, Default)]
enum Input {
    /// None: a command that reads it reads nothing.
    #[default]
    Empty,
    /// The process's own.
    Process,
    /// These bytes, which a test gives.
    Given(Arc<[u8]>),
}

impl Env {
    /// The surroundings of this process.
    pub fn of_process() -> Self {
        Self {
            vars: std::env::vars_os().collect(),
            exe: std::env::current_exe().ok(),
            input: Input::Process,
        }
    }

    /// Surroundings with these variables, and with `exe` as the command line's own program. Its standard input is
    /// empty until [`Env::with_input`] gives it one.
    pub fn new<K, V>(vars: impl IntoIterator<Item = (K, V)>, exe: Option<PathBuf>) -> Self
    where
        K: Into<OsString>,
        V: Into<OsString>,
    {
        Self {
            vars: vars
                .into_iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
            exe,
            input: Input::Empty,
        }
    }

    /// The same surroundings, with `bytes` as the standard input.
    pub fn with_input(mut self, bytes: impl Into<Arc<[u8]>>) -> Self {
        self.input = Input::Given(bytes.into());
        self
    }

    /// One variable, as `std::env::var_os` gives it.
    pub fn var(&self, name: &str) -> Option<OsString> {
        self.vars.get(OsStr::new(name)).cloned()
    }

    /// Every variable, for a process the command starts.
    pub fn vars(&self) -> impl Iterator<Item = (&OsString, &OsString)> {
        self.vars.iter()
    }

    /// Where the command line's own program is, when that could be found out.
    pub fn exe(&self) -> Option<&Path> {
        self.exe.as_deref()
    }

    /// The standard input, up to `most` bytes: reading stops there, so that a reader can tell that there was more
    /// without taking it all in.
    pub fn read_input(&self, most: u64) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        match &self.input {
            Input::Empty => {}
            Input::Process => {
                io::stdin().lock().take(most).read_to_end(&mut bytes)?;
            }
            Input::Given(given) => {
                given.as_ref().take(most).read_to_end(&mut bytes)?;
            }
        }
        Ok(bytes)
    }
}
