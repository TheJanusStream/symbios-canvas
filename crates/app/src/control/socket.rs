//! The canvas's hold on its socket: a lock that makes it the only canvas there, and the socket, private to its owner.

use std::fs::{self, File, TryLockError};
use std::io;
use std::os::unix::fs::{
    DirBuilderExt as _, FileExt as _, OpenOptionsExt as _, PermissionsExt as _,
};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{process, thread};

use symbios_canvas_protocol::{lock_holder, lock_path};

/// How long a canvas waits for the lock while another canvas holds it and does not answer: one that is stopping
/// takes a moment to let go.
pub const LOCK_WAIT: Duration = Duration::from_secs(10);

/// How often it tries the lock while it waits.
const LOCK_POLL: Duration = Duration::from_millis(50);

/// The canvas's hold on its socket, from [`open`]. Dropping it removes the socket file and then lets go of the
/// lock, in that order, so that a canvas started after it finds the socket gone before it can take the lock.
#[derive(Debug)]
pub struct Hold {
    socket: PathBuf,
    /// Held until the hold drops; dropped after `drop` has run, which lets go of the lock.
    _lock: File,
}

impl Drop for Hold {
    fn drop(&mut self) {
        // INTENTIONAL: best effort. A socket file left behind is cleared by the next canvas, once it holds the lock.
        let _ = fs::remove_file(&self.socket);
    }
}

/// Takes the socket at `path` for this canvas: the lock beside it first, then the socket itself.
///
/// - While a canvas answers on `path`, this one is refused at once.
/// - A lock held by a canvas that does not answer, such as one that is stopping, is waited for, up to `wait`.
/// - Once this canvas holds the lock, a socket file at `path` can only be one that a canvas which ended left
///   behind, and it is removed.
///
/// The socket's directory is made private to its owner when this makes it; one that is there already is left as it
/// is, since it may be shared, like `/tmp`. The socket and the lock are private to their owner either way.
pub fn open(path: &Path, wait: Duration) -> Result<(Hold, UnixListener), String> {
    if let Some(dir) = path.parent() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|error| format!("{}: {error}", dir.display()))?;
    }
    let lock = take_lock(path, wait)?;
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!(
                "clearing the socket a canvas left at {}: {error}",
                path.display()
            ));
        }
    }
    let listener =
        UnixListener::bind(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let hold = Hold {
        socket: path.to_owned(),
        _lock: lock,
    };
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .map_err(|error| format!("{}: {error}", path.display()))?;
    Ok((hold, listener))
}

/// Whether a canvas answers on `path`: whether a connection can be made there.
pub fn answers(path: &Path) -> bool {
    UnixStream::connect(path).is_ok()
}

/// The lock beside `socket`, held, with this canvas's process id written in it: at once when it is free, or once a
/// canvas that holds it and does not answer lets go, within `wait`.
fn take_lock(socket: &Path, wait: Duration) -> Result<File, String> {
    let path = lock_path(socket);
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let deadline = Instant::now() + wait;
    loop {
        match lock.try_lock() {
            Ok(()) => {
                note_holder(&lock).map_err(|error| {
                    format!(
                        "writing this canvas's process id into {}: {error}",
                        path.display()
                    )
                })?;
                return Ok(lock);
            }
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(error)) => {
                return Err(format!("locking {}: {error}", path.display()));
            }
        }
        if answers(socket) {
            return Err(format!(
                "a canvas is already running: it answers on {}",
                socket.display()
            ));
        }
        if Instant::now() >= deadline {
            let (holder, way_out) = match lock_holder(&path) {
                Some(pid) => (
                    format!(" (pid {pid})"),
                    format!("; if it stays so, end it with `kill {pid}`"),
                ),
                None => (String::new(), String::new()),
            };
            return Err(format!(
                "another canvas{holder} holds {} and does not answer on {}: it may be stopping, or hung{way_out}",
                path.display(),
                socket.display()
            ));
        }
        thread::sleep(LOCK_POLL);
    }
}

/// Writes this process's id into the lock it holds, over the number a canvas before it left there.
fn note_holder(lock: &File) -> io::Result<()> {
    lock.set_len(0)?;
    lock.write_all_at(format!("{}\n", process::id()).as_bytes(), 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::tests::TestDir;

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn the_socket_its_lock_and_a_directory_it_made_are_private() {
        let dir = TestDir::new("private");
        let path = dir.join("made").join("c.sock");

        let (_hold, _listener) = open(&path, Duration::ZERO).unwrap();

        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&lock_path(&path)), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert!(answers(&path));
    }

    #[test]
    fn the_lock_names_the_canvas_that_holds_it_over_the_one_before() {
        let dir = TestDir::new("holder");
        let path = dir.join("c.sock");
        // A longer number than any process id, left by a canvas that ended.
        fs::write(lock_path(&path), "123456789012\n").unwrap();

        let (_hold, _listener) = open(&path, Duration::ZERO).unwrap();

        assert_eq!(lock_holder(&lock_path(&path)), Some(process::id()));
        assert_eq!(
            fs::read_to_string(lock_path(&path)).unwrap(),
            format!("{}\n", process::id())
        );
    }

    #[test]
    fn a_second_canvas_is_refused_at_once_while_the_first_answers() {
        let dir = TestDir::new("second");
        let path = dir.join("c.sock");
        let (_hold, _listener) = open(&path, Duration::ZERO).unwrap();

        let started = Instant::now();
        let refused = open(&path, Duration::from_secs(5)).unwrap_err();

        assert!(refused.contains("already running"), "{refused}");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "it waited {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_socket_a_canvas_left_behind_is_cleared() {
        let dir = TestDir::new("stale");
        let path = dir.join("c.sock");
        // What a killed canvas leaves: a socket file nobody listens on, and a lock nobody holds.
        drop(UnixListener::bind(&path).unwrap());
        fs::write(lock_path(&path), b"").unwrap();
        assert!(path.exists() && !answers(&path));

        let (_hold, _listener) = open(&path, Duration::ZERO).unwrap();

        assert!(answers(&path));
    }

    #[test]
    fn a_lock_held_without_an_answer_is_waited_for_and_then_refused() {
        let dir = TestDir::new("held");
        let path = dir.join("c.sock");
        // A canvas that is stopping: it holds the lock, with its number in it, and no longer answers.
        let other = File::create(lock_path(&path)).unwrap();
        other.lock().unwrap();
        fs::write(lock_path(&path), "4242\n").unwrap();

        let started = Instant::now();
        let refused = open(&path, Duration::from_millis(300)).unwrap_err();

        assert!(refused.contains("may be stopping"), "{refused}");
        assert!(
            refused.contains("(pid 4242)") && refused.contains("`kill 4242`"),
            "{refused}"
        );
        assert!(started.elapsed() >= Duration::from_millis(300));
        drop(other);
        assert!(open(&path, Duration::ZERO).is_ok());
    }

    #[test]
    fn a_lock_let_go_while_a_canvas_waits_is_taken() {
        let dir = TestDir::new("let-go");
        let path = dir.join("c.sock");
        let other = File::create(lock_path(&path)).unwrap();
        other.lock().unwrap();
        let letting_go = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            drop(other);
        });

        let opened = open(&path, Duration::from_secs(5));

        letting_go.join().unwrap();
        assert!(opened.is_ok(), "{:?}", opened.err());
    }

    #[test]
    fn dropping_the_hold_removes_the_socket_and_lets_go_of_the_lock() {
        let dir = TestDir::new("drop");
        let path = dir.join("c.sock");
        let (hold, listener) = open(&path, Duration::ZERO).unwrap();

        drop(listener);
        drop(hold);

        assert!(!path.exists());
        let lock = File::open(lock_path(&path)).unwrap();
        assert!(lock.try_lock().is_ok(), "the lock is free");
    }
}
