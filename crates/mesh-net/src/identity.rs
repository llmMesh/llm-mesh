//! The install's permanent identity: one Ed25519 key pair, kept in a file.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use libp2p::PeerId;
use libp2p::identity::{KeyType, Keypair};

use crate::private_file::{NotWritten, temporary, write_beside, write_new};

/// The name of the identity file in the settings folder.
pub const IDENTITY_FILE: &str = "identity.key";
const BAD_FILE: &str = "identity.key.bad";
/// How long a file without a usable key may be one that another start of this program is just
/// writing. The key goes in with a single write.
const WRITTEN_WITHIN: Duration = Duration::from_millis(500);

/// Who this install is to every other machine, in every network it joins.
///
/// `Debug` shows the peer id only.
pub struct Identity {
    keypair: Keypair,
}

/// Where an identity came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentityOrigin {
    /// Read from its file.
    Loaded,
    /// Made now; there was no file.
    Created,
    /// Made now; the file held no usable key and was renamed `identity.key.bad`.
    Replaced,
}

/// Why there is no identity to start with.
#[derive(Debug)]
pub enum IdentityError {
    /// `path` is the file or folder that could not be read, written or renamed.
    Io { path: PathBuf, source: io::Error },
}

impl Identity {
    /// The identity kept in `dir`, or a new one that is in its file when this returns. Missing
    /// folders are created.
    ///
    /// A file that was read and holds no Ed25519 key pair is set aside and replaced. One that
    /// cannot be read is an error, since the key in it may be perfectly good.
    ///
    /// Of several calls at once that find no file, one makes the identity and all return it.
    pub fn load_or_create(dir: &Path) -> Result<(Self, IdentityOrigin), IdentityError> {
        Self::load_or_create_by(dir, |file| fs::read(file))
    }

    /// Reads the file with `read`, which a test makes slow.
    fn load_or_create_by(
        dir: &Path,
        read: impl Fn(&Path) -> io::Result<Vec<u8>>,
    ) -> Result<(Self, IdentityOrigin), IdentityError> {
        let file = dir.join(IDENTITY_FILE);
        // When the file was first there without a key that can be used. Not the start of the call: a
        // slow disk can hold that up for longer than another start takes to write the file.
        let mut since: Option<Instant> = None;
        loop {
            // Settled before reading, so that what is given up on was read after all of the wait.
            let is_last = since.is_some_and(|since| since.elapsed() >= WRITTEN_WITHIN);
            match read(&file) {
                Ok(bytes) => {
                    if let Some(keypair) = decode(&bytes) {
                        return Ok((Self { keypair }, IdentityOrigin::Loaded));
                    }
                    if is_last {
                        return Ok((Self::replace(dir)?, IdentityOrigin::Replaced));
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    fs::create_dir_all(dir).map_err(at(dir))?;
                    if let Some(identity) = Self::create(dir)? {
                        return Ok((identity, IdentityOrigin::Created));
                    }
                    // Neither there nor absent: a link to nothing, for one.
                    if is_last {
                        return Err(at(&file)(error));
                    }
                }
                Err(error) => return Err(at(&file)(error)),
            }
            since.get_or_insert_with(Instant::now);
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn peer_id(&self) -> PeerId {
        self.keypair.public().to_peer_id()
    }

    pub(crate) fn keypair(&self) -> &Keypair {
        &self.keypair
    }

    /// An identity that is kept nowhere.
    #[cfg(test)]
    pub(crate) fn throwaway() -> Self {
        Self {
            keypair: Keypair::generate_ed25519(),
        }
    }

    /// Makes an identity and its file. `None` if the file is there: someone else was first.
    fn create(dir: &Path) -> Result<Option<Self>, IdentityError> {
        let file = dir.join(IDENTITY_FILE);
        let identity = Self {
            keypair: Keypair::generate_ed25519(),
        };
        match write_new(&file, &identity.encode()) {
            Ok(()) => {}
            Err(NotWritten::Exists) => return Ok(None),
            Err(NotWritten::Failed(error)) => return Err(at(&file)(error)),
        }
        // Left by a replacement that was interrupted. There may be a key in it that nobody uses.
        let _ = fs::remove_file(temporary(&file));
        Ok(Some(identity))
    }

    /// Makes an identity and puts it in the place of a file that holds none. That one is renamed
    /// first, but only once the new key is safely written beside it.
    fn replace(dir: &Path) -> Result<Self, IdentityError> {
        let file = dir.join(IDENTITY_FILE);
        let identity = Self {
            keypair: Keypair::generate_ed25519(),
        };
        let temporary = write_beside(&file, &identity.encode()).map_err(at(&temporary(&file)))?;
        let bad = dir.join(BAD_FILE);
        let placed = fs::rename(&file, &bad)
            .map_err(at(&bad))
            .and_then(|()| fs::rename(&temporary, &file).map_err(at(&file)));
        if placed.is_err() {
            // Nobody will use this key. The error that matters is the one above.
            let _ = fs::remove_file(&temporary);
        }
        placed.map(|()| identity)
    }

    fn encode(&self) -> Vec<u8> {
        self.keypair
            .to_protobuf_encoding()
            .expect("an Ed25519 key pair has an encoding")
    }
}

fn decode(bytes: &[u8]) -> Option<Keypair> {
    Keypair::from_protobuf_encoding(bytes)
        .ok()
        .filter(|keypair| keypair.key_type() == KeyType::Ed25519)
}

fn at(path: &Path) -> impl FnOnce(io::Error) -> IdentityError {
    move |source| IdentityError::Io {
        path: path.into(),
        source,
    }
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Identity({})", self.peer_id())
    }
}

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self::Io { path, source } = self;
        write!(
            f,
            "cannot use {} for this machine's identity: {source}",
            path.display()
        )
    }
}

// No `source()`: the message above already gives the reason.
impl std::error::Error for IdentityError {}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::Write;
    use std::sync::Barrier;

    use tempfile::{TempDir, tempdir};

    use super::*;

    /// A sound key pair of the wrong kind: the RSA example of the libp2p peer id
    /// specification, public since its first version.
    const PUBLISHED_RSA: &[u8] = include_bytes!("testdata/published-rsa.key");

    fn load(dir: &Path) -> (PeerId, IdentityOrigin) {
        let (identity, origin) = Identity::load_or_create(dir).unwrap();
        (identity.peer_id(), origin)
    }

    fn failed_path(dir: &Path) -> PathBuf {
        let IdentityError::Io { path, .. } = Identity::load_or_create(dir).unwrap_err();
        path
    }

    fn folder_with_key_file(content: &[u8]) -> TempDir {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("identity.key"), content).unwrap();
        dir
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn assert_replaced(content: &[u8]) {
        let dir = folder_with_key_file(content);
        let (id, origin) = load(dir.path());
        assert_eq!(origin, IdentityOrigin::Replaced);
        // `assert!`, not `assert_eq!`: a failure must not print a key.
        assert!(fs::read(dir.path().join("identity.key.bad")).unwrap() == content);
        assert_eq!(names_in(dir.path()), ["identity.key", "identity.key.bad"]);
        assert_eq!(load(dir.path()), (id, IdentityOrigin::Loaded));
    }

    /// Runs `check` while no file can be created in `dir`. Not at all for a user whom
    /// permissions do not stop (root).
    fn while_read_only(dir: &Path, check: impl FnOnce()) {
        #[cfg(windows)]
        let set = |read_only: bool| {
            // The read-only attribute does not protect a folder on Windows; an access rule does.
            // *S-1-1-0 is everyone, WD the right to create files.
            let rule: &[&str] = if read_only {
                &["/deny", "*S-1-1-0:(WD)"]
            } else {
                &["/remove:d", "*S-1-1-0"]
            };
            let done = std::process::Command::new("icacls")
                .arg(dir)
                .args(rule)
                .output()
                .unwrap();
            assert!(done.status.success(), "{done:?}");
        };
        #[cfg(unix)]
        let set = |read_only: bool| {
            use std::os::unix::fs::PermissionsExt;
            let mode = if read_only { 0o500 } else { 0o700 };
            fs::set_permissions(dir, fs::Permissions::from_mode(mode)).unwrap();
        };

        set(true);
        let probe = dir.join("probe");
        if fs::write(&probe, b"").is_ok() {
            fs::remove_file(&probe).unwrap();
            set(false);
            assert!(cfg!(unix), "the access rule did not hold");
            eprintln!("not checked: this user can write to a read-only folder");
            return;
        }
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(check));
        set(false); // before a failure is passed on, so that the folder can be deleted
        if let Err(panic) = outcome {
            std::panic::resume_unwind(panic);
        }
    }

    #[test]
    fn created_then_loaded() {
        let dir = tempdir().unwrap();
        let (id, origin) = load(dir.path());
        assert_eq!(origin, IdentityOrigin::Created);
        assert_eq!(names_in(dir.path()), ["identity.key"]);
        assert_eq!(load(dir.path()), (id, IdentityOrigin::Loaded));
    }

    #[test]
    fn the_file_holds_the_ed25519_key_pair() {
        let dir = tempdir().unwrap();
        let (identity, _) = Identity::load_or_create(dir.path()).unwrap();
        let bytes = fs::read(dir.path().join("identity.key")).unwrap();
        let kept = Keypair::from_protobuf_encoding(&bytes).unwrap();
        assert_eq!(kept.key_type(), KeyType::Ed25519);
        assert_eq!(kept.public(), identity.keypair().public());
        assert_eq!(kept.public().to_peer_id(), identity.peer_id());
    }

    #[test]
    fn two_folders_two_ids() {
        let (a, b) = (tempdir().unwrap(), tempdir().unwrap());
        assert_ne!(load(a.path()).0, load(b.path()).0);
    }

    #[test]
    fn missing_parents_are_created() {
        let dir = tempdir().unwrap();
        let deep = dir.path().join("a").join("b");
        let (id, origin) = load(&deep);
        assert_eq!(origin, IdentityOrigin::Created);
        assert_eq!(load(&deep), (id, IdentityOrigin::Loaded));
    }

    #[test]
    fn damaged_file_is_replaced_and_kept() {
        assert_replaced(b"junk");
    }

    #[test]
    fn empty_file_is_replaced() {
        assert_replaced(b"");
    }

    #[test]
    fn cut_short_or_changed_key_is_replaced() {
        let dir = tempdir().unwrap();
        load(dir.path());
        let mut bytes = fs::read(dir.path().join("identity.key")).unwrap();
        assert_replaced(&bytes[..bytes.len() - 1]);
        // The public half no longer belongs to the secret half.
        *bytes.last_mut().unwrap() ^= 1;
        assert_replaced(&bytes);
    }

    #[test]
    fn key_of_another_kind_is_replaced() {
        let rsa = Keypair::from_protobuf_encoding(PUBLISHED_RSA).unwrap();
        assert_eq!(rsa.key_type(), KeyType::RSA);
        assert_replaced(PUBLISHED_RSA);
    }

    #[test]
    fn second_damage_overwrites_the_bad_file() {
        let dir = folder_with_key_file(b"first");
        let (first, _) = load(dir.path());
        fs::write(dir.path().join("identity.key"), b"second").unwrap();
        let (second, origin) = load(dir.path());
        assert_eq!(origin, IdentityOrigin::Replaced);
        assert_ne!(first, second);
        assert_eq!(
            fs::read(dir.path().join("identity.key.bad")).unwrap(),
            b"second"
        );
        assert_eq!(names_in(dir.path()), ["identity.key", "identity.key.bad"]);
    }

    #[test]
    fn a_directory_in_its_place_is_an_error() {
        let dir = tempdir().unwrap();
        let key = dir.path().join("identity.key");
        fs::create_dir(&key).unwrap();
        fs::write(key.join("inside"), b"kept").unwrap();
        assert_eq!(failed_path(dir.path()), key);
        assert_eq!(names_in(dir.path()), ["identity.key"]);
        assert_eq!(fs::read(key.join("inside")).unwrap(), b"kept");
    }

    #[test]
    fn a_file_in_the_folders_place_is_an_error() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, b"kept").unwrap();
        failed_path(&file);
        assert_eq!(fs::read(&file).unwrap(), b"kept");
    }

    #[test]
    fn a_read_only_folder_gets_no_identity() {
        let dir = tempdir().unwrap();
        while_read_only(dir.path(), || {
            assert_eq!(failed_path(dir.path()), dir.path().join("identity.key"));
        });
        assert!(names_in(dir.path()).is_empty());
    }

    #[test]
    fn damage_in_a_read_only_folder_is_left_as_it_is() {
        let dir = folder_with_key_file(b"junk");
        while_read_only(dir.path(), || {
            failed_path(dir.path());
        });
        assert_eq!(names_in(dir.path()), ["identity.key"]);
        assert_eq!(fs::read(dir.path().join("identity.key")).unwrap(), b"junk");
    }

    #[test]
    fn a_kept_identity_loads_from_a_read_only_folder() {
        let dir = tempdir().unwrap();
        let (id, _) = load(dir.path());
        while_read_only(dir.path(), || {
            assert_eq!(load(dir.path()), (id, IdentityOrigin::Loaded));
        });
    }

    #[test]
    fn a_bad_file_that_cannot_be_kept_is_an_error() {
        let dir = folder_with_key_file(b"junk");
        let bad = dir.path().join("identity.key.bad");
        fs::create_dir(&bad).unwrap();
        fs::write(bad.join("inside"), b"").unwrap();
        assert_eq!(failed_path(dir.path()), bad);
        // The damaged file stays, and no unused key is left behind.
        assert_eq!(names_in(dir.path()), ["identity.key", "identity.key.bad"]);
        assert_eq!(fs::read(dir.path().join("identity.key")).unwrap(), b"junk");
    }

    #[test]
    fn what_an_interrupted_write_left_is_replaced() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("identity.key.tmp"), [b'x'; 500]).unwrap();
        let (id, origin) = load(dir.path());
        assert_eq!(origin, IdentityOrigin::Created);
        assert_eq!(names_in(dir.path()), ["identity.key"]);
        assert_eq!(load(dir.path()), (id, IdentityOrigin::Loaded));
    }

    /// The file is there and may be perfectly good, so it must not be replaced.
    #[cfg(windows)]
    #[test]
    fn a_file_that_cannot_be_read_is_an_error() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = tempdir().unwrap();
        let key = dir.path().join("identity.key");
        let (id, _) = load(dir.path());
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&key)
            .unwrap();
        assert_eq!(failed_path(dir.path()), key);
        drop(held);
        assert_eq!(names_in(dir.path()), ["identity.key"]);
        assert_eq!(load(dir.path()), (id, IdentityOrigin::Loaded));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_nothing_is_an_error() {
        let dir = tempdir().unwrap();
        let key = dir.path().join("identity.key");
        std::os::unix::fs::symlink(dir.path().join("nothing"), &key).unwrap();
        assert_eq!(failed_path(dir.path()), key);
    }

    /// The file is there and may be perfectly good, so it must not be replaced.
    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_read_is_an_error() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir().unwrap();
        let key = dir.path().join("identity.key");
        let (id, _) = load(dir.path());
        fs::set_permissions(&key, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&key).is_ok() {
            eprintln!("not checked: this user can read every file");
            return;
        }
        assert_eq!(failed_path(dir.path()), key);
        fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(names_in(dir.path()), ["identity.key"]);
        assert_eq!(load(dir.path()), (id, IdentityOrigin::Loaded));
    }

    #[cfg(unix)]
    #[test]
    fn unix_mode_is_0600() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir().unwrap();
        // A leftover that others can read must not lend its mode to the new file.
        let tmp = dir.path().join("identity.key.tmp");
        fs::write(&tmp, b"").unwrap();
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644)).unwrap();
        load(dir.path());
        let mode = fs::metadata(dir.path().join("identity.key"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    /// As when the app is started twice, or its first start meets that of a second window.
    #[test]
    fn many_that_make_the_first_one_at_once_get_the_same() {
        for _ in 0..50 {
            let dir = tempdir().unwrap();
            let begin = Barrier::new(4);
            let made: Vec<_> = thread::scope(|scope| {
                let load = || {
                    begin.wait();
                    load(dir.path())
                };
                let threads = [(); 4].map(|()| scope.spawn(load));
                threads.map(|thread| thread.join().unwrap()).into()
            });
            assert!(made.iter().all(|(id, _)| *id == made[0].0), "{made:?}");
            let created = made
                .iter()
                .filter(|(_, origin)| *origin == IdentityOrigin::Created);
            assert_eq!(created.count(), 1, "{made:?}");
            assert_eq!(names_in(dir.path()), ["identity.key"]);
            assert_eq!(load(dir.path()), (made[0].0, IdentityOrigin::Loaded));
        }
    }

    /// The other one has made the file and not yet written the key into it.
    #[test]
    fn a_file_that_is_being_written_is_waited_for() {
        let (dir, other) = (tempdir().unwrap(), tempdir().unwrap());
        let (id, _) = load(other.path());
        let bytes = fs::read(other.path().join("identity.key")).unwrap();
        let mut file = fs::File::create(dir.path().join("identity.key")).unwrap();
        thread::scope(|scope| {
            let loaded = scope.spawn(|| load(dir.path()));
            thread::sleep(Duration::from_millis(100));
            file.write_all(&bytes).unwrap();
            assert_eq!(loaded.join().unwrap(), (id, IdentityOrigin::Loaded));
        });
        assert_eq!(names_in(dir.path()), ["identity.key"]);
    }

    /// Loads from `dir` while the disk holds the call up: what it reads first is old by the time it
    /// gets it, for `meanwhile` was done and more time went by than a key takes to be written.
    fn load_held_up(dir: &Path, meanwhile: impl Fn()) -> (PeerId, IdentityOrigin) {
        let is_first = Cell::new(true);
        let (identity, origin) = Identity::load_or_create_by(dir, |file| {
            let read = fs::read(file);
            if is_first.take() {
                meanwhile();
                thread::sleep(WRITTEN_WITHIN + Duration::from_millis(100));
            }
            read
        })
        .unwrap();
        (identity.peer_id(), origin)
    }

    #[test]
    fn a_call_that_is_held_up_while_another_makes_the_file_loads_that() {
        let dir = tempdir().unwrap();
        let made = Cell::new(None);
        let loaded = load_held_up(dir.path(), || made.set(Some(load(dir.path()))));
        let (id, origin) = made.get().unwrap();
        assert_eq!(origin, IdentityOrigin::Created);
        assert_eq!(loaded, (id, IdentityOrigin::Loaded));
        assert_eq!(names_in(dir.path()), ["identity.key"]);
    }

    /// Else a key that is in use by then would be set aside as a bad one.
    #[test]
    fn a_call_that_is_held_up_while_another_writes_the_key_loads_that() {
        let other = tempdir().unwrap();
        let (id, _) = load(other.path());
        let bytes = fs::read(other.path().join("identity.key")).unwrap();
        let dir = folder_with_key_file(&bytes[..10]);
        let written = || fs::write(dir.path().join("identity.key"), &bytes).unwrap();
        assert_eq!(
            load_held_up(dir.path(), written),
            (id, IdentityOrigin::Loaded)
        );
        assert_eq!(names_in(dir.path()), ["identity.key"]);
    }

    /// As a link to nothing is, which needs rights on Windows that a test does not have.
    #[test]
    fn a_file_that_is_neither_there_nor_absent_is_an_error() {
        let dir = folder_with_key_file(b"");
        let begun = Instant::now();
        let never = |_: &Path| Err(io::ErrorKind::NotFound.into());
        let IdentityError::Io { path, source } =
            Identity::load_or_create_by(dir.path(), never).unwrap_err();
        assert_eq!(path, dir.path().join("identity.key"));
        assert_eq!(source.kind(), io::ErrorKind::NotFound);
        assert!(begun.elapsed() >= WRITTEN_WITHIN);
        assert!(begun.elapsed() < 10 * WRITTEN_WITHIN);
    }

    #[test]
    fn debug_shows_the_peer_id_only() {
        let identity = Identity::throwaway();
        let expected = format!("Identity({})", identity.peer_id());
        assert_eq!(format!("{identity:?}"), expected);
        assert_eq!(format!("{identity:#?}"), expected);
    }

    #[test]
    fn throwaways_differ() {
        assert_ne!(
            Identity::throwaway().peer_id(),
            Identity::throwaway().peer_id()
        );
    }

    #[test]
    fn error_names_the_file_and_the_reason() {
        let error: Box<dyn std::error::Error> = Box::new(IdentityError::Io {
            path: PathBuf::from("identity.key"),
            source: io::Error::other("the reason"),
        });
        assert_eq!(
            error.to_string(),
            "cannot use identity.key for this machine's identity: the reason"
        );
    }
}
