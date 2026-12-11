//! The boards on disk: every revision of every board, so that the boards survive a restart and `board get
//! --revision N` reads an older one back.
//!
//! Each board has a directory, `<session>/<board>/` under the boards' directory, and each of its revisions a file
//! there, `<revision>.json`, which holds the whole board as it was ([`Saved`]): its items describe their contents,
//! which the store keeps, so a revision is small. Ids name the directories, which is why an id leaves no room for a
//! path; the file system must tell case apart, as ids do, or two boards whose ids differ only in case would share a
//! directory. Everything is private to its owner, and a file is written beside its place and moved there, so that a
//! canvas that stops while it writes leaves no half revision under a number.
//!
//! A revision is not synced to the disk on its own, so that making one costs a frame next to nothing: a power cut
//! can take the last seconds of changes with it, but never a content that a kept revision names, as the store syncs
//! each content before a revision names it. Nothing the canvas cannot read is written over or deleted unasked: a
//! board goes on after revisions that do not read rather than over them ([`Disk::load`]), and the directory left by
//! a board of the same id is set aside when a board is made anew ([`Disk::set_aside`]). Only `board remove` deletes
//! a board.
//!
//! One canvas keeps its boards in a directory at a time: it holds the lock beside it ([`Disk::open`]).

use std::fs::{self, File, TryLockError};
use std::io::{self, Write as _};
use std::os::unix::fs::{
    DirBuilderExt as _, FileExt as _, OpenOptionsExt as _, PermissionsExt as _,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};
use std::{process, thread};

use bevy::log::warn;
use serde::{Deserialize, Serialize};
use symbios_canvas_protocol::{HeldItem, Id, Node, lock_holder};

/// How the name of a file that is still being written begins. Any found as the boards load is one that a canvas
/// which stopped while it wrote left behind, and it is removed.
const WRITING: &str = "writing-";

/// How the name of a board's directory that is being removed begins. It is moved there in one step, so that the
/// board is gone at once, and deleted after; what a removal cut short left is deleted as the boards load. No id
/// begins with a dot, so neither this nor [`SET_ASIDE`] is ever read as a board.
const REMOVING: &str = ".removing-";

/// How the name of a board's directory that was set aside begins: one left by a board of the same id, kept for the
/// person to look into, as its revisions did not read.
const SET_ASIDE: &str = ".unread-";

/// The highest revision number the canvas reads. A file numbered past it was not written by a canvas, and is left
/// alone; up to it, a number stays exact as a JSON number in any client.
const LAST_REVISION: u64 = 1 << 53;

/// Tells apart the directories one canvas moves aside.
static MOVED_ASIDE: AtomicU64 = AtomicU64::new(0);

/// How often the lock is tried while another canvas holds it.
const LOCK_POLL: Duration = Duration::from_millis(50);

/// A board as one of its revisions holds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Saved {
    /// The session the board belongs to.
    pub session: Id,
    /// The board's id in its session.
    pub board: Id,
    /// Where the board stands in the order the boards were made, which is the order of their tabs.
    pub made: u64,
    /// The title on its tab.
    pub title: String,
    /// The revision this is.
    pub revision: u64,
    /// Its layout; none for the default, one column.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<Node>,
    /// Its items, in the order they were put.
    pub items: Vec<HeldItem>,
}

/// The boards' directory, and the lock that makes this canvas the only one that keeps boards there.
#[derive(Debug)]
pub struct Disk {
    dir: PathBuf,
    /// Held while the canvas runs.
    _lock: File,
}

impl Disk {
    /// Opens the boards' directory `dir`, private to its owner, and takes the lock beside it, `<dir>.lock`. A lock
    /// that another canvas holds is waited for up to `wait`, as one that is stopping takes a moment to let go; past
    /// that, this canvas is refused with the holder's process id.
    pub fn open(dir: &Path, wait: Duration) -> Result<Self, String> {
        let failed =
            |error: io::Error| format!("the canvas's boards at {}: {error}", dir.display());
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(failed)?;
        if fs::metadata(dir).map_err(failed)?.permissions().mode() & 0o077 != 0 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(failed)?;
        }
        let lock_path = dir.with_extension("lock");
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock_path)
            .map_err(failed)?;
        let started = Instant::now();
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) if started.elapsed() < wait => {
                    thread::sleep(LOCK_POLL)
                }
                Err(TryLockError::WouldBlock) => {
                    let holder = lock_holder(&lock_path)
                        .map_or_else(String::new, |pid| format!(" (pid {pid})"));
                    return Err(format!(
                        "another canvas{holder} keeps its boards in {}, and two canvases cannot share them: stop that \
                         one first, or give this one a data directory of its own with XDG_DATA_HOME",
                        dir.display()
                    ));
                }
                Err(TryLockError::Error(error)) => return Err(failed(error)),
            }
        }
        lock.set_len(0)
            .and_then(|()| lock.write_all_at(format!("{}\n", process::id()).as_bytes(), 0))
            .map_err(failed)?;
        Ok(Self {
            dir: dir.to_owned(),
            _lock: lock,
        })
    }

    /// Every board at the latest revision that reads, in the order they were made. A revision that does not read,
    /// such as one a full disk cut short or one a later build wrote, is passed over for the one before it, and the
    /// log says so. Its number is not used again: the board goes on with a copy of the revision that reads, numbered
    /// after every revision on disk, so that no number ever names two different boards and nothing there is written
    /// over. What removals cut short left is deleted.
    pub fn load(&self) -> Result<Vec<Saved>, String> {
        let failed =
            |error: io::Error| format!("reading the boards at {}: {error}", self.dir.display());
        let mut boards = Vec::new();
        for (session, session_dir) in ids_in(&self.dir).map_err(failed)? {
            finish_removals(&session_dir);
            for (board, board_dir) in ids_in(&session_dir).map_err(failed)? {
                let mut revisions = Vec::new();
                for entry in fs::read_dir(&board_dir).map_err(failed)? {
                    let name = entry.map_err(failed)?.file_name();
                    let name = name.to_string_lossy();
                    if name.starts_with(WRITING) {
                        // INTENTIONAL: best effort; one left again is removed at the next start.
                        let _ = fs::remove_file(board_dir.join(name.as_ref()));
                    } else if let Some(revision) = name
                        .strip_suffix(".json")
                        .and_then(|number| number.parse::<u64>().ok())
                        .filter(|revision| (1..=LAST_REVISION).contains(revision))
                    {
                        revisions.push(revision);
                    }
                }
                revisions.sort_unstable_by(|a, b| b.cmp(a));
                let highest = revisions.first().copied();
                let latest = revisions
                    .into_iter()
                    .find_map(|revision| match self.read(&session, &board, revision) {
                        Ok(saved) => saved,
                        Err(error) => {
                            warn!("board {session}/{board}: revision {revision} does not read, and is passed over: {error}");
                            None
                        }
                    });
                let Some(mut saved) = latest else {
                    warn!("board {session}/{board} has no revision that reads, and is left out");
                    continue;
                };
                if let Some(highest) = highest.filter(|highest| *highest > saved.revision) {
                    let read = saved.revision;
                    saved.revision = highest + 1;
                    self.save(&saved).map_err(|error| {
                        format!(
                            "board {session}/{board}: keeping its revision {read} again as {}, after the revisions \
                             that do not read: {error}",
                            saved.revision
                        )
                    })?;
                    warn!(
                        "board {session}/{board} goes on from revision {read}, kept again as {}; the revisions after \
                         {read} do not read, and stay as they are",
                        saved.revision
                    );
                }
                boards.push(saved);
            }
        }
        boards.sort_by_key(|saved| saved.made);
        Ok(boards)
    }

    /// Writes a board's revision.
    pub fn save(&self, saved: &Saved) -> io::Result<()> {
        let dir = self.board_dir(&saved.session, &saved.board);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        let json = serde_json::to_vec(saved).map_err(io::Error::other)?;
        let writing = dir.join(format!("{WRITING}{}-{}", process::id(), saved.revision));
        let written = write_new(&writing, &json)
            .and_then(|()| fs::rename(&writing, dir.join(format!("{}.json", saved.revision))));
        if written.is_err() {
            // INTENTIONAL: best effort; one left is removed at the next start.
            let _ = fs::remove_file(&writing);
        }
        written
    }

    /// One revision of a board, or `None` when the board has no such revision.
    pub fn read(&self, session: &Id, board: &Id, revision: u64) -> io::Result<Option<Saved>> {
        let path = self
            .board_dir(session, board)
            .join(format!("{revision}.json"));
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let saved: Saved = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if saved.session != *session || saved.board != *board || saved.revision != revision {
            return Err(io::Error::other(format!(
                "{} holds revision {} of {}/{}",
                path.display(),
                saved.revision,
                saved.session,
                saved.board
            )));
        }
        Ok(Some(saved))
    }

    /// Removes a board and every revision of it. Its directory is first moved aside under a name that is no id, in
    /// one step, so that the board is gone whatever happens next, and then deleted; anything left of it is deleted
    /// as the boards next load.
    pub fn remove(&self, session: &Id, board: &Id) -> io::Result<()> {
        let Some(aside) = self.move_aside(session, board, REMOVING)? else {
            return Ok(());
        };
        if let Err(error) = fs::remove_dir_all(&aside) {
            warn!(
                "board {session}/{board} is removed, but {} could not be deleted yet: {error}",
                aside.display()
            );
        }
        // INTENTIONAL: a session directory with other boards in it stays.
        let _ = fs::remove_dir(self.dir.join(session.as_str()));
        Ok(())
    }

    /// Sets aside the directory a board of this id left, such as one whose revisions did not read, so that a board
    /// made anew under the id starts clean and nothing that was there is lost. Where it went, when there was one.
    pub fn set_aside(&self, session: &Id, board: &Id) -> io::Result<Option<PathBuf>> {
        self.move_aside(session, board, SET_ASIDE)
    }

    /// Moves a board's directory, in one step, to a name in its session's directory that begins with `prefix`.
    fn move_aside(&self, session: &Id, board: &Id, prefix: &str) -> io::Result<Option<PathBuf>> {
        let since = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let aside = self.dir.join(session.as_str()).join(format!(
            "{prefix}{board}-{since}-{}",
            MOVED_ASIDE.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::rename(self.board_dir(session, board), &aside) {
            Ok(()) => Ok(Some(aside)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn board_dir(&self, session: &Id, board: &Id) -> PathBuf {
        self.dir.join(session.as_str()).join(board.as_str())
    }
}

/// Deletes what removals cut short left in a session's directory.
fn finish_removals(session_dir: &Path) {
    let Ok(entries) = fs::read_dir(session_dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(REMOVING)
            && let Err(error) = fs::remove_dir_all(entry.path())
        {
            warn!(
                "{} is left of a removed board, and could not be deleted: {error}",
                entry.path().display()
            );
        }
    }
}

/// The directories in `dir` whose names are ids, with their paths. Anything else there is not the canvas's, and
/// is left alone.
fn ids_in(dir: &Path) -> io::Result<Vec<(Id, PathBuf)>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        if let Ok(id) = Id::new(entry.file_name().to_string_lossy().into_owned()) {
            found.push((id, entry.path()));
        }
    }
    Ok(found)
}

/// Writes `bytes` to a new file at `path`, private to its owner.
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?
        .write_all(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::tests::TestDir;
    use symbios_canvas_protocol::HeldContent;

    fn id(name: &str) -> Id {
        Id::new(name).unwrap()
    }

    fn saved(session: &str, board: &str, made: u64, revision: u64) -> Saved {
        Saved {
            session: id(session),
            board: id(board),
            made,
            title: format!("{board}, revision {revision}"),
            revision,
            layout: None,
            items: vec![HeldItem {
                id: id("note"),
                title: None,
                caption: None,
                content: HeldContent::Text {
                    hash: "0123456789abcdef0123456789abcdef".into(),
                    size: 8,
                },
            }],
        }
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn boards_load_at_their_latest_revision_in_the_order_they_were_made_and_older_ones_read_back() {
        let dir = TestDir::new("persist-load");
        let boards = dir.join("boards");
        {
            let disk = Disk::open(&boards, Duration::ZERO).unwrap();
            disk.save(&saved("s2", "plan", 2, 1)).unwrap();
            for revision in 1..=3 {
                disk.save(&saved("s1", "plan", 1, revision)).unwrap();
            }
        }

        let disk = Disk::open(&boards, Duration::ZERO).unwrap();
        let loaded = disk.load().unwrap();

        let seen: Vec<(String, u64)> = loaded
            .iter()
            .map(|saved| (format!("{}/{}", saved.session, saved.board), saved.revision))
            .collect();
        assert_eq!(seen, [("s1/plan".to_owned(), 3), ("s2/plan".to_owned(), 1)]);
        assert_eq!(loaded[0], saved("s1", "plan", 1, 3));
        assert_eq!(
            disk.read(&id("s1"), &id("plan"), 2).unwrap(),
            Some(saved("s1", "plan", 1, 2))
        );
        assert_eq!(disk.read(&id("s1"), &id("plan"), 9).unwrap(), None);
        assert_eq!(mode(&boards), 0o700);
        assert_eq!(mode(&boards.join("s1").join("plan")), 0o700);
        assert_eq!(mode(&boards.join("s1").join("plan").join("3.json")), 0o600);
    }

    #[test]
    fn a_revision_that_does_not_read_is_passed_over_and_its_number_never_used_again() {
        let dir = TestDir::new("persist-broken");
        let boards = dir.join("boards");
        let disk = Disk::open(&boards, Duration::ZERO).unwrap();
        disk.save(&saved("s1", "plan", 1, 1)).unwrap();
        disk.save(&saved("s1", "plan", 1, 2)).unwrap();
        let plan = boards.join("s1").join("plan");
        fs::write(plan.join("2.json"), b"{\"cut sh").unwrap();
        fs::write(plan.join(format!("{WRITING}1-3")), b"half").unwrap();
        fs::write(plan.join("notes.txt"), b"the person's").unwrap();
        // Numbers no canvas writes.
        fs::write(plan.join("0.json"), b"{}").unwrap();
        fs::write(plan.join(format!("{}.json", LAST_REVISION + 1)), b"{}").unwrap();
        fs::create_dir_all(boards.join(".hidden").join("plan")).unwrap();
        fs::write(boards.join("README"), b"").unwrap();
        // A revision whose file says it is another.
        disk.save(&saved("s1", "other", 2, 1)).unwrap();
        fs::copy(
            plan.join("1.json"),
            boards.join("s1").join("other").join("1.json"),
        )
        .unwrap();

        let loaded = disk.load().unwrap();
        let again = disk.load().unwrap();

        let goes_on = Saved {
            revision: 3,
            ..saved("s1", "plan", 1, 1)
        };
        assert_eq!(
            loaded,
            std::slice::from_ref(&goes_on),
            "revision 1 goes on as 3, after the cut revision 2, and the mislabelled board is left out"
        );
        assert_eq!(
            fs::read(plan.join("2.json")).unwrap(),
            b"{\"cut sh",
            "the cut revision stays as it is"
        );
        assert_eq!(
            disk.read(&id("s1"), &id("plan"), 3).unwrap(),
            Some(goes_on.clone())
        );
        assert_eq!(again, [goes_on], "loaded again, nothing more is written");
        assert!(!plan.join(format!("{WRITING}1-3")).exists());
        assert!(plan.join("notes.txt").exists() && plan.join("0.json").exists());
    }

    #[test]
    fn a_removal_cut_short_is_finished_as_the_boards_load_and_a_board_set_aside_is_kept() {
        let dir = TestDir::new("persist-aside");
        let boards = dir.join("boards");
        let disk = Disk::open(&boards, Duration::ZERO).unwrap();
        disk.save(&saved("s1", "plan", 1, 1)).unwrap();
        disk.save(&saved("s1", "notes", 2, 1)).unwrap();
        let cut_short = boards.join("s1").join(format!("{REMOVING}old-1-0"));
        fs::create_dir_all(&cut_short).unwrap();
        fs::write(cut_short.join("1.json"), b"{}").unwrap();

        let aside = disk.set_aside(&id("s1"), &id("notes")).unwrap().unwrap();
        let nothing = disk.set_aside(&id("s1"), &id("missing")).unwrap();
        let loaded = disk.load().unwrap();

        assert_eq!(
            loaded,
            [saved("s1", "plan", 1, 1)],
            "a board set aside is no board"
        );
        assert!(
            aside.join("1.json").exists(),
            "what was set aside is kept whole"
        );
        assert!(
            aside
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(SET_ASIDE)
        );
        assert_eq!(nothing, None);
        assert!(!cut_short.exists(), "the removal cut short is finished");
    }

    #[test]
    fn a_second_canvas_on_the_same_boards_is_refused_with_the_holders_pid() {
        let dir = TestDir::new("persist-lock");
        let boards = dir.join("boards");
        let first = Disk::open(&boards, Duration::ZERO).unwrap();

        let refused = Disk::open(&boards, Duration::from_millis(120)).unwrap_err();
        drop(first);
        let after = Disk::open(&boards, Duration::ZERO);

        assert!(
            refused.contains(&format!("(pid {})", process::id()))
                && refused.contains("XDG_DATA_HOME"),
            "{refused}"
        );
        assert!(after.is_ok());
    }

    #[test]
    fn a_removed_board_goes_with_every_revision() {
        let dir = TestDir::new("persist-remove");
        let boards = dir.join("boards");
        let disk = Disk::open(&boards, Duration::ZERO).unwrap();
        disk.save(&saved("s1", "plan", 1, 1)).unwrap();
        disk.save(&saved("s1", "plan", 1, 2)).unwrap();

        disk.remove(&id("s1"), &id("plan")).unwrap();
        disk.remove(&id("s1"), &id("plan")).unwrap();

        assert_eq!(disk.load().unwrap(), []);
        assert!(!boards.join("s1").exists());
    }
}
