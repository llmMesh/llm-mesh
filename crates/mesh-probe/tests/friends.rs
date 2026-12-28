//! What is kept in the folder of `--dir` from one run to the next, with real nodes on a private network
//! on 127.0.0.1.

// The program is no library, so its parts are taken in here.
#[path = "../src/friends.rs"]
mod friends;
#[allow(dead_code)] // the program uses more of it
#[path = "../src/report.rs"]
mod report;
#[allow(dead_code)]
#[path = "../src/session.rs"]
mod session;

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use mesh_net::{Identity, InviteCode, Memory, NetworkId, Options, TestNet, start};

use friends::Friends;
use report::{Lines, Report};
use session::Session;

/// How long two members may take to find each other.
const MEETING: Duration = Duration::from_secs(60);

/// A folder under `target`, removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let name = format!("friends-{}-{name}", std::process::id());
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.0).unwrap();
        let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<_> = names.collect();
        names.sort();
        names
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn load(dir: &Path, network: NetworkId) -> (Friends, &'static str) {
    Friends::load(dir, network, Instant::now())
}

/// Runs a node in `dir` as `run` does, until it and the other one have each verified a member, of whom
/// `left` still have to.
fn run(net: &TestNet, code: &InviteCode, dir: &Path, left: &AtomicUsize) -> Seen {
    let (identity, _) = Identity::load_or_create(dir).unwrap();
    let mut options = Options::on_test_net(identity, net);
    let network = code.network_id();
    let (friends, _) = load(dir, network);
    options.ports = friends.kept().ports;
    options.relay = friends.kept().relay.clone();
    let remembered = friends.list().to_vec();
    let mut report = Report::knowing(remembered.iter().map(|friend| friend.peer_id));
    let node = start(options).unwrap();
    node.join(code.clone(), remembered);

    let written = Arc::<Mutex<Vec<String>>>::default();
    let writes = written.clone();
    let lines = Lines::new(Instant::now(), move |line| {
        writes.lock().unwrap().push(line.into());
        true
    });
    let friends = Mutex::new(friends);
    let session = Session {
        node: &node,
        network,
        name: "a tool",
        lines: &lines,
        friends: Some(&friends),
        stop: &AtomicBool::new(false),
        hold: Some(MEETING),
    };
    let has_met = Cell::new(false);
    let reason = session.follow(&mut report, || {
        let lines = written.lock().unwrap();
        if !has_met.get() && lines.iter().any(|line| line.contains(" state=verified ")) {
            has_met.set(true);
            left.fetch_sub(1, SeqCst);
        }
        left.load(SeqCst) == 0
    });
    // It was saved when the friend was new, and not only at the end.
    let saved_early = load(dir, network).0.list().len();
    let last = node.shutdown();
    friends.into_inner().unwrap().end(&last, true).unwrap();
    let lines = written.lock().unwrap().clone();
    assert_eq!(reason, "done", "{lines:#?}");
    let summary = report.summary();
    Seen {
        summary,
        saved_early,
    }
}

struct Seen {
    summary: Vec<String>,
    saved_early: usize,
}

#[test]
fn two_that_run_again_meet_from_memory_while_no_server_knows_them() {
    let net = TestNet::start(3);
    let code = InviteCode::generate();
    let folders = ["a", "b"].map(Folder::new);
    let run_both = || {
        let left = AtomicUsize::new(folders.len());
        thread::scope(|scope| {
            let runs = folders.each_ref().map(|folder| {
                let (net, code, left) = (&net, &code, &left);
                scope.spawn(move || run(net, code, &folder.0, left))
            });
            runs.map(|run| run.join().unwrap())
        })
    };
    let member = |seen: &Seen| {
        let mut lines = seen.summary.iter();
        let line = lines.find(|line| line.starts_with("SUMMARY member"));
        line.expect("a member").clone()
    };
    for seen in run_both() {
        assert!(member(&seen).contains(" memory=no "), "{}", member(&seen));
        assert_eq!(seen.saved_early, 1);
    }
    net.forget_announcements();
    // The one that ends first is away for the other by then.
    let again = run_both();
    for seen in &again {
        assert!(member(seen).contains(" memory=met "), "{:#?}", seen.summary);
    }
    for folder in &folders {
        assert_eq!(folder.names(), ["friends.json", "identity.key"]);
    }
}

fn read(folder: &Folder) -> Memory {
    Memory::read(&fs::read(folder.0.join("friends.json")).unwrap()).unwrap()
}

#[test]
fn a_file_is_kept_for_other_networks_and_set_aside_if_it_is_of_no_use() {
    let folder = Folder::new("file");
    let [x, y] = [(); 2].map(|()| InviteCode::generate().network_id());
    let now = std::time::SystemTime::now();
    let now = now.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let peer = Identity::load_or_create(&folder.0).unwrap().0.peer_id();
    let friend = format!(r#"[{{"peer":"{peer}","last_met":{now},"said":[],"reached":null}}]"#);
    let file = format!(
        r#"{{"version":1,"ports":{{"udp":4321,"tcp":null}},"relay":null,"networks":{{"{x}":{friend},"{y}":{friend}}}}}"#
    );
    let path = folder.0.join("friends.json");
    fs::write(&path, &file).unwrap();
    let (friends, what) = load(&folder.0, x);
    assert_eq!((what, friends.list().len()), ("loaded", 1));
    assert_eq!(friends.kept().ports.udp, Some(4321));
    // A node that has left its network says nothing of it at its end.
    friends.end(&Memory::default(), true).unwrap();
    assert_eq!(read(&folder).networks.into_keys().collect::<Vec<_>>(), [y]);

    fs::write(&path, &file[1..]).unwrap();
    let (friends, what) = load(&folder.0, x);
    assert_eq!((what, friends.list().len()), ("set_aside", 0));
    assert_eq!(
        fs::read_to_string(folder.0.join("friends.json.bad")).unwrap(),
        file[1..]
    );
    assert_eq!(load(&folder.0, x).1, "missing");
    // Where the file cannot be written that is told.
    fs::create_dir(&path).unwrap();
    assert!(friends.end(&Memory::default(), true).is_err());
}

/// A memory with this friend in `network`, met at `last_met`, and with this port and this relay.
fn memory(
    network: NetworkId,
    friend: &str,
    last_met: u64,
    udp: Option<u16>,
    relay: Option<&str>,
) -> Memory {
    let udp = udp.map_or("null".into(), |port| port.to_string());
    let relay = relay.map_or("null".into(), |peer| {
        format!(r#"{{"peer":"{peer}","address":"/ip4/127.0.0.1/tcp/4001"}}"#)
    });
    let friend = format!(r#"{{"peer":"{friend}","last_met":{last_met},"said":[],"reached":null}}"#);
    let ports = format!(r#"{{"udp":{udp},"tcp":null}}"#);
    let file = format!(
        r#"{{"version":1,"ports":{ports},"relay":{relay},"networks":{{"{network}":[{friend}]}}}}"#
    );
    Memory::read(file.as_bytes()).unwrap()
}

fn a_peer(folder: &Folder, name: &str) -> String {
    let (identity, _) = Identity::load_or_create(&folder.0.join(name)).unwrap();
    identity.peer_id().to_string()
}

#[test]
fn a_run_that_is_killed_has_kept_its_ports_and_its_relay() {
    let folder = Folder::new("killed");
    let network = InviteCode::generate().network_id();
    let [friend, relay] = ["friend", "relay"].map(|name| a_peer(&folder, name));
    let now = Instant::now();
    let (mut friends, _) = load(&folder.0, network);
    let of = |udp, relay| memory(network, &friend, 2_000_000_000, udp, relay);
    friends.take_in(&of(Some(4321), Some(&relay)), now).unwrap();
    assert!(read(&folder) == of(Some(4321), Some(&relay)));
    // A node begins without any, and they alone are no reason to save at once.
    friends.take_in(&of(None, None), now).unwrap();
    friends.take_in(&of(Some(4322), None), now).unwrap();
    assert_eq!(read(&folder).ports.udp, Some(4321));
    let later = now + Duration::from_secs(61);
    friends.take_in(&of(None, None), later).unwrap();
    assert!(read(&folder) == of(Some(4322), Some(&relay)));
}

#[test]
fn a_file_that_cannot_be_moved_away_is_never_written_over() {
    let folder = Folder::new("unusable");
    let network = InviteCode::generate().network_id();
    let path = folder.0.join("friends.json");
    fs::write(&path, "{ not json").unwrap();
    // No file can take the place of a folder that has something in it.
    fs::create_dir_all(folder.0.join("friends.json.bad/a")).unwrap();
    let (mut friends, what) = load(&folder.0, network);
    assert_eq!((what, friends.list().len()), ("unusable", 0));
    let friend = a_peer(&folder, "friend");
    let known = memory(network, &friend, 2_000_000_000, None, None);
    assert!(friends.take_in(&known, Instant::now()).is_err());
    assert!(friends.end(&known, true).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "{ not json");
}

#[test]
fn a_file_that_is_far_too_large_is_of_no_use() {
    let folder = Folder::new("large");
    let network = InviteCode::generate().network_id();
    let mut file = Memory::default().written();
    file.resize(2 * 1024 * 1024, b' ');
    fs::write(folder.0.join("friends.json"), file).unwrap();
    assert_eq!(load(&folder.0, network).1, "set_aside");
}

/// Without a friend nobody can have come through it.
#[test]
fn a_relay_is_only_forgotten_after_a_run_with_a_friend() {
    let folder = Folder::new("relay");
    let network = InviteCode::generate().network_id();
    let [friend, relay] = ["friend", "relay"].map(|name| a_peer(&folder, name));
    let of = |last_met, relay| memory(network, &friend, last_met, None, relay);
    let known = of(2_000_000_000, Some(&relay));
    for (last_met, is_clean, stays) in [
        (2_000_000_000, true, true),
        (2_000_000_001, false, true),
        (2_000_000_001, true, false),
    ] {
        fs::write(folder.0.join("friends.json"), known.written()).unwrap();
        let (friends, _) = load(&folder.0, network);
        friends.end(&of(last_met, None), is_clean).unwrap();
        let has_relay = read(&folder).relay.is_some();
        assert_eq!(has_relay, stays, "{last_met} {is_clean}");
    }
}
