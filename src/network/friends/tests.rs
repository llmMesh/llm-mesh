use std::fs;
use std::sync::LazyLock;
use std::time::UNIX_EPOCH;

use mesh_net::{InviteCode, PeerId};
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

use super::*;

/// How long a test waits for the disk.
const PATIENCE: Duration = Duration::from_secs(20);

impl Friends {
    /// While a test has this locked nothing gets to the disk.
    pub fn disk(&self) -> Arc<Mutex<Store>> {
        self.store.clone()
    }
}

pub fn now_in_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

pub fn a_network() -> NetworkId {
    InviteCode::generate().network_id()
}

/// A memory as a node gives it, but for the ports and the relay, with these friends. All were met at the
/// same moment, a short while ago.
pub fn remembering(networks: &[(NetworkId, &[PeerId])]) -> Value {
    static MET: LazyLock<u64> = LazyLock::new(now_in_secs);
    let friend = |peer: &PeerId| {
        json!({ "peer": peer.to_string(), "last_met": *MET, "said": [], "reached": null })
    };
    let of = |peers: &[PeerId]| peers.iter().map(friend).collect::<Vec<_>>();
    let networks = networks.iter().map(|(id, peers)| (id.to_string(), of(peers).into()));
    let networks: serde_json::Map<_, _> = networks.collect();
    let ports = json!({ "udp": null, "tcp": null });
    json!({ "version": 1, "ports": ports, "relay": null, "networks": networks })
}

fn memory(json: &Value) -> Memory {
    Memory::read(json.to_string().as_bytes()).expect("it is one")
}

pub fn write(dir: &Path, json: &Value) {
    fs::write(dir.join(FILE), json.to_string()).unwrap();
}

/// What the file says. `None` if there is none.
pub fn read(dir: &Path) -> Option<Memory> {
    let bytes = fs::read(dir.join(FILE)).ok()?;
    Some(Memory::read(&bytes).expect("it can be read"))
}

/// The friends of a network by what the file says, or `None` if that does not have the network.
pub fn friends_in(dir: &Path, network: NetworkId) -> Option<Vec<PeerId>> {
    let friends = read(dir)?.networks.remove(&network)?;
    Some(friends.iter().map(|friend| friend.peer_id).collect())
}

fn sorted<const N: usize>(mut peers: [PeerId; N]) -> Option<Vec<PeerId>> {
    peers.sort();
    Some(peers.to_vec())
}

fn open(dir: &TempDir, networks: &[NetworkId], now: Instant) -> Friends {
    open_again(dir, networks, None, now)
}

fn open_again(
    dir: &TempDir,
    networks: &[NetworkId],
    owed: Option<Owed>,
    now: Instant,
) -> Friends {
    let lock = FileLock::take(&dir.path().join("a.lock")).unwrap();
    let networks = networks.iter().copied().collect();
    Friends::open(dir.path(), lock, &networks, owed, PATIENCE, now)
}

/// Has it save if it is time to, and waits for that. Returns whether it did.
#[track_caller]
fn saves(friends: &mut Friends, now: Instant) -> bool {
    friends.save_if_due(now);
    let has_begun = friends.writing.is_some();
    friends.hear(PATIENCE);
    assert!(friends.writing.is_none(), "the disk takes too long");
    has_begun
}

#[test]
fn friends_are_saved_at_the_first_proof_then_once_a_minute_and_at_the_end() {
    let dir = tempdir().unwrap();
    let (x, begun, secs) = (a_network(), Instant::now(), Duration::from_secs);
    let [a, b] = [(); 2].map(|()| PeerId::random());
    let mut friends = open(&dir, &[x], begun);
    let nobody = remembering(&[(x, &[])]);
    friends.take_in(&memory(&nobody), begun);
    assert!(!saves(&mut friends, begun + secs(1)), "there is nobody yet");
    // The first proof.
    let mut one = remembering(&[(x, &[a])]);
    friends.take_in(&memory(&one), begun + secs(2));
    assert!(saves(&mut friends, begun + secs(2)));
    assert_eq!(friends_in(dir.path(), x), sorted([a]));
    // The same again is nothing new.
    friends.take_in(&memory(&one), begun + secs(3));
    assert!(!saves(&mut friends, begun + secs(200)));

    // Something else about the same friend waits, and there is one save for all of it.
    let mut met = now_in_secs() - 100;
    let mut later = |friends: &mut Friends, at: u64| {
        met += 1;
        one["networks"][x.to_string()][0]["last_met"] = met.into();
        friends.take_in(&memory(&one), begun + secs(at));
    };
    later(&mut friends, 210);
    assert!(saves(&mut friends, begun + secs(210)), "the last one was long ago");
    for at in [211, 230, 269] {
        later(&mut friends, at);
        assert!(!saves(&mut friends, begun + secs(at)), "{at}");
    }
    assert!(saves(&mut friends, begun + secs(270)));
    let last_met = |dir: &TempDir| read(dir.path()).unwrap().networks[&x][0].last_met;
    assert_eq!(last_met(&dir), UNIX_EPOCH + secs(met));

    // Another new one does not.
    let both = memory(&remembering(&[(x, &[a, b])]));
    friends.take_in(&both, begun + secs(271));
    assert!(saves(&mut friends, begun + secs(271)));
    assert_eq!(friends_in(dir.path(), x), sorted([a, b]));

    // One that is gone does, but not beyond the end.
    let last = memory(&remembering(&[(x, &[b])]));
    friends.take_in(&last, begun + secs(272));
    assert!(!saves(&mut friends, begun + secs(272)));
    friends.node_ended(&last, true, begun + secs(273));
    assert!(friends.finish());
    assert_eq!(friends_in(dir.path(), x), sorted([b]));
}

#[test]
fn a_file_changed_by_another_copy_is_not_written_over() {
    let dir = tempdir().unwrap();
    let (x, now) = (a_network(), Instant::now());
    let [a, b, c] = [(); 3].map(|()| PeerId::random());
    let mut friends = open(&dir, &[x], now);
    friends.take_in(&memory(&remembering(&[(x, &[a])])), now);
    assert!(saves(&mut friends, now));
    write(dir.path(), &remembering(&[(x, &[b])]));
    friends.take_in(&memory(&remembering(&[(x, &[a, c])])), now);
    assert!(saves(&mut friends, now));
    assert!(friends.finish(), "nobody waits for a save that is refused");
    assert_eq!(friends_in(dir.path(), x), sorted([b]));
    drop(friends);
    // Whoever has read it may.
    let mut friends = open(&dir, &[x], now);
    assert_eq!(friends.of(&x).len(), 1);
    friends.take_in(&memory(&remembering(&[(x, &[b, c])])), now);
    assert!(saves(&mut friends, now));
    assert_eq!(friends_in(dir.path(), x), sorted([b, c]));
}

/// It may be this clock that is wrong, and be right the next time.
#[test]
fn a_time_that_is_ahead_stays_and_does_not_look_like_a_change_by_another_copy() {
    let dir = tempdir().unwrap();
    let (x, now) = (a_network(), Instant::now());
    let [a, b] = [(); 2].map(|()| PeerId::random());
    let (mut ahead, later) = (remembering(&[(x, &[a])]), now_in_secs() + 9_000_000);
    ahead["networks"][x.to_string()][0]["last_met"] = later.into();
    write(dir.path(), &ahead);
    let mut friends = open(&dir, &[x], now);
    assert!(!saves(&mut friends, now + SAVE_EVERY));
    let kept = read(dir.path()).unwrap().networks[&x][0].last_met;
    assert_eq!(kept, UNIX_EPOCH + Duration::from_secs(later));
    friends.take_in(&memory(&remembering(&[(x, &[a, b])])), now);
    assert!(saves(&mut friends, now + SAVE_EVERY));
    assert_eq!(friends_in(dir.path(), x), sorted([a, b]));
}

#[test]
fn a_file_with_an_unknown_network_loses_it() {
    let dir = tempdir().unwrap();
    let (x, y, now) = (a_network(), a_network(), Instant::now());
    let [a, b] = [(); 2].map(|()| PeerId::random());
    write(dir.path(), &remembering(&[(x, &[a]), (y, &[b])]));
    let mut friends = open(&dir, &[x], now);
    assert_eq!((friends.of(&x).len(), friends.of(&y).len()), (1, 0));
    friends.hear(PATIENCE);
    assert_eq!(friends_in(dir.path(), x), sorted([a]));
    assert_eq!(friends_in(dir.path(), y), None);
    // The node may still have it when it is left.
    friends.keep_only(&HashSet::new(), now);
    friends.take_in(&memory(&remembering(&[(x, &[a]), (y, &[b])])), now);
    friends.hear(PATIENCE);
    assert_eq!(read(dir.path()).unwrap().networks.len(), 0);
}

#[test]
fn who_was_not_met_for_90_days_is_forgotten() {
    let dir = tempdir().unwrap();
    let (x, now) = (a_network(), Instant::now());
    let [a, b] = [(); 2].map(|()| PeerId::random());
    let mut old = remembering(&[(x, &[a, b])]);
    old["networks"][x.to_string()][0]["last_met"] = (now_in_secs() - 91 * 24 * 3600).into();
    write(dir.path(), &old);
    let mut friends = open(&dir, &[x], now);
    assert!(friends.finish());
    assert_eq!(friends_in(dir.path(), x), sorted([b]));
}

/// A node begins with no network, and with no relay.
#[test]
fn what_a_node_does_not_know_yet_stays() {
    let dir = tempdir().unwrap();
    let (x, y, now) = (a_network(), a_network(), Instant::now());
    let [a, b, relay, other] = [(); 4].map(|()| PeerId::random());
    let with = |mut json: Value, udp: Value, relay: Option<PeerId>| {
        json["ports"]["udp"] = udp;
        json["relay"] = relay.map_or(Value::Null, |peer| {
            json!({ "peer": peer.to_string(), "address": "/ip4/127.0.0.1/tcp/4001" })
        });
        json
    };
    let before = with(remembering(&[(x, &[a]), (y, &[b])]), 4321.into(), Some(relay));
    write(dir.path(), &before);
    let mut friends = open(&dir, &[x, y], now);
    assert!(*friends.kept() == memory(&before));
    friends.take_in(&Memory::default(), now);
    friends.take_in(&memory(&remembering(&[(y, &[b])])), now);
    assert!(friends.finish());
    assert!(read(dir.path()).unwrap() == memory(&before));

    // What is new takes its place.
    let known = [(x, &[a][..]), (y, &[b][..])];
    let new = memory(&with(remembering(&known), 4322.into(), Some(other)));
    friends.take_in(&new, now);
    assert!(friends.finish());
    assert!(read(dir.path()).unwrap() == new);

    // If friends were there, and none came through it, the relay goes at the end of the node, and that is
    // in the file as well.
    let mut met = with(remembering(&known), Value::Null, None);
    met["networks"][x.to_string()][0]["last_met"] = (now_in_secs() + 1).into();
    friends.take_in(&memory(&met), now);
    assert!(friends.finish());
    assert!(read(dir.path()).unwrap().relay == new.relay);
    friends.node_ended(&memory(&met), true, now);
    assert!(friends.finish());
    let last = read(dir.path()).unwrap();
    assert!(last.relay.is_none());
    assert_eq!(last.ports.udp, Some(4322));
}

#[test]
fn a_slow_disk_holds_up_nobody_and_keeps_the_folder() {
    let dir = tempdir().unwrap();
    let (x, now) = (a_network(), Instant::now());
    let [a, b] = [(); 2].map(|()| PeerId::random());
    let is_free = || FileLock::take(&dir.path().join("a.lock")).is_ok();
    let mut friends = open(&dir, &[x], now);
    friends.saved_within = Duration::from_millis(500);
    let store = friends.disk();
    let disk = store.lock().unwrap();
    let begun = Instant::now();
    friends.take_in(&memory(&remembering(&[(x, &[a])])), now);
    friends.save_if_due(now);
    friends.take_in(&memory(&remembering(&[(x, &[a, b])])), now);
    friends.save_if_due(now);
    // Nobody else lets go of the disk: had it been waited for, this would not get here.
    assert!(!friends.finish());
    assert!(begun.elapsed() < PATIENCE, "{:?}", begun.elapsed());
    assert!(read(dir.path()).is_none());
    drop(disk);
    // The first save goes on, and what has come since is written after it.
    friends.hear(PATIENCE);
    assert_eq!(friends_in(dir.path(), x), sorted([a]));
    let disk = store.lock().unwrap();
    friends.save_if_due(now);
    drop(friends);
    assert!(!is_free(), "somebody still writes there");
    drop(disk);
    let deadline = Instant::now() + PATIENCE;
    while !is_free() {
        assert!(Instant::now() < deadline, "the folder stays locked");
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(friends_in(dir.path(), x), sorted([a, b]));
}

#[test]
fn a_save_that_fails_is_tried_again_with_the_next_change_and_at_the_end() {
    let dir = tempdir().unwrap();
    let (x, now) = (a_network(), Instant::now());
    let [a, b] = [(); 2].map(|()| PeerId::random());
    let mut friends = open(&dir, &[x], now);
    // No file can take its place.
    let in_the_way = dir.path().join(FILE);
    fs::create_dir(&in_the_way).unwrap();
    friends.take_in(&memory(&remembering(&[(x, &[a])])), now);
    assert!(saves(&mut friends, now));
    assert!(!saves(&mut friends, now + SAVE_EVERY * 10), "it would fail for ever");
    fs::remove_dir(&in_the_way).unwrap();
    friends.take_in(&memory(&remembering(&[(x, &[a, b])])), now);
    assert!(saves(&mut friends, now));
    assert_eq!(friends_in(dir.path(), x), sorted([a, b]));

    fs::remove_file(&in_the_way).unwrap();
    fs::create_dir(&in_the_way).unwrap();
    friends.take_in(&memory(&remembering(&[(x, &[])])), now);
    assert!(friends.finish());
    fs::remove_dir(&in_the_way).unwrap();
    assert!(friends.finish());
    assert_eq!(friends_in(dir.path(), x), sorted([]));
}

#[test]
fn what_is_owed_is_written_by_whoever_has_the_folder_next() {
    let dir = tempdir().unwrap();
    let (x, y, now) = (a_network(), a_network(), Instant::now());
    let [a, b, c] = [(); 3].map(|()| PeerId::random());
    let (file, away) = (dir.path().join(FILE), dir.path().join("away"));
    // A new friend in x comes, and y is left, while the file cannot be written.
    let owing = || {
        write(dir.path(), &remembering(&[(x, &[a]), (y, &[c])]));
        let mut friends = open(&dir, &[x, y], now);
        fs::rename(&file, &away).unwrap();
        fs::create_dir(&file).unwrap();
        friends.take_in(&memory(&remembering(&[(x, &[a, b]), (y, &[c])])), now);
        friends.keep_only(&[x].into(), now);
        assert!(friends.finish(), "nobody writes");
        let owed = friends.let_go();
        assert!(owed.is_some() && FileLock::take(&dir.path().join("a.lock")).is_ok());
        owed
    };
    let let_write = || {
        fs::remove_dir(&file).unwrap();
        fs::rename(&away, &file).unwrap();
    };
    // It still cannot be, which costs nothing.
    let mut friends = open_again(&dir, &[x], owing(), now);
    assert!(friends.finish());
    let owed = friends.let_go();
    let_write();
    let mut friends = open_again(&dir, &[x], owed, now);
    assert!(friends.finish());
    assert!(friends.let_go().is_none());
    assert_eq!(friends_in(dir.path(), x), sorted([a, b]));
    assert_eq!(friends_in(dir.path(), y), None);

    // Another copy of the app has had the folder since, and knows better.
    let owed = owing();
    let_write();
    write(dir.path(), &remembering(&[(x, &[c]), (y, &[c])]));
    let mut friends = open_again(&dir, &[x], owed, now);
    assert!(friends.finish());
    assert!(friends.let_go().is_none());
    assert_eq!(friends_in(dir.path(), x), sorted([c]));
    assert_eq!(friends_in(dir.path(), y), None);
}

#[test]
fn before_a_node_is_ended_a_save_under_way_is_followed_by_the_one_that_is_due() {
    let dir = tempdir().unwrap();
    let (x, now) = (a_network(), Instant::now());
    let mut friends = open(&dir, &[x], now);
    let store = friends.disk();
    let disk = store.lock().unwrap();
    friends.take_in(&memory(&remembering(&[(x, &[PeerId::random()])])), now);
    friends.save_if_due(now);
    friends.keep_only(&HashSet::new(), now);
    drop(disk);
    friends.save_first(now);
    assert!(friends.save_at.is_none(), "it is still to come");
    friends.hear(PATIENCE);
    assert_eq!(friends_in(dir.path(), x), None);
    assert!(read(dir.path()).is_some());
}
