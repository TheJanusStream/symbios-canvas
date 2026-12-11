//! The content store: the canvas's own copy of everything its boards show and every content a client put for them,
//! one file per content, named by its hash ([`content_hash`]), in a directory only its owner can open. A board names
//! its contents by hash, so it survives its sources changing or going away, and a content that many items show is
//! kept once.
//!
//! The socket's threads keep what a put brings ([`Store::put`]), and say which contents the store lacks
//! ([`Store::lacking`]), so that hashing, reading and writing never hold up a frame; the app reads a content back to
//! show it ([`Store::get`]).
//!
//! One canvas uses a store at a time: it holds the lock on its boards ([`crate::persist::Disk::open`]), which are
//! beside the store in the canvas's data directory, before it opens the store.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process;
use std::sync::{Arc, Mutex, PoisonError};

use bevy::log::warn;
use bevy::prelude::Resource;
use symbios_canvas_protocol::{Code, ContentHash, Failure};

/// How many hexadecimal digits of a content's BLAKE3 hash name it: 128 bits.
const HASH_DIGITS: usize = ContentHash::DIGITS;

/// How the name of a file that a put is still writing begins. The canvas removes any it finds as it opens the
/// store: one that a canvas which ended during a put left behind.
const WRITING: &str = "writing-";

/// The name of a content: the first 128 bits of its BLAKE3 hash, as 32 lowercase hexadecimal digits, which the
/// protocol crate computes for the canvas and its clients alike ([`ContentHash::of`]).
pub fn content_hash(bytes: &[u8]) -> String {
    ContentHash::of(bytes).into()
}

/// Whether `name` is a content's name: 32 lowercase hexadecimal digits, and so never a path.
pub fn is_content_hash(name: &str) -> bool {
    name.len() == HASH_DIGITS
        && name
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// The store. A clone shares it: the app holds one, and the socket's threads another.
#[derive(Resource, Clone, Debug)]
pub struct Store(Arc<Shared>);

#[derive(Debug)]
struct Shared {
    dir: PathBuf,
    cap: u64,
    /// How many bytes the store holds. Held while a put writes, so that two puts never both pass the cap, nor
    /// write one content at once.
    held: Mutex<u64>,
}

impl Store {
    /// Opens the store in `dir`, private to its owner, to hold up to `cap` bytes, and counts what it holds. A file
    /// a put left half written is removed.
    pub fn open(dir: &Path, cap: u64) -> Result<Self, String> {
        let failed = |error: io::Error| format!("the content store at {}: {error}", dir.display());
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(failed)?;
        // The canvas's own directory: one that others can open is made private again.
        if fs::metadata(dir).map_err(failed)?.permissions().mode() & 0o077 != 0 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(failed)?;
        }
        let mut held = 0;
        for entry in fs::read_dir(dir).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if is_content_hash(&name) {
                held += entry.metadata().map_err(failed)?.len();
            } else if name.starts_with(WRITING) {
                // INTENTIONAL: best effort; a file left again is removed at the next start.
                let _ = fs::remove_file(entry.path());
            }
        }
        Ok(Self(Arc::new(Shared {
            dir: dir.to_owned(),
            cap,
            held: Mutex::new(held),
        })))
    }

    /// Keeps `bytes`, and answers the hash that names them. A content the store has already is not written again.
    /// The file is written beside its place, made durable, and only then moved there, so that a canvas or a
    /// machine that stops during a put leaves no half file under a hash.
    pub fn put(&self, bytes: &[u8]) -> Result<ContentHash, Failure> {
        let hash = ContentHash::of(bytes);
        let path = self.0.dir.join(hash.as_str());
        let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let mut held = self.0.held.lock().unwrap_or_else(PoisonError::into_inner);
        // A copy that is not these bytes, of another length or spoiled where it lies, is written again; and what is
        // no file is not read, as a pipe would keep the put waiting.
        let before = fs::metadata(&path)
            .ok()
            .filter(fs::Metadata::is_file)
            .map(|kept| kept.len());
        if before == Some(size) && fs::read(&path).is_ok_and(|kept| kept == bytes) {
            return Ok(hash);
        }
        let others = held.saturating_sub(before.unwrap_or(0));
        if others.saturating_add(size) > self.0.cap {
            return Err(Failure::new(
                Code::StoreFull,
                format!(
                    "the canvas's store holds {} of its {} bytes, and this content needs {size} more",
                    *held, self.0.cap
                ),
                "the store keeps every content its boards have shown and every content a client put, until the \
                 person clears it while the canvas is stopped; keep less, such as an image scaled down",
            ));
        }
        let writing = self
            .0
            .dir
            .join(format!("{WRITING}{}-{hash}", process::id()));
        let written = write_whole(&writing, bytes).and_then(|()| fs::rename(&writing, &path));
        if let Err(error) = written {
            // INTENTIONAL: best effort; a file left is removed at the next start.
            let _ = fs::remove_file(&writing);
            return Err(Failure::new(
                Code::Io,
                format!(
                    "the canvas could not keep the content in its store as {}: {error}",
                    path.display()
                ),
                "check that the disk has room; the canvas's log may say more",
            ));
        }
        // In its place now, and counted, whatever follows.
        *held = others + size;
        // The move lasts through a power cut once the directory is on the disk too. A directory that cannot be
        // synced leaves the content kept for this run, which is said in the log rather than failing the put.
        if let Err(error) = File::open(&self.0.dir).and_then(|dir| dir.sync_all()) {
            warn!(
                "the store's directory {} could not be synced after a put: {error}",
                self.0.dir.display()
            );
        }
        Ok(hash)
    }

    /// The content named `hash`, checked against its hash, so that a copy the disk spoiled is never shown as it. What
    /// is no file under its name, such as a directory, is not found.
    pub fn get(&self, hash: &str) -> io::Result<Vec<u8>> {
        if !is_content_hash(hash) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("`{hash}` is not a content's name"),
            ));
        }
        let mut bytes = Vec::new();
        open_kept(&self.0.dir.join(hash))?.read_to_end(&mut bytes)?;
        if content_hash(&bytes) != hash {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the store's copy of {hash} does not match its name"),
            ));
        }
        Ok(bytes)
    }

    /// Whether the store holds the content named `hash`: a copy whose bytes match their name, read a piece at a time.
    /// A copy the disk spoiled counts as lacking, so that a client sends the content again, and the put mends it.
    pub fn has(&self, hash: &ContentHash) -> bool {
        open_kept(&self.0.dir.join(hash.as_str()))
            .and_then(ContentHash::of_reader)
            .is_ok_and(|read| read == *hash)
    }

    /// Which of `hashes` the store lacks ([`Store::has`]), each once, in the order they come. A list that names a
    /// content many times reads it once.
    pub fn lacking(&self, hashes: &[ContentHash]) -> Vec<ContentHash> {
        let mut asked = HashSet::new();
        hashes
            .iter()
            .filter(|hash| asked.insert(*hash))
            .filter(|hash| !self.has(hash))
            .cloned()
            .collect()
    }

    /// The directory the store keeps its files in.
    #[cfg(test)]
    pub fn dir(&self) -> &Path {
        &self.0.dir
    }

    /// How many bytes the store holds.
    #[cfg(test)]
    pub fn held(&self) -> u64 {
        *self.0.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The store's file at `path`, opened to read, when it is a file: anything else under a content's name, such as a
/// directory, or a pipe that would keep its reader waiting, is no content the store holds, and is not found.
fn open_kept(path: &Path) -> io::Result<File> {
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} is not a file", path.display()),
        ));
    }
    File::open(path)
}

/// Writes `bytes` to a new file at `path`, private to its owner, and makes sure they are on the disk.
fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::tests::TestDir;
    use symbios_canvas_protocol::MAX_STORE_BYTES;

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn a_content_is_named_by_128_bits_of_its_hash() {
        let hash = content_hash(b"the plan");

        assert_eq!(hash.len(), 32);
        assert!(is_content_hash(&hash));
        assert_eq!(hash, content_hash(b"the plan"));
        assert_ne!(hash, content_hash(b"the plan."));
        for not_a_hash in ["", "../../etc/passwd", &hash.to_uppercase(), &hash[1..]] {
            assert!(!is_content_hash(not_a_hash), "{not_a_hash}");
        }
    }

    #[test]
    fn a_content_is_kept_once_under_its_hash_privately_and_read_back() {
        let dir = TestDir::new("store-put");
        let store = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();

        let hash = store.put(b"the plan").unwrap();
        let again = store.clone().put(b"the plan").unwrap();

        assert_eq!(hash.as_str(), content_hash(b"the plan"));
        assert_eq!(again, hash);
        assert_eq!(store.get(hash.as_str()).unwrap(), b"the plan");
        assert_eq!(store.held(), 8);
        assert_eq!(fs::read_dir(store.dir()).unwrap().count(), 1);
        assert_eq!(mode(store.dir()), 0o700);
        assert_eq!(mode(&store.dir().join(hash.as_str())), 0o600);
    }

    #[test]
    fn a_put_past_the_cap_is_refused_and_the_count_survives_a_reopen() {
        let dir = TestDir::new("store-cap");
        let store = Store::open(&dir.join("store"), 10).unwrap();
        store.put(b"123456").unwrap();

        let refused = store.put(b"7890ab").unwrap_err();
        let reopened = Store::open(&dir.join("store"), 10).unwrap();

        assert_eq!(refused.code, Code::StoreFull);
        assert!(
            refused.message.contains("holds 6 of its 10"),
            "{}",
            refused.message
        );
        assert_eq!(reopened.held(), 6);
    }

    #[test]
    fn a_half_written_file_is_cleared_and_a_spoiled_copy_is_never_read_as_good() {
        let dir = TestDir::new("store-spoiled");
        let store = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();
        let hash = store.put(b"the plan").unwrap();
        let hash = hash.as_str();
        fs::write(store.dir().join(format!("{WRITING}1-x")), b"half").unwrap();
        fs::write(store.dir().join(hash), b"the plan, spoiled").unwrap();
        fs::set_permissions(store.dir(), fs::Permissions::from_mode(0o755)).unwrap();

        let reopened = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();

        assert_eq!(mode(reopened.dir()), 0o700, "made private again");
        assert_eq!(
            fs::read_dir(reopened.dir()).unwrap().count(),
            1,
            "the half file is gone"
        );
        assert_eq!(
            reopened.get(hash).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            reopened.get("../../etc/passwd").unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        // A put of the content mends the spoiled copy, and the count follows.
        assert_eq!(reopened.put(b"the plan").unwrap().as_str(), hash);
        assert_eq!(reopened.get(hash).unwrap(), b"the plan");
        assert_eq!(reopened.held(), 8);
    }

    #[test]
    fn a_copy_spoiled_where_it_lies_at_its_length_is_mended_by_a_put() {
        let dir = TestDir::new("store-rot");
        let store = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();
        let hash = store.put(b"the plan").unwrap();
        fs::write(store.dir().join(hash.as_str()), b"the plaN").unwrap();

        let spoiled = store.get(hash.as_str()).unwrap_err().kind();
        let lacked = store.has(&hash);
        let again = store.put(b"the plan").unwrap();

        assert_eq!(spoiled, io::ErrorKind::InvalidData);
        assert!(!lacked, "a spoiled copy counts as lacking");
        assert_eq!(again, hash);
        assert_eq!(store.get(hash.as_str()).unwrap(), b"the plan");
        assert!(store.has(&hash), "the put mended it");
        assert_eq!(store.held(), 8, "counted once");
    }

    #[test]
    fn the_store_says_which_contents_it_lacks_each_once_in_the_order_asked() {
        let dir = TestDir::new("store-lacking");
        let store = Store::open(&dir.join("store"), MAX_STORE_BYTES).unwrap();
        let held = store.put(b"the plan").unwrap();
        let (one, two) = (ContentHash::of(b"one"), ContentHash::of(b"two"));
        // A directory under a content's name is no copy of it.
        fs::create_dir(store.dir().join(two.as_str())).unwrap();

        let lacking = store.lacking(&[
            one.clone(),
            held.clone(),
            two.clone(),
            one.clone(),
            held.clone(),
        ]);

        assert_eq!(lacking, [one, two.clone()]);
        assert!(store.has(&held));
        assert!(store.lacking(&[]).is_empty());
        assert_eq!(
            store.get(two.as_str()).unwrap_err().kind(),
            io::ErrorKind::NotFound,
            "nor read as one"
        );
        // The store removes nothing it did not write: a put says where the directory stands in its way.
        let refused = store.put(b"two").unwrap_err();
        assert_eq!(refused.code, Code::Io);
        assert!(
            refused.message.contains(two.as_str()),
            "{}",
            refused.message
        );
    }
}
