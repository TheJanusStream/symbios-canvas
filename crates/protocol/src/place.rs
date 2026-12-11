//! Places: where the canvas listens, and where the canvas and its command line keep their files. The app and its
//! clients find each other through these, so both take them from here.
//!
//! Each function reads the environment through `env`, which gives one variable as `std::env::var_os` does, so that
//! a test can hand in variables of its own.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use crate::{Code, Failure};

/// The longest path a Unix socket's address holds on Linux: `sun_path`, less its closing NUL.
pub const MAX_SOCKET_PATH_BYTES: usize = 107;

/// Where the canvas listens: the path in `CANVAS_SOCKET`, or `$XDG_RUNTIME_DIR/symbios-canvas/control.sock`.
///
/// An empty variable counts as unset. The path must be absolute, so that a canvas and a client started in different
/// directories find the same socket, and at most [`MAX_SOCKET_PATH_BYTES`] long. A `CANVAS_SOCKET` that breaks
/// either rule is refused with [`Code::BadArguments`]; a runtime directory that is missing or too deep, with
/// [`Code::Io`].
pub fn socket_path(env: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf, Failure> {
    let set = |name: &str| env(name).filter(|value| !value.is_empty());
    let (path, code, hint) = if let Some(path) = set("CANVAS_SOCKET").map(PathBuf::from) {
        if !path.is_absolute() {
            return Err(Failure::new(
                Code::BadArguments,
                format!(
                    "CANVAS_SOCKET is `{}`, which is not an absolute path",
                    path.display()
                ),
                "set CANVAS_SOCKET to an absolute path, or unset it for the socket in the runtime directory",
            ));
        }
        (
            path,
            Code::BadArguments,
            "set CANVAS_SOCKET to a shorter absolute path",
        )
    } else if let Some(runtime) = set("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
    {
        (
            runtime.join("symbios-canvas").join("control.sock"),
            Code::Io,
            "set CANVAS_SOCKET to a shorter absolute path for the socket",
        )
    } else {
        return Err(Failure::new(
            Code::Io,
            "there is no place for the canvas's socket: XDG_RUNTIME_DIR is not set to an absolute path",
            "run in a desktop session, which sets XDG_RUNTIME_DIR, or set CANVAS_SOCKET to an absolute path",
        ));
    };
    let length = path.as_os_str().len();
    if length > MAX_SOCKET_PATH_BYTES {
        return Err(Failure::new(
            code,
            format!(
                "the socket's path, {}, is {length} bytes, past the {MAX_SOCKET_PATH_BYTES} that a Unix socket \
                 allows",
                path.display()
            ),
            hint,
        ));
    }
    Ok(path)
}

/// The lock beside a socket: the socket's path with `.lock` added. The canvas that listens on the socket holds it
/// while it runs, so that one canvas at most listens there, and a client can tell when that canvas has ended.
pub fn lock_path(socket: &Path) -> PathBuf {
    let mut path = socket.as_os_str().to_owned();
    path.push(".lock");
    PathBuf::from(path)
}

/// The process id that the canvas holding the lock at `lock` wrote into it, its first line in decimal, so that a
/// canvas which holds the lock and no longer answers can be named to the person who has to end it.
///
/// `None` when the file is missing or holds no such number, as when the canvas that took the lock has not written
/// it yet. Read it only while the lock is held: a canvas that has ended leaves its number behind.
pub fn lock_holder(lock: &Path) -> Option<u32> {
    fs::read_to_string(lock)
        .ok()?
        .lines()
        .next()?
        .trim()
        .parse()
        .ok()
}

/// The canvas's directory for its state, such as its window's size and its log: `$XDG_STATE_HOME/symbios-canvas`,
/// or `~/.local/state/symbios-canvas` when that is not set to an absolute path. `None` without a home to put it in.
pub fn state_dir(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    xdg_dir(env, "XDG_STATE_HOME", ".local/state")
}

/// The canvas's directory for its data, its boards and the store of what they show: `$XDG_DATA_HOME/symbios-canvas`,
/// or `~/.local/share/symbios-canvas` when that is not set to an absolute path. `None` without a home to put it in.
pub fn data_dir(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    xdg_dir(env, "XDG_DATA_HOME", ".local/share")
}

/// `symbios-canvas` under the directory the XDG variable `var` names, or under `under_home` in the home.
fn xdg_dir(env: impl Fn(&str) -> Option<OsString>, var: &str, under_home: &str) -> Option<PathBuf> {
    let absolute = |name: &str| env(name).map(PathBuf::from).filter(|dir| dir.is_absolute());
    let base = absolute(var).or_else(|| Some(absolute("HOME")?.join(under_home)))?;
    Some(base.join("symbios-canvas"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    #[test]
    fn the_socket_is_in_canvas_socket_or_else_in_the_runtime_directory() {
        assert_eq!(
            socket_path(env(&[
                ("CANVAS_SOCKET", "/t/c.sock"),
                ("XDG_RUNTIME_DIR", "/run/user/1000")
            ])),
            Ok(PathBuf::from("/t/c.sock"))
        );
        for runtime_only in [
            vec![("XDG_RUNTIME_DIR", "/run/user/1000")],
            vec![("CANVAS_SOCKET", ""), ("XDG_RUNTIME_DIR", "/run/user/1000")],
        ] {
            assert_eq!(
                socket_path(env(&runtime_only)),
                Ok(PathBuf::from("/run/user/1000/symbios-canvas/control.sock")),
                "{runtime_only:?}"
            );
        }
    }

    #[test]
    fn a_relative_or_missing_place_is_refused_with_what_to_set() {
        let relative = socket_path(env(&[("CANVAS_SOCKET", "c.sock")])).unwrap_err();
        assert_eq!(relative.code, Code::BadArguments);
        assert!(
            relative.message.contains("`c.sock`"),
            "{}",
            relative.message
        );

        for nowhere in [vec![], vec![("XDG_RUNTIME_DIR", "run")]] {
            let failure = socket_path(env(&nowhere)).unwrap_err();
            assert_eq!(failure.code, Code::Io, "{nowhere:?}");
            assert!(failure.hint.contains("CANVAS_SOCKET"), "{}", failure.hint);
        }
    }

    #[test]
    fn a_path_longer_than_a_socket_holds_is_refused_and_one_at_the_limit_is_not() {
        let at_limit = format!("/{}", "a".repeat(MAX_SOCKET_PATH_BYTES - 1));
        assert_eq!(
            socket_path(env(&[("CANVAS_SOCKET", &at_limit)])),
            Ok(PathBuf::from(&at_limit))
        );
        let past = format!("{at_limit}a");
        let failure = socket_path(env(&[("CANVAS_SOCKET", &past)])).unwrap_err();
        assert_eq!(failure.code, Code::BadArguments);
        assert!(failure.message.contains("108 bytes"), "{}", failure.message);

        let deep = format!("/{}", "r".repeat(100));
        let failure = socket_path(env(&[("XDG_RUNTIME_DIR", &deep)])).unwrap_err();
        assert_eq!(failure.code, Code::Io);
    }

    #[test]
    fn the_usual_runtime_directory_leaves_room() {
        let path = socket_path(env(&[("XDG_RUNTIME_DIR", "/run/user/4294967294")])).unwrap();
        assert!(
            path.as_os_str().len() < MAX_SOCKET_PATH_BYTES / 2,
            "{}",
            path.display()
        );
    }

    #[test]
    fn the_lock_sits_beside_its_socket() {
        assert_eq!(
            lock_path(Path::new("/run/user/1000/symbios-canvas/control.sock")),
            PathBuf::from("/run/user/1000/symbios-canvas/control.sock.lock")
        );
    }

    #[test]
    fn the_lock_names_its_holder_when_it_holds_a_number() {
        let dir = std::env::temp_dir().join(format!("scp-holder-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let lock = dir.join("c.sock.lock");
        let holder = |text: &str| {
            fs::write(&lock, text).unwrap();
            lock_holder(&lock)
        };

        let read = [
            holder("4242\n"),
            holder("4242"),
            holder(""),
            holder("not a pid\n"),
        ];
        fs::remove_file(&lock).unwrap();
        let missing = lock_holder(&lock);
        fs::remove_dir(&dir).unwrap();

        assert_eq!(read, [Some(4242), Some(4242), None, None]);
        assert_eq!(missing, None);
    }

    #[test]
    fn the_state_is_in_the_state_home_or_under_the_home() {
        assert_eq!(
            state_dir(env(&[("XDG_STATE_HOME", "/s"), ("HOME", "/h")])),
            Some(PathBuf::from("/s/symbios-canvas"))
        );
        for state in [
            vec![("HOME", "/h")],
            vec![("XDG_STATE_HOME", "rel"), ("HOME", "/h")],
        ] {
            assert_eq!(
                state_dir(env(&state)),
                Some(PathBuf::from("/h/.local/state/symbios-canvas")),
                "{state:?}"
            );
        }
        assert_eq!(state_dir(env(&[])), None);
        assert_eq!(state_dir(env(&[("HOME", "")])), None);
    }

    #[test]
    fn the_data_is_in_the_data_home_or_under_the_home() {
        assert_eq!(
            data_dir(env(&[("XDG_DATA_HOME", "/d"), ("HOME", "/h")])),
            Some(PathBuf::from("/d/symbios-canvas"))
        );
        assert_eq!(
            data_dir(env(&[("XDG_DATA_HOME", "rel"), ("HOME", "/h")])),
            Some(PathBuf::from("/h/.local/share/symbios-canvas"))
        );
        assert_eq!(data_dir(env(&[("XDG_STATE_HOME", "/s")])), None);
    }
}
