//! `friend-names.json`: the last name of each friend, by the id of its machine, and the networks
//! that it was met in. A friend whose app is of another version cannot introduce itself, and this
//! is how the Network page still knows what it is called.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use mesh_net::wire;
use mesh_net::{NetworkId, PeerId};
use serde::Serialize;
use serde_json::Value;

use crate::names::fit;
use crate::private_file::{self, Contents};

pub const FILE: &str = "friend-names.json";
const VERSION: u32 = 1;
/// The most friends that are kept for one network.
pub const MOST_FRIENDS: usize = 64;
/// How long after a write the next may come when only a name changed.
const SAVE_EVERY: Duration = Duration::from_secs(60);

/// A friend's name, without the mark, and the networks in which this machine knows it.
#[derive(Clone, PartialEq, Eq)]
pub struct SavedName {
    pub name: String,
    pub networks: BTreeSet<NetworkId>,
}

impl fmt::Debug for SavedName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SavedName({} networks)", self.networks.len())
    }
}

/// What the file says. `Debug` shows counts, as the file with the friends does.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct NamesFile {
    pub friends: BTreeMap<PeerId, SavedName>,
}

impl fmt::Debug for NamesFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let networks: usize = self.friends.values().map(|saved| saved.networks.len()).sum();
        f.debug_struct("NamesFile")
            .field("friends", &self.friends.len())
            .field("networks", &networks)
            .finish()
    }
}

pub type Loaded = private_file::Loaded<NamesFile>;
pub type Store = private_file::Store<NamesFile>;

/// The file as it is written.
#[derive(Serialize)]
struct Written<'a> {
    version: u32,
    friends: BTreeMap<String, WrittenFriend<'a>>,
}

#[derive(Serialize)]
struct WrittenFriend<'a> {
    name: &'a str,
    networks: Vec<String>,
}

impl NamesFile {
    /// The file may have anything in it: what cannot be made into a name or a network is left out
    /// of a friend, and a friend without a name or a network is left out.
    fn from_json(bytes: &[u8]) -> Result<Self, String> {
        let value: Value = serde_json::from_slice(bytes)
            .map_err(|e| format!("line {}, column {} is not as it should be", e.line(), e.column()))?;
        let Some(object) = value.as_object() else {
            return Err("it is not a list of friends".into());
        };
        if object.get("version").and_then(Value::as_u64) != Some(u64::from(VERSION)) {
            return Err("it is of another version".into());
        }
        let Some(friends) = object.get("friends").and_then(Value::as_object) else {
            return Err("it has no list of friends".into());
        };
        let mut file = Self::default();
        for (peer_text, entry) in friends {
            let Ok(peer) = peer_text.parse::<PeerId>() else { continue };
            let Some(entry) = entry.as_object() else { continue };
            let Some(name) =
                entry.get("name").and_then(Value::as_str).and_then(|name| fit(name, wire::MAX_NAME))
            else {
                continue;
            };
            let networks = entry.get("networks").and_then(Value::as_array).into_iter().flatten();
            let networks: BTreeSet<NetworkId> = networks
                .filter_map(|value| value.as_str())
                .filter_map(|text| text.parse::<NetworkId>().ok())
                .collect();
            if networks.is_empty() {
                continue;
            }
            file.friends.insert(peer, SavedName { name, networks });
        }
        Ok(file)
    }

    pub fn add_network(&mut self, peer: PeerId, id: NetworkId) -> bool {
        self.friends
            .get_mut(&peer)
            .is_some_and(|saved| saved.networks.insert(id))
    }

    /// Takes a network from a friend, and the friend with its last network.
    pub fn remove_network(&mut self, peer: PeerId, id: NetworkId) {
        let is_empty = self.friends.get_mut(&peer).is_some_and(|saved| {
            saved.networks.remove(&id) && saved.networks.is_empty()
        });
        if is_empty {
            self.friends.remove(&peer);
        }
    }

    /// Drops the networks that this machine is not in, and the friends without one.
    pub fn keep_only(&mut self, joined: impl Fn(NetworkId) -> bool) -> bool {
        let mut changed = false;
        for saved in self.friends.values_mut() {
            let before = saved.networks.len();
            saved.networks.retain(|id| joined(*id));
            changed |= saved.networks.len() != before;
        }
        let before = self.friends.len();
        self.friends.retain(|_, saved| !saved.networks.is_empty());
        changed || self.friends.len() != before
    }

    /// Keeps at most [`MOST_FRIENDS`] friends for each network. Those that the node lists now stay
    /// before the others. Returns whether anything was dropped.
    pub fn limit(&mut self, listed: &BTreeMap<NetworkId, Vec<PeerId>>) -> bool {
        let networks: BTreeSet<NetworkId> =
            self.friends.values().flat_map(|saved| saved.networks.iter().copied()).collect();
        let mut changed = false;
        for network in networks {
            let mut kept: BTreeSet<PeerId> = BTreeSet::new();
            let listed_here = listed.get(&network).map(Vec::as_slice).unwrap_or(&[]);
            for peer in listed_here {
                if kept.len() >= MOST_FRIENDS {
                    break;
                }
                if self.friends.get(peer).is_some_and(|saved| saved.networks.contains(&network)) {
                    kept.insert(*peer);
                }
            }
            if kept.len() < MOST_FRIENDS {
                for (peer, saved) in &self.friends {
                    if kept.len() >= MOST_FRIENDS {
                        break;
                    }
                    if saved.networks.contains(&network) {
                        kept.insert(*peer);
                    }
                }
            }
            for (peer, saved) in &mut self.friends {
                if saved.networks.contains(&network) && !kept.contains(peer) {
                    saved.networks.remove(&network);
                    changed = true;
                }
            }
        }
        let before = self.friends.len();
        self.friends.retain(|_, saved| !saved.networks.is_empty());
        changed || self.friends.len() != before
    }
}

impl Contents for NamesFile {
    const PART: &'static str = "friend names";

    fn read(bytes: &[u8]) -> Result<Self, String> {
        Self::from_json(bytes)
    }

    fn written(&self) -> io::Result<Vec<u8>> {
        let friends = self.friends.iter().map(|(peer, saved)| {
            let networks: Vec<String> = saved.networks.iter().map(NetworkId::to_string).collect();
            (peer.to_base58(), WrittenFriend { name: &saved.name, networks })
        });
        Ok(serde_json::to_vec(&Written { version: VERSION, friends: friends.collect() })?)
    }

    fn is_same(&self, other: &Self) -> bool {
        self.friends == other.friends
    }
}

/// The file as the core writes it: at most once a minute, but at once when a network is left. What is
/// still owed is written when the app ends.
pub struct Names {
    store: Store,
    /// What the file has, as this copy last read or wrote it.
    written: NamesFile,
    /// What was last given to [`Self::update`].
    seen: NamesFile,
    /// When the last write was tried. The next one waits for a minute from then.
    last_tried: Option<Instant>,
    /// When the names are to be written, if an update is owed.
    due: Option<Instant>,
}

impl Names {
    /// Reads the file at `path`. A file that cannot be read is set aside, and there are no names.
    /// Returns the names to show, and the writer of them.
    pub fn open(path: PathBuf) -> (Self, NamesFile) {
        let (store, loaded) = Store::open(path);
        let written = match loaded {
            Loaded::Read(file) => file,
            Loaded::Missing | Loaded::SetAside { .. } => NamesFile::default(),
        };
        let shown = written.clone();
        let writer = Self {
            store,
            seen: written.clone(),
            written,
            last_tried: None,
            due: None,
        };
        (writer, shown)
    }

    /// Takes what the names are to say now. Every change waits until a minute has passed since the
    /// last write, unless `at_once`, as when a network is left. Nothing is written while `blocked`,
    /// as while another copy of the app has the folder.
    pub fn update(&mut self, wanted: &NamesFile, now: Instant, blocked: bool, at_once: bool) {
        if wanted != &self.seen {
            self.seen = wanted.clone();
            if wanted == &self.written {
                self.due = None;
            } else {
                let earliest = if at_once {
                    now
                } else {
                    self.last_tried.map_or(now, |at| at + SAVE_EVERY)
                };
                self.due = Some(self.due.map_or(earliest, |due| due.min(earliest)));
            }
        }
        self.save_if_due(wanted, now, blocked);
    }

    /// Writes what is due now, unless `blocked`.
    pub fn save_if_due(&mut self, wanted: &NamesFile, now: Instant, blocked: bool) {
        if blocked {
            return;
        }
        let Some(due) = self.due else { return };
        if now < due {
            return;
        }
        if wanted == &self.written {
            self.due = None;
            return;
        }
        self.try_save(wanted, now);
    }

    /// Writes what is still owed, whatever the minute says, unless `blocked`.
    pub fn finish(&mut self, wanted: &NamesFile, now: Instant, blocked: bool) {
        if blocked || wanted == &self.written {
            return;
        }
        self.try_save(wanted, now);
    }

    /// Whether another copy of the app has changed the file since this one read or wrote it.
    pub fn was_changed(&self) -> bool {
        self.store.was_changed()
    }

    /// Reads the file again, whoever wrote it, and takes it as what the file has.
    pub fn reload(&mut self) -> NamesFile {
        let loaded = self.store.load();
        let file = match loaded {
            Loaded::Read(file) => file,
            Loaded::Missing | Loaded::SetAside { .. } => NamesFile::default(),
        };
        self.written = file.clone();
        self.seen = file.clone();
        self.due = None;
        file
    }

    fn try_save(&mut self, wanted: &NamesFile, now: Instant) {
        self.last_tried = Some(now);
        self.seen = wanted.clone();
        if self.store.save(wanted.clone()).is_ok() {
            self.written = wanted.clone();
            self.due = None;
        } else {
            // A minute later it is tried again, without another change.
            self.due = Some(now + SAVE_EVERY);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use serde_json::json;
    use tempfile::tempdir;

    use super::*;

    fn peer(number: u8) -> PeerId {
        PeerId::from_bytes(&[0, 2, 1, number]).unwrap()
    }

    fn network(number: u8) -> NetworkId {
        format!("00000000000000{number:02x}").parse().unwrap()
    }

    fn read(path: &Path) -> NamesFile {
        match NamesFile::load_from(path) {
            Loaded::Read(file) => file,
            other => panic!("no names file: {other:?}"),
        }
    }

    fn with_name(peer: PeerId, name: &str, networks: &[NetworkId]) -> NamesFile {
        let mut file = NamesFile::default();
        file.friends.insert(
            peer,
            SavedName { name: name.into(), networks: networks.iter().copied().collect() },
        );
        file
    }

    #[test]
    fn a_round_trip_has_the_form_of_the_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(FILE);
        let file = with_name(peer(1), "Ben", &[network(1)]);
        file.save_to(&path).unwrap();
        let value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let mut expected_friends = serde_json::Map::new();
        expected_friends.insert(
            peer(1).to_base58(),
            json!({ "name": "Ben", "networks": [network(1).to_string()] }),
        );
        let expected = json!({ "version": 1, "friends": expected_friends });
        assert_eq!(value, expected);
        assert_eq!(read(&path), file);
    }

    #[test]
    fn what_is_read_is_made_fit_and_the_rest_is_left_out() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(FILE);
        let long = "é".repeat(80);
        let mut friends = serde_json::Map::new();
        friends.insert(
            peer(1).to_base58(),
            json!({
                "name": " An\u{202E}na\n ",
                "networks": [network(1).to_string()],
                "other": 1,
            }),
        );
        friends.insert(
            peer(2).to_base58(),
            json!({
                "name": long,
                "networks": [network(2).to_string(), "not an id", network(2).to_string()],
            }),
        );
        friends.insert(
            peer(3).to_base58(),
            json!({"name": " \u{200B} ", "networks": [network(1).to_string()]}),
        );
        friends.insert(
            "not an id".into(),
            json!({"name": "X", "networks": [network(1).to_string()]}),
        );
        friends.insert(peer(4).to_base58(), json!({"name": "Y", "networks": []}));
        friends.insert(peer(5).to_base58(), json!(7));
        let content = json!({ "version": 1, "friends": friends });
        fs::write(&path, content.to_string()).unwrap();
        let file = read(&path);
        assert_eq!(file.friends.len(), 2);
        assert_eq!(file.friends[&peer(1)].name, "An\u{FFFD}na");
        assert_eq!(file.friends[&peer(1)].networks, BTreeSet::from([network(1)]));
        assert_eq!(file.friends[&peer(2)].name, "é".repeat(64));
        assert_eq!(file.friends[&peer(2)].networks, BTreeSet::from([network(2)]));
    }

    #[test]
    fn a_file_that_is_not_one_is_set_aside() {
        for content in [
            "{ not json",
            "",
            r#"{"version":2,"friends":{}}"#,
            r#"{"version":1,"friends":[]}"#,
            r#"{"friends":{}}"#,
            r#"[]"#,
        ] {
            let dir = tempdir().unwrap();
            let path = dir.path().join(FILE);
            fs::write(&path, content).unwrap();
            let Loaded::SetAside { kept_as } = NamesFile::load_from(&path) else {
                panic!("{content:?} was read");
            };
            assert_eq!(kept_as, dir.path().join("friend-names.json.bad"));
            assert_eq!(fs::read_to_string(kept_as).unwrap(), content);
        }
    }

    #[test]
    fn networks_that_are_left_go_and_the_last_one_takes_the_name_with_it() {
        let (a, b) = (network(1), network(2));
        let mut file = with_name(peer(1), "Anna", &[a, b]);
        assert!(file.keep_only(|id| id != b), "it had b");
        assert_eq!(file.friends[&peer(1)].networks, BTreeSet::from([a]));
        file.remove_network(peer(1), a);
        assert!(file.friends.is_empty());
    }

    #[test]
    fn at_most_64_for_a_network_are_kept_and_those_listed_come_first() {
        let (a, b) = (network(1), network(2));
        let peers: Vec<_> = (1..=70).map(peer).collect();
        let mut file = NamesFile::default();
        for &one in &peers {
            let saved = SavedName {
                name: one.to_base58(),
                networks: BTreeSet::from([a, b]),
            };
            file.friends.insert(one, saved);
        }
        let mut listed = BTreeMap::new();
        listed.insert(a, vec![peers[69]]);
        assert!(file.limit(&listed));
        let of = |network| {
            file.friends.values().filter(|saved| saved.networks.contains(&network)).count()
        };
        assert_eq!((of(a), of(b)), (MOST_FRIENDS, MOST_FRIENDS));
        assert!(file.friends[&peers[69]].networks.contains(&a));
    }

    #[test]
    fn debug_shows_counts_and_no_name_or_id() {
        let file = with_name(peer(1), "Ben", &[network(1), network(2)]);
        let saved = file.friends.values().next().unwrap();
        let printed = format!("{file:?} {file:#?} {saved:?}");
        assert!(!printed.contains("Ben"), "{printed}");
        assert!(!printed.contains(&peer(1).to_base58()), "{printed}");
    }

    #[test]
    fn a_changed_name_waits_for_a_minute_and_is_written_at_the_end() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(FILE);
        let (mut names, shown) = Names::open(path.clone());
        assert!(shown.friends.is_empty());
        let (a, id) = (peer(1), network(1));
        let t0 = Instant::now();
        let first = with_name(a, "Anna", &[id]);
        names.update(&first, t0, false, false);
        assert_eq!(read(&path), first);
        let renamed = with_name(a, "Bea", &[id]);
        names.update(&renamed, t0 + Duration::from_secs(1), false, false);
        assert_eq!(read(&path), first, "it waits for the minute");
        names.save_if_due(&renamed, t0 + Duration::from_secs(60), false);
        assert_eq!(read(&path), renamed);
        let last = with_name(a, "Cleo", &[id]);
        names.update(&last, t0 + Duration::from_secs(61), false, false);
        assert_eq!(read(&path), renamed);
        names.finish(&last, t0 + Duration::from_secs(62), false);
        assert_eq!(read(&path), last);
    }

    #[test]
    fn a_changed_network_waits_a_minute_unless_one_is_left() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(FILE);
        let (mut names, _) = Names::open(path.clone());
        let (a, id, other) = (peer(1), network(1), network(2));
        let t0 = Instant::now();
        let first = with_name(a, "Anna", &[id]);
        names.update(&first, t0, false, false);
        assert_eq!(read(&path), first);
        let moved = with_name(a, "Bea", &[id, other]);
        names.update(&moved, t0 + Duration::from_secs(1), false, false);
        assert_eq!(read(&path), first, "a network change also waits");
        names.save_if_due(&moved, t0 + Duration::from_secs(60), false);
        assert_eq!(read(&path), moved);
        let left = with_name(a, "Cleo", &[id]);
        names.update(&left, t0 + Duration::from_secs(61), false, true);
        assert_eq!(read(&path), left, "leaving writes at once");
    }

    #[test]
    fn nothing_is_written_while_blocked() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(FILE);
        let (mut names, _) = Names::open(path.clone());
        let (a, id) = (peer(1), network(1));
        let t0 = Instant::now();
        let first = with_name(a, "Anna", &[id]);
        names.update(&first, t0, true, false);
        assert!(!path.exists(), "another copy has the folder");
        names.save_if_due(&first, t0 + Duration::from_secs(1), false);
        assert_eq!(read(&path), first);
    }

    #[test]
    fn a_failed_save_is_tried_again_a_minute_later_without_a_change() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(FILE);
        let (mut names, _) = Names::open(path.clone());
        let (a, id) = (peer(1), network(1));
        let t0 = Instant::now();
        let wanted = with_name(a, "Anna", &[id]);
        fs::create_dir(&path).unwrap();
        fs::write(path.join("something"), b"").unwrap();
        names.update(&wanted, t0, false, false);
        assert!(path.is_dir());
        fs::remove_dir_all(&path).unwrap();
        names.save_if_due(&wanted, t0 + Duration::from_secs(59), false);
        assert!(!path.exists());
        names.save_if_due(&wanted, t0 + Duration::from_secs(60), false);
        assert_eq!(read(&path), wanted);
    }

    #[test]
    fn names_that_change_every_second_for_a_minute_are_written_once() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(FILE);
        let (mut names, _) = Names::open(path.clone());
        let (a, id) = (peer(1), network(1));
        let t0 = Instant::now();
        for second in 0..60 {
            let name = if second % 2 == 0 { "Anna" } else { "Bea" };
            let wanted = with_name(a, name, &[id]);
            names.update(&wanted, t0 + Duration::from_secs(second), false, false);
        }
        assert_eq!(read(&path).friends[&a].name, "Anna");
    }

    #[test]
    fn a_file_changed_by_another_copy_is_reloaded() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(FILE);
        let (mut names, _) = Names::open(path.clone());
        let other = with_name(peer(1), "Ben", &[network(1)]);
        other.save_to(&path).unwrap();
        assert!(names.was_changed());
        assert_eq!(names.reload(), other);
        assert!(!names.was_changed());
    }
}
