//! The node's life with real nodes, on a private network on 127.0.0.1.

use std::fmt;
use std::panic::resume_unwind;
use std::sync::LazyLock;
use std::sync::mpsc::{self, Receiver, Sender};
use std::task::{Context, Wake, Waker};

use mesh_net::wire::PeerStatus;
use mesh_net::{Link, MemberState, TestNet};
use tempfile::{TempDir, tempdir};
use tokio::runtime;

use super::*;
use crate::network::friends::tests::{friends_in, read, remembering, write};
use crate::proxy::{
    self, Limits, Member, MembersCell, OwnStatus, PeerNews, ServingCell, Wiring,
};
use crate::whole_machines::CHILDREN;

/// The way to a machine that there is not, through a relay that is not at port 1 of this computer.
const NOBODY: &str = "040G2081040G2081040G2081040G2081040G2081040G2081040G208BFW000080041G\
                      60R30C1G60R30C1G60R30C1G60R30C1G60R30C1G60R30C1G6J781AX0";

/// How long a test waits for something that needs no other machine.
const PATIENCE: Duration = Duration::from_secs(20);
/// How long it waits for two machines to find each other.
const MEETING: Duration = Duration::from_secs(60);

/// For all tests of this program: options are made by a plain function, which holds nothing.
static NET: LazyLock<TestNet> = LazyLock::new(|| TestNet::start(3));

/// Leaves out port mapping, whatever is asked for: no test talks to the router.
fn on_test_net(identity: Identity, with: StartWith) -> Options {
    let mut options = Options::on_test_net(identity, &NET);
    (options.ports, options.relay) = (with.ports, with.relay);
    options
}

/// Members only ever reach each other over a relay.
fn relayed(identity: Identity, with: StartWith) -> Options {
    let mut options = on_test_net(identity, with);
    options.test.no_lan = true;
    options
}

/// What the network thread did, in order.
enum Seen {
    Started(PeerId),
    Status(Arc<Status>),
    /// Whether the folder was free by then.
    Stopped { free: bool },
    Failed { problem: NodeProblem, free: bool },
    Linked(PeersLink),
    /// Whether the folder was free by then, which it must not be: this comes first.
    Unlinked { free: bool },
}

impl fmt::Debug for Seen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Started(peer) => write!(f, "Started({peer})"),
            Self::Status(status) => write!(f, "Status({:?})", ids(status)),
            Self::Stopped { free } => write!(f, "Stopped(free: {free})"),
            Self::Failed { problem, free } => write!(f, "Failed({problem:?}, free: {free})"),
            Self::Linked(_) => f.write_str("Linked"),
            Self::Unlinked { free: false } => f.write_str("Unlinked"),
            Self::Unlinked { free: true } => f.write_str("Unlinked too late"),
        }
    }
}

fn ids(status: &Status) -> Vec<NetworkId> {
    let mut ids: Vec<_> = status.networks.iter().map(|network| network.id).collect();
    ids.sort();
    ids
}

fn sorted<const N: usize>(codes: [&InviteCode; N]) -> Vec<NetworkId> {
    let mut ids = codes.map(InviteCode::network_id).to_vec();
    ids.sort();
    ids
}

fn is_free(dir: &Path) -> bool {
    lock_folder(dir).is_ok()
}

/// A life whose links are taken down instead of made.
struct Rig {
    control: Control,
    seen: Receiver<Seen>,
    /// All of it but the statuses.
    log: Vec<Seen>,
    last: Option<Arc<Status>>,
    /// One for each node that was started, with the setting it was started with.
    nodes: Receiver<(bool, Streams)>,
}

impl Rig {
    fn new(dir: &Path) -> Self {
        Self::starting(dir, |identity, with| {
            mesh_net::start(on_test_net(identity, with))
        })
    }

    fn starting(
        dir: &Path,
        start: impl Fn(Identity, StartWith) -> Result<Handle, StartError> + Send + 'static,
    ) -> Self {
        Self::with(dir, start, |_| {})
    }

    /// `also` is called with each piece of news, after it was taken down.
    fn with(
        dir: &Path,
        start: impl Fn(Identity, StartWith) -> Result<Handle, StartError> + Send + 'static,
        also: impl Fn(NodeNews) + Send + Sync + 'static,
    ) -> Self {
        let (sender, seen) = mpsc::channel();
        let (started, nodes) = mpsc::channel();
        let (linked, path) = (sender.clone(), dir.to_path_buf());
        let folder = path.clone();
        let control = Control::new(Surroundings {
            dir: dir.into(),
            start: Box::new(move |identity, with| {
                let port_mapping = with.port_mapping;
                let handle = start(identity, with)?;
                started.send((port_mapping, handle.streams())).ok();
                Ok(handle)
            }),
            link: Box::new(move |link| {
                let unlinked = || Seen::Unlinked { free: is_free(&folder) };
                linked.send(link.map_or_else(unlinked, Seen::Linked)).ok();
            }),
            news: Arc::new(move |news| {
                take_down(&news, &path, &sender);
                also(news);
            }),
            // So that what was saved at an end is in the file by the time that the end is told.
            saved_within: PATIENCE,
        });
        Self { control, seen, log: Vec::new(), last: None, nodes }
    }

    fn run<const N: usize>(&self, networks: [&InviteCode; N]) {
        self.control.run(memberships(networks), false);
    }

    /// Joins as whoever was sent an invitation that says `way`.
    fn run_invited(&self, before: &[&InviteCode], network: &InviteCode, way: &Way) {
        let before = before.iter().map(|code| (*code).clone().into());
        let invited = Membership { code: network.clone(), inviter: Some(way.clone()) };
        self.control.run(before.chain([invited]).collect(), false);
    }

    /// Takes in what happens until something is `wanted`.
    #[track_caller]
    fn wait_for<T>(
        &mut self,
        what: &str,
        within: Duration,
        mut wanted: impl FnMut(&Seen) -> Option<T>,
    ) -> T {
        let deadline = Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(seen) = self.seen.recv_timeout(left) else {
                panic!("not in time: {what}; {:?}; last status: {:#?}", self.log, self.last);
            };
            let found = wanted(&seen);
            match seen {
                Seen::Status(status) => self.last = Some(status),
                other => self.log.push(other),
            }
            if let Some(found) = found {
                return found;
            }
        }
    }

    #[track_caller]
    fn wait_started(&mut self) -> PeerId {
        self.wait_for("a start", PATIENCE, |seen| match seen {
            Seen::Started(peer) => Some(*peer),
            _ => None,
        })
    }

    #[track_caller]
    fn wait_stopped(&mut self) {
        let free = self.wait_for("the end", PATIENCE, |seen| match seen {
            Seen::Stopped { free } => Some(*free),
            _ => None,
        });
        assert!(free, "the folder is still locked");
        self.assert_silent();
    }

    #[track_caller]
    fn wait_failed(&mut self) -> NodeProblem {
        let (problem, free) = self.wait_for("a failure", PATIENCE, |seen| match seen {
            Seen::Failed { problem, free } => Some((*problem, *free)),
            _ => None,
        });
        assert_eq!(free, problem != NodeProblem::InUse);
        self.assert_silent();
        problem
    }

    /// The same for a start that a node of its own that hangs is in the way of.
    #[track_caller]
    fn wait_failed_behind_a_late_one(&mut self) {
        let failed = self.wait_for("a failure", PATIENCE, |seen| match seen {
            Seen::Failed { problem, free } => Some((*problem, *free)),
            _ => None,
        });
        assert_eq!(failed, (NodeProblem::Start, false), "no other copy has the folder");
        self.assert_silent();
    }

    #[track_caller]
    fn wait_status(&mut self, what: &str, within: Duration, ok: impl Fn(&Status) -> bool) {
        self.wait_for(what, within, |seen| match seen {
            Seen::Status(status) => ok(status).then_some(()),
            _ => None,
        });
    }

    #[track_caller]
    fn wait_networks<const N: usize>(&mut self, networks: [&InviteCode; N]) {
        let wanted = sorted(networks);
        self.wait_status(&format!("in {wanted:?}"), PATIENCE, |status| ids(status) == wanted);
    }

    /// Nothing more comes, and nothing is started, until there is an order.
    #[track_caller]
    fn assert_silent(&mut self) {
        let more = self.seen.recv_timeout(Duration::from_millis(400));
        assert!(more.is_err(), "{:?} after {:?}", more.unwrap(), self.log);
    }

    /// The log so far, which is then empty.
    fn take_log(&mut self) -> Vec<String> {
        let name = |seen: Seen| format!("{seen:?}").split('(').next().unwrap().to_string();
        self.log.drain(..).map(name).collect()
    }

    /// The way to the members that the proxy was given last.
    fn peers(&self) -> Arc<dyn Peers> {
        let mut links = self.log.iter().rev().filter_map(|seen| match seen {
            Seen::Linked(link) => Some(link.peers.clone()),
            _ => None,
        });
        links.next().expect("a link")
    }
}

fn memberships<const N: usize>(networks: [&InviteCode; N]) -> Vec<Membership> {
    networks.map(|code| code.clone().into()).into()
}

/// All but the ways, which come whenever a relay does.
fn take_down(news: &NodeNews, dir: &Path, sender: &Sender<Seen>) {
    let seen = match news {
        NodeNews::Started { peer } => Seen::Started(*peer),
        NodeNews::Status(status) => Seen::Status(status.clone()),
        NodeNews::Way(_) => return,
        NodeNews::Stopped => Seen::Stopped { free: is_free(dir) },
        NodeNews::Failed(problem) => Seen::Failed { problem: *problem, free: is_free(dir) },
    };
    sender.send(seen).ok();
}

fn code() -> InviteCode {
    InviteCode::generate()
}

/// Runs `work` as the proxy's thread would.
fn block_on<T>(work: impl Future<Output = T>) -> T {
    runtime::Builder::new_current_thread().enable_time().build().unwrap().block_on(work)
}

fn member_in(status: &Status, network: NetworkId, peer: PeerId) -> Option<(MemberState, Link)> {
    let network = status.networks.iter().find(|one| one.id == network)?;
    let member = network.members.iter().find(|member| member.peer_id == peer)?;
    Some((member.state, member.link))
}

fn is_verified(status: &Status, network: &InviteCode, peer: PeerId) -> bool {
    let member = member_in(status, network.network_id(), peer);
    member.is_some_and(|(state, _)| state == MemberState::Verified)
}

#[test]
fn without_a_network_nothing_is_touched() {
    let temp = tempdir().unwrap();
    let dir = temp.path().join("settings");
    let mut rig = Rig::new(&dir);
    rig.run([]);
    rig.assert_silent();
    rig.control.stop();
    rig.assert_silent();
    assert!(rig.nodes.try_recv().is_err());
    assert!(!dir.exists());
}

#[test]
fn networks_are_joined_and_left_without_a_restart() {
    let dir = tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    let [x, y] = [code(), code()];
    rig.run([&x]);
    let me = rig.wait_started();
    let (identity, _) = Identity::load_or_create(dir.path()).unwrap();
    assert_eq!(identity.peer_id(), me);
    assert!(!is_free(dir.path()));
    rig.wait_networks([&x]);
    rig.run([&x, &y]);
    rig.wait_networks([&x, &y]);
    // The same again, in another order and one of them twice.
    rig.run([&y, &x, &y]);
    rig.run([&y]);
    rig.wait_networks([&y]);
    assert_eq!(rig.take_log(), ["Linked", "Started"]);
    rig.run([]);
    rig.wait_stopped();
    assert_eq!(rig.take_log(), ["Unlinked", "Stopped"]);
    assert_eq!(rig.nodes.try_iter().count(), 1);
    // It is the same machine the next time.
    rig.run([&x]);
    assert_eq!(rig.wait_started(), me);
}

#[test]
fn statuses_come_once_each_and_after_the_start() {
    let dir = tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    let x = code();
    rig.run([&x]);
    rig.wait_status("the first one", PATIENCE, |_| true);
    assert_eq!(rig.take_log(), ["Linked", "Started"]);
    for _ in 0..3 {
        let before = rig.last.as_ref().unwrap().revision;
        rig.wait_status("a later one", PATIENCE, |status| {
            assert!(status.revision > before);
            true
        });
        // An order that changes nothing does not have them begin again.
        rig.run([&x]);
    }
}

#[test]
fn the_same_code_twice_counts_once() {
    let dir = tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    let x = code();
    rig.run([&x, &x]);
    rig.wait_networks([&x]);
    assert_eq!(rig.take_log(), ["Linked", "Started"]);
}

#[test]
fn another_port_mapping_is_a_restart_that_members_take_for_an_absence() {
    let [here, there] = [(); 2].map(|()| tempdir().unwrap());
    let [mut a, mut b] = [&here, &there].map(|dir| Rig::new(dir.path()));
    let [x, y] = [code(), code()];
    a.run([&x, &y]);
    b.run([&x, &y]);
    let (a_id, b_id) = (a.wait_started(), b.wait_started());
    for (rig, other) in [(&mut a, b_id), (&mut b, a_id)] {
        rig.wait_status("both verified", MEETING, |status| {
            [&x, &y].iter().all(|network| is_verified(status, network, other))
        });
    }
    // y is left at the same time, and that is told.
    a.control.run(memberships([&x]), true);
    let has_not_left_x = |status: &Status| {
        let in_x = member_in(status, x.network_id(), a_id);
        assert!(in_x.is_some(), "a machine that restarts has not left: {status:#?}");
    };
    b.wait_status("a has left y", PATIENCE, |status| {
        has_not_left_x(status);
        member_in(status, y.network_id(), a_id).is_none()
    });
    assert_eq!(a.wait_started(), a_id);
    a.wait_status("b verified in x alone, after the restart", MEETING, |status| {
        ids(status) == sorted([&x]) && is_verified(status, &x, b_id)
    });
    for seen in b.seen.try_iter() {
        let Seen::Status(status) = seen else { panic!("{seen:?}") };
        has_not_left_x(&status);
    }
    assert_eq!(a.take_log(), ["Linked", "Started", "Unlinked", "Stopped", "Linked", "Started"]);
    let settings: Vec<_> = a.nodes.try_iter().map(|(port_mapping, _)| port_mapping).collect();
    assert_eq!(settings, [false, true]);
}

#[test]
fn members_are_told_when_the_last_network_is_left_but_not_when_the_app_ends() {
    let dirs = [(); 3].map(|()| tempdir().unwrap());
    let [mut leaver, mut ender, mut stays] = dirs.each_ref().map(|dir| Rig::new(dir.path()));
    let x = code();
    let [leaver_id, ender_id, _] = [&mut leaver, &mut ender, &mut stays].map(|rig| {
        rig.run([&x]);
        rig.wait_started()
    });
    stays.wait_status("both verified", MEETING, |status| {
        [leaver_id, ender_id].iter().all(|peer| is_verified(status, &x, *peer))
    });
    // Also if the app ends right after.
    leaver.run([]);
    leaver.control.stop();
    leaver.wait_stopped();
    ender.control.stop();
    ender.wait_stopped();
    stays.wait_status("one has left, the other is away", MEETING, |status| {
        let is_listed = |peer| member_in(status, x.network_id(), peer).is_some();
        assert!(is_listed(ender_id), "{status:#?}");
        !is_listed(leaver_id) && !is_verified(status, &x, ender_id)
    });
}

#[test]
fn a_second_copy_does_not_get_the_folder() {
    let dir = tempdir().unwrap();
    let [mut first, mut second] = [(); 2].map(|()| Rig::new(dir.path()));
    let x = code();
    first.run([&x]);
    let me = first.wait_started();
    second.run([&x]);
    assert_eq!(second.wait_failed(), NodeProblem::InUse);
    first.run([]);
    first.wait_stopped();
    // Only once it is asked to.
    second.assert_silent();
    second.run([&x]);
    assert_eq!(second.wait_started(), me);
    assert_eq!(second.take_log(), ["Failed", "Linked", "Started"]);
}

#[test]
fn a_copy_that_does_not_get_the_folder_makes_no_identity() {
    let dir = tempdir().unwrap();
    let lock = lock_folder(dir.path()).unwrap();
    let mut rig = Rig::new(dir.path());
    rig.run([&code()]);
    assert_eq!(rig.wait_failed(), NodeProblem::InUse);
    assert!(!dir.path().join("identity.key").exists());
    drop(lock);
}

#[test]
fn a_folder_that_cannot_be_used_is_a_problem_of_the_identity() {
    let temp = tempdir().unwrap();
    let file = temp.path().join("file");
    std::fs::write(&file, "").unwrap();
    let mut rig = Rig::new(&file.join("settings"));
    rig.run([&code()]);
    let problem = rig.wait_for("a failure", PATIENCE, |seen| match seen {
        Seen::Failed { problem, .. } => Some(*problem),
        _ => None,
    });
    assert_eq!(problem, NodeProblem::Identity);

    // No file for the lock: then the identity is left alone.
    let dir = temp.path().join("settings");
    std::fs::create_dir_all(dir.join(LOCK_FILE)).unwrap();
    let mut rig = Rig::new(&dir);
    let x = code();
    rig.run([&x]);
    let problem = rig.wait_for("a failure", PATIENCE, |seen| match seen {
        Seen::Failed { problem, .. } => Some(*problem),
        _ => None,
    });
    assert_eq!(problem, NodeProblem::Identity);
    assert!(!dir.join("identity.key").exists());
    std::fs::remove_dir(dir.join(LOCK_FILE)).unwrap();
    rig.run([&x]);
    rig.wait_started();

    // An identity that cannot be read.
    let dir = tempdir().unwrap();
    std::fs::create_dir(dir.path().join("identity.key")).unwrap();
    let mut rig = Rig::new(dir.path());
    rig.run([&x]);
    assert_eq!(rig.wait_failed(), NodeProblem::Identity);
}

#[test]
fn a_failed_start_is_tried_again_with_the_next_order_only() {
    let dir = tempdir().unwrap();
    let fails = Mutex::new(true);
    let mut rig = Rig::starting(dir.path(), move |identity, with| {
        if std::mem::replace(&mut *fails.lock().unwrap(), false) {
            return Err(StartError::Thread(std::io::Error::other("a test")));
        }
        mesh_net::start(on_test_net(identity, with))
    });
    let x = code();
    rig.run([&x]);
    assert_eq!(rig.wait_failed(), NodeProblem::Start);
    // Nothing runs, so there is nothing to stop.
    rig.run([]);
    rig.assert_silent();
    rig.run([&x]);
    rig.wait_networks([&x]);
    assert_eq!(rig.take_log(), ["Failed", "Linked", "Started"]);
}

#[test]
fn a_node_that_ends_by_itself_is_told_and_can_be_started_again() {
    let dir = tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    let x = code();
    rig.run([&x]);
    let me = rig.wait_started();
    let (_, node) = rig.nodes.recv().unwrap();
    node.break_node();
    assert_eq!(rig.wait_failed(), NodeProblem::Ended);
    assert_eq!(rig.take_log(), ["Linked", "Started", "Unlinked", "Failed"]);
    rig.run([&x]);
    assert_eq!(rig.wait_started(), me);
    rig.wait_networks([&x]);
}

#[test]
fn an_order_given_before_the_end_of_the_node_was_told_starts_another() {
    let dir = tempdir().unwrap();
    // The thread is kept at the second status. After the first it would look at the node before it
    // looks for an order.
    let (let_go, held) = mpsc::channel::<()>();
    let_go.send(()).unwrap();
    let held = Mutex::new(held);
    let start = |identity, with| mesh_net::start(on_test_net(identity, with));
    let mut rig = Rig::with(dir.path(), start, move |news| {
        if let NodeNews::Status(_) = news {
            held.lock().unwrap().recv().ok();
        }
    });
    let x = code();
    rig.run([&x]);
    for which in ["the first status", "the second"] {
        rig.wait_status(which, PATIENCE, |_| true);
    }
    let (_, node) = rig.nodes.recv().unwrap();
    node.break_node();
    let deadline = Instant::now() + PATIENCE;
    while block_on(node.open(PeerId::random(), Need::Any)).unwrap_err() != OpenError::Stopped {
        assert!(Instant::now() < deadline, "the node does not end");
    }
    // Its streams end right before it does.
    thread::sleep(Duration::from_millis(200));
    rig.run([&x]);
    drop(let_go);
    rig.wait_networks([&x]);
    assert_eq!(
        rig.take_log(),
        ["Linked", "Started", "Unlinked", "Failed", "Linked", "Started"]
    );
}

#[test]
fn a_panic_while_a_node_starts_is_the_end_of_that_start() {
    let dir = tempdir().unwrap();
    let panics = Mutex::new(true);
    let mut rig = Rig::starting(dir.path(), move |identity, with| {
        let handle = mesh_net::start(on_test_net(identity, with));
        let panics = std::mem::replace(&mut *panics.lock().unwrap(), false);
        // Without the panic hook, so the test output stays clean.
        if panics { resume_unwind(Box::new(())) } else { handle }
    });
    let x = code();
    rig.run([&x]);
    assert_eq!(rig.wait_failed(), NodeProblem::Ended);
    rig.run([&x]);
    rig.wait_networks([&x]);
    assert_eq!(rig.take_log(), ["Failed", "Linked", "Started"]);
}

#[test]
fn a_panic_while_a_node_runs_is_the_end_of_the_node() {
    let dir = tempdir().unwrap();
    let panics = Mutex::new(2);
    let start = |identity, with| mesh_net::start(on_test_net(identity, with));
    // First at a status, and then while that is being told.
    let mut rig = Rig::with(dir.path(), start, move |news| {
        if let NodeNews::Status(_) | NodeNews::Failed(_) = news {
            let mut left = panics.lock().unwrap();
            if *left > 0 {
                *left -= 1;
                drop(left);
                resume_unwind(Box::new(()));
            }
        }
    });
    let x = code();
    rig.run([&x]);
    assert_eq!(rig.wait_failed(), NodeProblem::Ended);
    assert_eq!(rig.take_log(), ["Linked", "Started", "Unlinked", "Failed"]);
    let (_, node) = rig.nodes.recv().unwrap();
    let error = block_on(node.open(PeerId::random(), Need::Any)).unwrap_err();
    assert_eq!(error, OpenError::Stopped);
    rig.run([&x]);
    rig.wait_networks([&x]);
}

/// A start that waits until it is told to go on. The other ends say when one has begun, and let it
/// go on.
fn held_start() -> (
    impl Fn(Identity, StartWith) -> Result<Handle, StartError> + Send + 'static,
    Receiver<()>,
    Sender<()>,
) {
    let (begun, has_begun) = mpsc::channel();
    let (go_on, goes_on) = mpsc::channel::<()>();
    let start = move |identity, with| {
        begun.send(()).ok();
        // An error if the test has let go of it, which is as good.
        goes_on.recv().ok();
        mesh_net::start(on_test_net(identity, with))
    };
    (start, has_begun, go_on)
}

#[test]
fn of_the_orders_that_come_during_a_start_the_newest_counts() {
    let dir = tempdir().unwrap();
    let (start, has_begun, go_on) = held_start();
    let mut rig = Rig::starting(dir.path(), start);
    let [x, y, z] = [code(), code(), code()];
    rig.run([&x]);
    has_begun.recv_timeout(PATIENCE).unwrap();
    let before = Instant::now();
    rig.run([&z]);
    rig.control.run(memberships([&z]), true);
    rig.run([]);
    rig.run([&x, &y]);
    assert!(before.elapsed() < Duration::from_secs(1), "it does not return at once");
    go_on.send(()).unwrap();
    let wanted = sorted([&x, &y]);
    rig.wait_status("in x and y", PATIENCE, |status| {
        assert!(!ids(status).contains(&z.network_id()));
        ids(status) == wanted
    });
    assert_eq!(rig.take_log(), ["Linked", "Started"]);
    rig.run([]);
    rig.wait_stopped();

    // The last one may take back the one that is being followed.
    rig.run([&x]);
    has_begun.recv_timeout(PATIENCE).unwrap();
    rig.run([]);
    go_on.send(()).unwrap();
    rig.wait_stopped();
}

#[test]
fn the_end_of_the_app_stops_the_node() {
    let dir = tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    let x = code();
    rig.run([&x]);
    rig.wait_networks([&x]);
    assert!(rig.control.stop(), "the node did not end in time");
    assert!(is_free(dir.path()));
    rig.wait_stopped();
    assert_eq!(rig.take_log(), ["Linked", "Started", "Unlinked", "Stopped"]);
    let again = Instant::now();
    rig.control.stop();
    rig.run([&x]);
    rig.assert_silent();
    drop(rig);
    assert!(again.elapsed() < Duration::from_secs(2));
    assert!(is_free(dir.path()));
}

#[test]
fn dropping_the_control_stops_the_node() {
    let dir = tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    rig.run([&code()]);
    rig.wait_started();
    let (_, node) = rig.nodes.recv().unwrap();
    drop(rig);
    assert!(is_free(dir.path()));
    let error = block_on(node.open(PeerId::random(), Need::Any)).unwrap_err();
    assert_eq!(error, OpenError::Stopped);
}

#[test]
fn the_end_of_the_app_does_not_wait_for_a_start_that_hangs() {
    let dir = tempdir().unwrap();
    let (start, has_begun, go_on) = held_start();
    let mut rig = Rig::starting(dir.path(), start);
    rig.run([&code()]);
    has_begun.recv_timeout(PATIENCE).unwrap();
    let before = Instant::now();
    assert!(!rig.control.stop(), "said that the node ended in time");
    assert!(!rig.control.stop(), "said that it ended in time on the second look");
    let took = before.elapsed();
    assert!(took >= Duration::from_millis(4900), "{took:?}: it did not wait");
    assert!(took < Duration::from_millis(5900), "{took:?}");
    assert!(!is_free(dir.path()));
    // When it goes on after all, it ends in good order.
    drop(go_on);
    rig.wait_stopped();
}

#[test]
fn a_request_under_way_does_not_keep_the_node() {
    let dir = tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    let x = code();
    rig.run([&x]);
    rig.wait_started();
    let peers = rig.peers();
    let somebody = PeerId::random();
    // While it runs, too, it answers for itself.
    assert!(block_on(peers.open(somebody, true)).is_err());
    let asked = peers.open(somebody, true);
    rig.run([]);
    rig.wait_stopped();
    let (_, node) = rig.nodes.recv().unwrap();
    let error = block_on(node.open(somebody, Need::Any)).unwrap_err();
    assert_eq!(error, OpenError::Stopped);
    let before = Instant::now();
    assert!(block_on(asked).is_err());
    assert!(block_on(peers.open(somebody, false)).is_err());
    assert!(before.elapsed() < Duration::from_secs(1));
    // The folder can be used again while the old way to the members is still there.
    rig.run([&x]);
    rig.wait_networks([&x]);
    drop(peers);
}

/// Waits until `friends.json` is as it should be. The minute that a save may have to wait is longer.
#[track_caller]
fn wait_file(dir: &Path, what: &str, is_so: impl Fn(&Memory) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !read(dir).is_some_and(|memory| is_so(&memory)) {
        assert!(Instant::now() < deadline, "not in time: {what}; {:?}", read(dir));
        thread::sleep(Duration::from_millis(5));
    }
}

fn has(memory: &Memory, network: &InviteCode) -> bool {
    memory.networks.contains_key(&network.network_id())
}

#[test]
fn a_friend_is_in_the_file_from_the_first_proof_on_and_in_the_list_after_a_restart() {
    let [here, there] = [(); 2].map(|()| tempdir().unwrap());
    let [mut a, mut b] = [&here, &there].map(|dir| Rig::new(dir.path()));
    let x = code();
    let of_x = |dir: &TempDir| friends_in(dir.path(), x.network_id());
    let [_, b_id] = [&mut a, &mut b].map(|rig| {
        rig.run([&x]);
        rig.wait_started()
    });
    a.wait_status("b verified", MEETING, |status| is_verified(status, &x, b_id));
    wait_file(here.path(), "b", |_| of_x(&here) == Some(vec![b_id]));
    let first = read(here.path()).unwrap().networks[&x.network_id()][0].last_met;
    // It was connected until the end.
    let later = first + Duration::from_secs(2);
    while std::time::SystemTime::now() < later {
        thread::sleep(Duration::from_millis(20));
    }
    a.control.stop();
    a.wait_stopped();
    let last = read(here.path()).unwrap();
    assert!(last.networks[&x.network_id()][0].last_met >= later);
    assert!(last.ports.udp.is_some() && last.ports.tcp.is_some());
    b.control.stop();

    let (sender, started_with) = mpsc::channel();
    let mut a = Rig::starting(here.path(), move |identity, with| {
        sender.send((with.ports, with.relay.clone())).ok();
        mesh_net::start(on_test_net(identity, with))
    });
    a.run([&x]);
    assert!(started_with.recv_timeout(PATIENCE).unwrap() == (last.ports, last.relay));
    a.wait_status("in x", PATIENCE, |status| {
        let is_in_x = ids(status) == sorted([&x]);
        assert!(!is_in_x || member_in(status, x.network_id(), b_id).is_some(), "{status:#?}");
        is_in_x
    });
    assert_eq!(a.take_log(), ["Linked", "Started"]);
}

/// Whether whoever is in `network` by this status is with somebody there, and is so from the start.
#[track_caller]
fn has_somebody_in(status: &Status, network: &InviteCode) -> bool {
    let network = status.networks.iter().find(|one| one.id == network.network_id());
    let members = network.map(|network| network.members.len());
    assert_ne!(members, Some(0), "whoever has invited it is not listed");
    members.is_some()
}

#[test]
fn an_inviter_is_listed_from_the_start_on_and_in_no_file_before_it_was_met() {
    let dir = tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    let (x, y) = (code(), code());
    let nobody: Way = NOBODY.parse().unwrap();
    // As the node starts, while it runs, and as it starts again.
    rig.run_invited(&[], &x, &nobody);
    rig.wait_status("in x", PATIENCE, |status| has_somebody_in(status, &x));
    rig.run_invited(&[&x], &y, &nobody);
    rig.wait_status("in y", PATIENCE, |status| has_somebody_in(status, &y));
    rig.run([]);
    rig.wait_stopped();
    rig.run_invited(&[], &x, &nobody);
    rig.wait_status("in x again", PATIENCE, |status| has_somebody_in(status, &x));
    rig.control.stop();
    rig.wait_stopped();
    assert_eq!(friends_in(dir.path(), x.network_id()), Some(Vec::new()));
}

#[test]
fn the_way_of_a_node_is_told_each_time_that_it_changes() {
    let [here, there] = [(); 2].map(|()| tempdir().unwrap());
    let (sender, ways) = mpsc::channel();
    let start = |identity, with| mesh_net::start(on_test_net(identity, with));
    let mut a = Rig::with(here.path(), start, move |news| {
        if let NodeNews::Way(way) = news {
            sender.send(way).ok();
        }
    });
    let x = code();
    a.run([&x]);
    let a_id = a.wait_started();
    let first = ways.recv_timeout(PATIENCE).expect("it was told");
    let way = first.expect("there was none before");
    let mut b = Rig::new(there.path());
    b.run_invited(&[], &x, &way);
    b.wait_status("a verified", MEETING, |status| {
        let in_x = has_somebody_in(status, &x);
        assert!(!in_x || member_in(status, x.network_id(), a_id).is_some(), "{status:#?}");
        is_verified(status, &x, a_id)
    });
    wait_file(there.path(), "a", |_| friends_in(there.path(), x.network_id()) == Some(vec![a_id]));
    a.run([]);
    a.wait_stopped();
    let mut last = Some(way);
    for way in ways.try_iter() {
        assert!(way != last, "the same is told twice");
        last = way;
    }
}

/// Its log is that of the whole program, so it is looked at from outside: the test runs itself again.
#[test]
fn an_unreadable_file_is_set_aside_and_the_node_starts_without() {
    const INSIDE: &str = "LLM_MESH_TEST_INSIDE";
    if std::env::var_os(INSIDE).is_none() {
        let this = "network::life::tests::an_unreadable_file_is_set_aside_and_the_node_starts_without";
        let mut again = std::process::Command::new(std::env::current_exe().unwrap());
        again.args([this, "--exact", "--nocapture"]).env(INSIDE, "1");
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let output = again.output().unwrap();
        let log = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{log}");
        let mut lines = log.lines().filter(|line| line.starts_with("friends: "));
        let line = lines.next().expect("a line in the log");
        assert!(line.starts_with("friends: cannot use ") && line.contains("friends.json: "), "{line}");
        assert!(lines.next().is_none() && !log.contains("not json"), "{log}");
        return;
    }
    let dir = tempdir().unwrap();
    let file = |name: &str| dir.path().join(name);
    std::fs::write(file("friends.json"), "{ not json").unwrap();
    let mut rig = Rig::new(dir.path());
    let x = code();
    rig.run([&x]);
    rig.wait_networks([&x]);
    assert_eq!(rig.take_log(), ["Linked", "Started"]);
    assert_eq!(std::fs::read_to_string(file("friends.json.bad")).unwrap(), "{ not json");
    rig.control.stop();
    wait_file(dir.path(), "x", |file| has(file, &x));
    assert_eq!(friends_in(dir.path(), x.network_id()), Some(Vec::new()));
}

#[test]
fn leaving_a_network_takes_its_friends_out_of_the_file() {
    let dir = tempdir().unwrap();
    let path = dir.path();
    let [x, y, z] = [code(), code(), code()];
    let somebody = [PeerId::random()];
    let fill = |networks: &[&InviteCode]| {
        let networks: Vec<_> =
            networks.iter().map(|code| (code.network_id(), &somebody[..])).collect();
        write(path, &remembering(&networks));
    };
    fill(&[&x, &y, &z]);
    let is_failing = Arc::new(Mutex::new(false));
    let fails = is_failing.clone();
    let mut rig = Rig::starting(path, move |identity, with| {
        if *fails.lock().unwrap() {
            return Err(StartError::Thread(std::io::Error::other("a test")));
        }
        mesh_net::start(on_test_net(identity, with))
    });
    // It was left when this copy of the app did not run.
    rig.run([&x, &y]);
    wait_file(path, "x and y", |file| has(file, &x) && has(file, &y) && !has(file, &z));
    // While the node runs.
    rig.wait_networks([&x, &y]);
    rig.run([&x]);
    wait_file(path, "x alone", |file| has(file, &x) && !has(file, &y));
    assert_eq!(friends_in(path, x.network_id()), Some(somebody.to_vec()));
    // The node has ended by itself, which costs no friend.
    let (_, node) = rig.nodes.recv().unwrap();
    node.break_node();
    assert_eq!(rig.wait_failed(), NodeProblem::Ended);
    assert_eq!(friends_in(path, x.network_id()), Some(somebody.to_vec()));
    rig.run([]);
    wait_file(path, "nobody", |file| file.networks.is_empty());

    // The node does not start.
    fill(&[&x, &y]);
    *is_failing.lock().unwrap() = true;
    rig.run([&x]);
    assert_eq!(rig.wait_failed(), NodeProblem::Start);
    assert_eq!(friends_in(path, x.network_id()), Some(somebody.to_vec()));
    assert_eq!(friends_in(path, y.network_id()), None);
    *is_failing.lock().unwrap() = false;

    // The app ends right after.
    fill(&[&x, &y]);
    rig.run([&x, &y]);
    rig.wait_networks([&x, &y]);
    rig.run([&x]);
    rig.control.stop();
    rig.wait_stopped();
    assert_eq!(friends_in(path, x.network_id()), Some(somebody.to_vec()));
    assert_eq!(friends_in(path, y.network_id()), None);
}

/// On Windows it is enough that a virus scanner has the file open.
#[test]
fn a_network_that_was_left_goes_out_of_the_file_later_if_it_could_not_be_written() {
    let x = code();
    let ends: [fn(&Rig); 2] = [|rig| { rig.control.stop(); }, |rig| rig.run([])];
    for end in ends {
        let dir = tempdir().unwrap();
        let [file, away] = ["friends.json", "away"].map(|name| dir.path().join(name));
        write(dir.path(), &remembering(&[(x.network_id(), &[PeerId::random()])]));
        let mut rig = Rig::new(dir.path());
        rig.run([&x]);
        rig.wait_networks([&x]);
        std::fs::rename(&file, &away).unwrap();
        std::fs::create_dir(&file).unwrap();
        rig.run([]);
        rig.wait_stopped();
        std::fs::remove_dir(&file).unwrap();
        std::fs::rename(&away, &file).unwrap();
        assert!(has(&read(dir.path()).unwrap(), &x));
        end(&rig);
        wait_file(dir.path(), "nobody", |file| file.networks.is_empty());
    }
}

#[test]
fn at_the_end_of_the_app_an_old_debt_leaves_alone_what_another_copy_has_written_since() {
    let dir = tempdir().unwrap();
    let [x, y] = [code(), code()];
    let [file, away] = ["friends.json", "away"].map(|name| dir.path().join(name));
    write(dir.path(), &remembering(&[(x.network_id(), &[PeerId::random()])]));
    let mut rig = Rig::new(dir.path());
    rig.run([&x]);
    rig.wait_networks([&x]);
    std::fs::rename(&file, &away).unwrap();
    std::fs::create_dir(&file).unwrap();
    rig.run([]);
    rig.wait_stopped();
    std::fs::remove_dir(&file).unwrap();
    write(dir.path(), &remembering(&[(y.network_id(), &[PeerId::random()])]));
    let written = read(dir.path()).unwrap();
    rig.control.stop();
    assert!(read(dir.path()).unwrap() == written);
}

#[test]
fn the_friends_of_another_copy_that_has_the_folder_are_left_alone() {
    let dir = tempdir().unwrap();
    let [x, y] = [code(), code()];
    write(dir.path(), &remembering(&[(x.network_id(), &[PeerId::random()])]));
    let before = read(dir.path()).unwrap();
    let lock = lock_folder(dir.path()).unwrap();
    let mut rig = Rig::new(dir.path());
    rig.run([&y]);
    assert_eq!(rig.wait_failed(), NodeProblem::InUse);
    rig.run([]);
    rig.assert_silent();
    rig.control.stop();
    assert!(read(dir.path()).unwrap() == before);
    drop(lock);
}

/// What is left of it once its node has ended.
fn without_a_node(dir: &Path, friends: Friends, saved_within: Duration) -> Life {
    let mut life = Surroundings {
        dir: dir.into(),
        start: Box::new(|_, _| unreachable!("there is no network")),
        link: Box::new(|_| {}),
        news: Arc::new(|_| {}),
        saved_within,
    }
    .begin();
    life.friends = Some(friends);
    life
}

/// Each attempt takes longer than it is waited for.
#[test]
fn a_disk_that_is_slow_and_also_fails_is_not_tried_for_ever() {
    let dir = tempdir().unwrap();
    let x = code().network_id();
    let (lock, within) = (lock_folder(dir.path()).unwrap(), Duration::ZERO);
    let mut friends = Friends::open(dir.path(), lock, &[x].into(), None, within, Instant::now());
    let peer = [PeerId::random()];
    let memory = remembering(&[(x, &peer)]).to_string();
    friends.take_in(&Memory::read(memory.as_bytes()).unwrap(), Instant::now());
    // No file can take its place.
    std::fs::create_dir(dir.path().join("friends.json")).unwrap();
    let mut life = without_a_node(dir.path(), friends, within);
    life.release();
    assert!(life.friends.is_some(), "it is being written");
    let begun = Instant::now();
    while life.friends.is_some() && begun.elapsed() < Duration::from_secs(5) {
        life.watch();
        thread::sleep(Duration::from_millis(5));
    }
    assert!(life.friends.is_none(), "it is tried again and again");
    assert!(is_free(dir.path()));
    // It has another chance with the next order.
    assert!(life.owed.is_some());
}

#[test]
fn a_slow_disk_keeps_the_folder_until_it_is_done_and_no_longer() {
    let dir = tempdir().unwrap();
    let x = code().network_id();
    write(dir.path(), &remembering(&[(x, &[PeerId::random()])]));
    let (lock, short) = (lock_folder(dir.path()).unwrap(), Duration::from_millis(10));
    let friends = Friends::open(dir.path(), lock, &[x].into(), None, short, Instant::now());
    let disk = friends.disk();
    let held = disk.lock().unwrap();
    let life = without_a_node(dir.path(), friends, short);
    let shared = Shared::default();
    shared.lock().order = Some(Order { networks: Vec::new(), port_mapping: false });
    let (was_locked, is_freed) = thread::scope(|scope| {
        scope.spawn(|| life.live(&shared));
        let begun = Instant::now();
        let wait = |wanted: &dyn Fn() -> bool| {
            while !wanted() && begun.elapsed() < PATIENCE {
                thread::sleep(Duration::from_millis(5));
            }
            wanted()
        };
        let was_locked = wait(&|| shared.lock().order.is_none()) && !is_free(dir.path());
        drop(held);
        let is_freed = wait(&|| is_free(dir.path()));
        // Whatever is found, or the thread would never end.
        shared.lock().stop_by = Some(Instant::now());
        shared.changed.notify_all();
        (was_locked, is_freed)
    });
    assert!(was_locked && is_freed, "{was_locked} {is_freed}");
    assert_eq!(friends_in(dir.path(), x), None);
}

/// It is not among those asked until a friend has come through it, and here none can.
#[test]
fn a_relay_stays_in_the_file_if_no_friend_was_there() {
    let dir = tempdir().unwrap();
    let x = code();
    let mut before = remembering(&[(x.network_id(), &[PeerId::random()])]);
    let relay = PeerId::random().to_string();
    before["relay"] = serde_json::json!({ "peer": relay, "address": "/ip4/127.0.0.1/tcp/1" });
    write(dir.path(), &before);
    let relay = read(dir.path()).unwrap().relay;
    let (sender, started_with) = mpsc::channel();
    let mut rig = Rig::starting(dir.path(), move |identity, with| {
        sender.send(with.relay.clone()).ok();
        mesh_net::start(on_test_net(identity, with))
    });
    let wait_running = |rig: &mut Rig, which: &str| {
        assert!(started_with.recv_timeout(PATIENCE).unwrap() == relay, "{which}");
        rig.wait_networks([&x]);
        rig.nodes.recv().unwrap().1
    };
    rig.run([&x]);
    wait_running(&mut rig, "the first");
    rig.control.run(memberships([&x]), true);
    let node = wait_running(&mut rig, "after another setting");
    node.break_node();
    assert_eq!(rig.wait_failed(), NodeProblem::Ended);
    rig.run([&x]);
    wait_running(&mut rig, "after a failure");
    rig.control.stop();
    rig.wait_stopped();
    assert!(read(dir.path()).unwrap().relay == relay, "after the end");
}

/// Keeps whatever thread wakes it until it is let go.
struct Holds(Mutex<Receiver<()>>);

impl Wake for Holds {
    fn wake(self: Arc<Self>) {
        self.0.lock().unwrap().recv().ok();
    }
}

/// Has the node hang for as long as both of what this returns are there: it wakes whoever waits for
/// its answer, and gets no further.
fn hang(node: &Streams) -> (impl Future, Sender<()>) {
    let (let_go, held) = mpsc::channel();
    let waker = Waker::from(Arc::new(Holds(Mutex::new(held))));
    loop {
        let mut asked = Box::pin(node.open(PeerId::random(), Need::Any));
        // It may have answered before anybody waits.
        if asked.as_mut().poll(&mut Context::from_waker(&waker)).is_pending() {
            return (asked, let_go);
        }
    }
}

#[test]
fn the_end_of_the_app_is_not_well_when_a_node_was_late() {
    let dir = tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    let x = code();
    rig.run([&x]);
    rig.wait_networks([&x]);
    let (_, node) = rig.nodes.recv().unwrap();
    let (asked, let_go) = hang(&node);
    rig.run([]);
    let free = rig.wait_for("the end", PATIENCE, |seen| match seen {
        Seen::Stopped { free } => Some(*free),
        _ => None,
    });
    assert!(!free, "another copy could use the identity beside the node that hangs");
    assert!(!rig.control.stop(), "said that the node ended in time");
    drop(let_go);
    drop(asked);
}

#[test]
fn a_node_that_hangs_keeps_the_folder_until_it_is_over() {
    let dir = tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    let x = code();
    rig.run([&x]);
    rig.wait_networks([&x]);
    let (_, node) = rig.nodes.recv().unwrap();
    let (asked, let_go) = hang(&node);
    rig.run([]);
    let free = rig.wait_for("the end", PATIENCE, |seen| match seen {
        Seen::Stopped { free } => Some(*free),
        _ => None,
    });
    assert!(!free, "another copy could use the identity beside the node that hangs");
    rig.run([&x]);
    rig.wait_failed_behind_a_late_one();
    // It was late, and no more.
    drop(let_go);
    drop(asked);
    let deadline = Instant::now() + PATIENCE;
    while block_on(node.open(PeerId::random(), Need::Any)).unwrap_err() != OpenError::Stopped {
        assert!(Instant::now() < deadline, "the node does not end");
    }
    assert!(!is_free(dir.path()), "the folder is given free by an order");
    rig.run([&x]);
    rig.wait_networks([&x]);
    assert_eq!(
        rig.take_log(),
        ["Linked", "Started", "Unlinked", "Stopped", "Failed", "Linked", "Started"]
    );
}

/// The app may be gone by the time that the node is given up.
#[test]
fn a_network_goes_out_of_the_file_before_its_node_has_ended() {
    let dir = tempdir().unwrap();
    let x = code();
    write(dir.path(), &remembering(&[(x.network_id(), &[PeerId::random()])]));
    let mut rig = Rig::new(dir.path());
    rig.run([&x]);
    rig.wait_networks([&x]);
    let (_, node) = rig.nodes.recv().unwrap();
    let (_asked, let_go) = hang(&node);
    let begun = Instant::now();
    rig.run([]);
    wait_file(dir.path(), "nobody", |file| file.networks.is_empty());
    let took = begun.elapsed();
    assert!(took < Duration::from_secs(4), "{took:?}: it has waited for the node");
    drop(let_go);
}

#[test]
fn the_end_of_the_app_does_not_give_the_folder_of_a_node_that_hangs_free() {
    let dir = tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    let x = code();
    rig.run([&x]);
    rig.wait_networks([&x]);
    let (_, node) = rig.nodes.recv().unwrap();
    let (_asked, let_go) = hang(&node);
    rig.control.stop();
    rig.wait_for("the end", PATIENCE, |seen| matches!(seen, Seen::Stopped { .. }).then_some(()));
    let deadline = Instant::now() + PATIENCE;
    while !rig.control.shared.lock().ended {
        assert!(Instant::now() < deadline, "the thread does not end");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!is_free(dir.path()));
    drop(let_go);
}

/// A machine as the app has it: a proxy, and a life that is linked to it.
struct Machine {
    control: Box<dyn NodeControl>,
    members: MembersCell,
    news: Receiver<NodeNews>,
    heard: Receiver<PeerNews>,
    _dir: TempDir,
}

impl Machine {
    fn new(name: &str) -> Self {
        let status = PeerStatus {
            name: name.into(),
            sharing: true,
            models: Vec::new(),
            running: 0,
            waiting: 0,
        };
        let (to_heard, heard) = mpsc::channel();
        let members = MembersCell::default();
        let wiring = Wiring {
            serving: ServingCell::default(),
            own: OwnStatus::new(status),
            may_leave: Default::default(),
            members: members.clone(),
            events: Arc::new(|_| {}),
            news: Arc::new(move |news| {
                to_heard.send(news).ok();
            }),
            gate: Default::default(),
        };
        let proxy = proxy::start(wiring, Limits::APP).unwrap();
        let (to_news, news) = mpsc::channel();
        let dir = tempdir().unwrap();
        let sink: NodeSink = Arc::new(move |news| {
            to_news.send(news).ok();
        });
        let start: StartNode = Box::new(|identity, with| {
            mesh_net::start(on_test_net(identity, with))
        });
        let control = node_control(dir.path().into(), start, proxy, sink);
        Self { control: Box::new(control), members, news, heard, _dir: dir }
    }

    fn started(&self) -> PeerId {
        match self.news.recv_timeout(PATIENCE).unwrap() {
            NodeNews::Started { peer } => peer,
            other => panic!("{other:?}"),
        }
    }

    fn wait_direct(&self, network: &InviteCode, peer: PeerId) {
        let deadline = Instant::now() + MEETING;
        let mut last = None;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.news.recv_timeout(left) {
                Ok(NodeNews::Status(status)) => {
                    let member = member_in(&status, network.network_id(), peer);
                    if let Some((MemberState::Verified, Link::Direct { .. })) = member {
                        return;
                    }
                    last = Some(status);
                }
                Ok(NodeNews::Way(_)) => {}
                other => panic!("no direct connection: {other:?}; {last:#?}"),
            }
        }
    }
}

#[test]
fn the_proxies_of_two_machines_reach_each_other_while_their_nodes_run() {
    let [a, b] = ["Anna", "Ben"].map(Machine::new);
    let x = code();
    let [a_id, b_id] = [&a, &b].map(|machine| {
        machine.control.run(memberships([&x]), false);
        machine.started()
    });
    a.wait_direct(&x, b_id);
    b.wait_direct(&x, a_id);
    a.members.set(vec![Member { peer: b_id, direct: true, rtt: None }]);
    match a.heard.recv_timeout(PATIENCE).unwrap() {
        PeerNews::Status { peer, status, .. } => {
            assert_eq!((peer, status.name.as_str()), (b_id, "Ben"));
        }
        other => panic!("{other:?}"),
    }
    // Without its node a's proxy asks nobody any more.
    a.control.run(Vec::new(), false);
    let (deadline, mut heard) = (Instant::now() + PATIENCE, Vec::new());
    while heard.last() != Some(&PeerNews::Silent { peer: b_id }) {
        let left = deadline.saturating_duration_since(Instant::now());
        match a.heard.recv_timeout(left) {
            Ok(news) => heard.push(news),
            Err(_) => panic!("the status stream did not end; heard: {heard:?}"),
        }
    }
}

#[test]
fn a_relayed_member_is_reached_for_a_status_and_not_for_a_request() {
    let dirs = [(); 2].map(|()| tempdir().unwrap());
    let [mut a, mut b] = dirs.each_ref().map(|dir| {
        Rig::starting(dir.path(), |identity, with| {
            mesh_net::start(relayed(identity, with))
        })
    });
    let x = code();
    a.run([&x]);
    b.run([&x]);
    a.wait_started();
    let b_id = b.wait_started();
    let peers = a.peers();
    // The relayed connection comes and goes.
    let deadline = Instant::now() + MEETING;
    while block_on(peers.open(b_id, false)).is_err() {
        assert!(Instant::now() < deadline, "never reached; {:?}", a.last);
        a.seen.try_iter().for_each(|seen| {
            if let Seen::Status(status) = seen {
                a.last = Some(status);
            }
        });
        thread::sleep(Duration::from_millis(50));
    }
    assert!(block_on(peers.open(b_id, true)).is_err());
}

/// How often a stream was asked for when each try ends with the next of `answers`, what came of it
/// and how long it took.
fn tried(
    answers: &[Result<u8, OpenError>],
    each_takes: Duration,
) -> (usize, Result<u8, NotReached>, Duration) {
    let tries = std::cell::Cell::new(0);
    let open = || {
        let answer = answers[tries.replace(tries.get() + 1)];
        async move {
            sleep(each_takes).await;
            answer
        }
    };
    let mut paused = runtime::Builder::new_current_thread();
    let paused = paused.enable_time().start_paused(true).build().unwrap();
    let (result, took) = paused.block_on(async {
        let begun = tokio::time::Instant::now();
        (opened(open).await, begun.elapsed())
    });
    (tries.get(), result, took)
}

#[test]
fn a_stream_is_asked_for_twice_only_if_its_connection_was_replaced() {
    use OpenError::*;
    let at_once = Duration::ZERO;
    assert_eq!(tried(&[Ok(1)], at_once), (1, Ok(1), at_once));
    for error in [NotConnected, Refused] {
        let (tries, result, took) = tried(&[Err(error), Ok(2)], at_once);
        assert_eq!((tries, result), (2, Ok(2)), "{error:?}");
        assert!(took < Duration::from_millis(500), "{took:?}");
        // Not a third time.
        let (tries, result, _) = tried(&[Err(error), Err(error)], at_once);
        assert_eq!((tries, result), (2, Err(NotReached)), "{error:?}");
    }
    for error in [NotMember, NoDirectLink, TimedOut, Stopped] {
        assert_eq!(tried(&[Err(error)], at_once), (1, Err(NotReached), at_once), "{error:?}");
    }
}

#[test]
fn both_tries_together_end_within_five_seconds() {
    let (tries, result, took) =
        tried(&[Err(OpenError::NotConnected), Ok(1)], Duration::from_secs(4));
    assert_eq!((tries, result), (2, Err(NotReached)));
    assert!(took >= Duration::from_secs(5) && took < Duration::from_millis(5100), "{took:?}");
}
