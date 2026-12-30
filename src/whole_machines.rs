//! Whole machines as the app has them, but for the window: the core, the proxy and a real node, on
//! a private network on 127.0.0.1. Only the engine is a stand-in.
//!
//! In most tests there are two. *Anna* has no model unless said otherwise, and *Ben* has `b-model`.
//! Where it matters who of several is asked there is *Cleo* too, who has the same model as Ben.

use std::cell::RefCell;
use std::io::{BufReader, ErrorKind, Read};
use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use futures::channel::mpsc::UnboundedReceiver;
use mesh_net::wire::{MODEL_HEADER, STATUS_PATH};
use mesh_net::{
    Handle, Identity, InviteCode, Link, MemberState, MemberStream, Need, NetworkId, Options,
    Outsider, PeerId, Streams, TestNet, TestSwitches, Transport,
};
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};
use tokio::io::AsyncWriteExt;
use tokio::time::timeout;

use crate::config::{Config, SavedEngine};
use crate::core::state::*;
use crate::core::{CoreHandle, Inbox};
use crate::file_lock::FileLock;
use crate::machine::{self, Outside, StartUpdate};
use crate::network::friends::tests as friends;
use crate::network::invitation::split;
use crate::network::life::NodeProblem;
use crate::proxy::{Gate, Limits};
use crate::update::replace::Place;
use crate::update::release::Release;
use crate::update::{
    FetchId, UpdateControl, UpdateNews, UpdateProblem, UpdateSink, Version,
};
use crate::proxy::tests::{
    Answer, Client, DONE, LAST, MODEL, Piped, ROLE, StandIn, WHOLE, WORD, fingerprint, local,
    post, post_to, request, runtime,
};

mod engines;

/// Held by a test that looks which programs this one has started, and by one that starts some.
pub static CHILDREN: Mutex<()> = Mutex::new(());

/// How long a test waits for something that needs no other machine.
pub(crate) const PATIENCE: Duration = Duration::from_secs(20);
/// How long two machines may take to find each other.
pub(crate) const MEETING: Duration = Duration::from_secs(60);
/// How long what one machine does may take to show at the other.
pub(crate) const HEARD_WITHIN: Duration = Duration::from_secs(5);
/// How long one that has died without a word may be seen. Of a TCP connection the system tells the other
/// end. Of a QUIC one nobody does: it is known when nothing has come for 10 s, and some seconds pass
/// before that is noticed. Two machines may have one of each, and what runs over the first ends sooner.
const MISSED_WITHIN: Duration = Duration::from_secs(20);
/// Whoever died while the two still had a relay between them may be shown as without a direct link,
/// until the next dial, some 30 s later, reaches nobody.
const OFFLINE_WITHIN: Duration = Duration::from_secs(90);

pub(crate) const B_MODEL: &str = "b-model";
/// That of every engine that a machine uses from its start.
pub(crate) const KEY: &str = "Zt4-key-of-a-stand-in";

/// For all tests here. Those of one network do not meet those of another.
pub(crate) static NET: LazyLock<TestNet> = LazyLock::new(|| TestNet::start(3));
/// For the one test that has its servers forget who announces what.
static FORGETFUL_NET: LazyLock<TestNet> = LazyLock::new(|| TestNet::start(3));
/// The same, for the one where they never knew it.
static SILENT_NET: LazyLock<TestNet> = LazyLock::new(|| TestNet::start(3));

pub(crate) struct Machine {
    pub(crate) name: &'static str,
    /// Dropped first, which ends the machine before its folder is removed.
    pub(crate) core: Arc<CoreHandle>,
    pub(crate) updates: RefCell<UnboundedReceiver<Arc<Snapshot>>>,
    /// Everything that the core was told by the proxy and by the node, as `Debug` writes it.
    pub(crate) told: Arc<Mutex<Vec<String>>>,
    /// Of the node that was started last.
    pub(crate) node: Arc<Mutex<Option<Streams>>>,
    pub(crate) engine: StandIn,
    pub(crate) port: u16,
    pub(crate) dir: Arc<TempDir>,
    pub(crate) gate: Gate,
}

impl Machine {
    /// One that is in no network. It uses `engine` if there is a `model`, which that has loaded.
    pub(crate) fn new(name: &'static str, model: Option<&str>, engine: StandIn) -> Self {
        Self::looking(name, model, engine, |_| Vec::new())
    }

    /// The same, but it looks for engines at some ports. `engine_ports` gets the one that its own
    /// endpoint is to have.
    pub(crate) fn looking(
        name: &'static str,
        model: Option<&str>,
        engine: StandIn,
        engine_ports: impl FnOnce(u16) -> Vec<u16>,
    ) -> Self {
        Self::in_folder(tempdir().unwrap().into(), &NET, name, model, engine, engine_ports)
    }

    /// The same, with the update thread that `start_update` starts.
    pub(crate) fn with_update(
        name: &'static str,
        model: Option<&str>,
        engine: StandIn,
        start_update: StartUpdate,
    ) -> Self {
        Self::in_folder_with(
            tempdir().unwrap().into(),
            &NET,
            name,
            model,
            engine,
            |_| Vec::new(),
            Some(start_update),
        )
    }

    /// The same, with its settings in the folder `settings` of `dir`, and with its node on `net`. If
    /// another one has ended there, or runs there, it has the same networks.
    pub(crate) fn in_folder(
        dir: Arc<TempDir>,
        net: &'static TestNet,
        name: &'static str,
        model: Option<&str>,
        engine: StandIn,
        engine_ports: impl FnOnce(u16) -> Vec<u16>,
    ) -> Self {
        Self::in_folder_with(dir, net, name, model, engine, engine_ports, None)
    }

    pub(crate) fn in_folder_with(
        dir: Arc<TempDir>,
        net: &'static TestNet,
        name: &'static str,
        model: Option<&str>,
        engine: StandIn,
        engine_ports: impl FnOnce(u16) -> Vec<u16>,
        start_update: Option<StartUpdate>,
    ) -> Self {
        let config_dir = dir.path().join("settings");
        let mut engines = Vec::new();
        if let Some(model) = model {
            engine.lists(&[(model, "loaded")]);
            let address = format!("127.0.0.1:{}", engine.port);
            std::fs::create_dir_all(&config_dir).unwrap();
            let keys = json!({ &address: KEY }).to_string();
            std::fs::write(config_dir.join("engine-keys.json"), keys).unwrap();
            engines.push(SavedEngine { address, name: String::new() });
        }
        let config = Config {
            display_name: name.into(),
            port: free_port(),
            sharing: true,
            // The test network has no router to ask, whatever is set.
            port_mapping: false,
            overflow: false,
            look_for_updates: true,
            failed_update: None,
            engines,
            lan: false,
        };
        config.save_to(&config_dir.join("config.json")).unwrap();

        let (told, node) = (Arc::<Mutex<Vec<String>>>::default(), Arc::<Mutex<_>>::default());
        let (tells, started) = (told.clone(), node.clone());
        let gate = Gate::default();
        let outside = Outside {
            config_dir,
            defaults: config.clone(),
            engine_ports: engine_ports(config.port),
            start_node: Box::new(move |identity, with| {
                let mut options = Options::on_test_net(identity, net);
                (options.ports, options.relay) = (with.ports, with.relay);
                let handle = mesh_net::start(options)?;
                *started.lock().unwrap() = Some(handle.streams());
                Ok(handle)
            }),
            start_update,
            after: None,
            restart: RestartCell::default(),
            has_started: HasStarted::default(),
            gate: gate.clone(),
            clock: Arc::new(|| TimeOfDay { hour: 9, minute: 41, second: 7 }),
        };
        let inbox = Inbox::watched(Arc::new(move |news| {
            tells.lock().unwrap().push(format!("{news:?}"));
        }));
        let (core, updates) = machine::start(outside, inbox);
        let core = Arc::new(core);
        let updates = RefCell::new(updates);
        let mut machine =
            Self { name, core, updates, told, node, engine, port: config.port, dir, gate };
        machine.open_port();
        if let Some(model) = model {
            let loaded = [(model.to_string(), ModelShown::Loaded)];
            machine.wait("its engine has the model loaded", PATIENCE, |now| {
                now.engines[0].running == EngineRunning::Running && now.engines[0].models == loaded
            });
        }
        machine
    }

    /// One whose settings folder has no config yet: first run.
    pub(crate) fn first_run(engine: StandIn) -> Self {
        let dir = Arc::new(tempdir().unwrap());
        let config_dir = dir.path().join("settings");
        let port = free_port();
        let config = Config {
            display_name: String::new(),
            port,
            sharing: true,
            port_mapping: false,
            overflow: false,
            look_for_updates: false,
            failed_update: None,
            engines: Vec::new(),
            lan: false,
        };
        let (told, node) = (Arc::<Mutex<Vec<String>>>::default(), Arc::<Mutex<_>>::default());
        let (tells, started) = (told.clone(), node.clone());
        let gate = Gate::default();
        let outside = Outside {
            config_dir,
            defaults: config.clone(),
            engine_ports: Vec::new(),
            start_node: Box::new(move |identity, with| {
                let mut options = Options::on_test_net(identity, &NET);
                (options.ports, options.relay) = (with.ports, with.relay);
                let handle = mesh_net::start(options)?;
                *started.lock().unwrap() = Some(handle.streams());
                Ok(handle)
            }),
            start_update: None,
            after: None,
            restart: RestartCell::default(),
            has_started: HasStarted::default(),
            gate: gate.clone(),
            clock: Arc::new(|| TimeOfDay { hour: 9, minute: 41, second: 7 }),
        };
        let inbox = Inbox::watched(Arc::new(move |news| {
            tells.lock().unwrap().push(format!("{news:?}"));
        }));
        let (core, updates) = machine::start(outside, inbox);
        let core = Arc::new(core);
        let updates = RefCell::new(updates);
        Self { name: "Anna", core, updates, told, node, engine, port, dir, gate }
    }

    /// Somebody else may have been given the port in the meantime. Then it takes another one.
    pub(crate) fn open_port(&mut self) {
        for _ in 0..20 {
            if self.latest().endpoint == (EndpointState::Listening { port: self.port }) {
                return;
            }
            self.port = free_port();
            let settings = Settings { port: self.port, ..self.latest().settings.clone() };
            self.core.send(Command::SaveSettings(settings));
            self.wait("the new port is tried", PATIENCE, |now| {
                now.settings_error.is_some() || now.settings.port == self.port
            });
        }
        panic!("no free port");
    }

    /// Uses the engine at this port of this computer from now on. Waits until that has answered.
    #[track_caller]
    pub(crate) fn uses(&self, port: u16, key: &str) {
        let address = format!("127.0.0.1:{port}");
        self.core.send(Command::AddEngine { address: address.clone().into(), key: key.into() });
        self.wait("it uses the engine", PATIENCE, |now| {
            let mut engines = now.engines.iter().filter(|engine| engine.address == address);
            engines.any(|engine| engine.running == EngineRunning::Running)
        });
    }

    /// Its id among the others, once it is in a network.
    #[track_caller]
    pub(crate) fn peer(&self) -> PeerId {
        self.wait("its node runs", PATIENCE, |now| {
            !matches!(now.network.node, NodeState::Off | NodeState::Starting)
        });
        let told = self.told.lock().unwrap();
        let started = told.iter().find_map(|news| news.strip_prefix("Started { peer: PeerId(\""));
        started.expect("its node has started").split('"').next().unwrap().parse().unwrap()
    }

    pub(crate) fn latest(&self) -> Arc<Snapshot> {
        self.core.latest()
    }

    /// Waits until the snapshot is as it should be. Returns it.
    #[track_caller]
    pub(crate) fn wait(
        &self,
        what: &str,
        within: Duration,
        is_so: impl Fn(&Snapshot) -> bool,
    ) -> Arc<Snapshot> {
        let deadline = Instant::now() + within;
        loop {
            let latest = self.latest();
            if is_so(&latest) {
                return latest;
            }
            let name = self.name;
            assert!(
                Instant::now() < deadline,
                "{name}: not within {within:?}: {what}: {:#?}\n{:#?}",
                latest.network,
                latest.activity
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Makes a network, and returns the invitation to it.
    #[track_caller]
    pub(crate) fn create(&self, name: &str) -> String {
        self.core.send(Command::CreateNetwork { name: name.into() });
        let open = |now: &Snapshot| {
            let invitation = now.network.invitation.clone()?;
            (invitation.name == name).then_some(invitation.text)
        };
        let now = self.wait("the invitation", PATIENCE, |now| open(now).is_some());
        open(&now).unwrap().reveal().into()
    }

    /// The open invitation, once it says where this machine is.
    #[track_caller]
    pub(crate) fn invites(&self) -> String {
        let open = |now: &Snapshot| {
            now.network.invitation.clone().filter(|invitation| invitation.way.is_some())
        };
        let now = self.wait("its way", PATIENCE, |now| open(now).is_some());
        open(&now).unwrap().text.reveal().into()
    }

    /// Uses an invitation as it was sent.
    #[track_caller]
    pub(crate) fn join(&self, invitation: &str) {
        self.core.send(Command::JoinNetwork { name: "".into(), text: invitation.into() });
        let id = id_of(invitation);
        self.wait("the network is joined", PATIENCE, |now| {
            now.network.networks.iter().any(|network| network.id == id)
        });
    }

    pub(crate) fn leave(&self, invitation: &str) {
        self.core.send(Command::LeaveNetwork { id: id_of(invitation) });
    }

    /// Waits until `other` is seen in this state.
    #[track_caller]
    pub(crate) fn sees(&self, other: &Machine, state: MachineState, within: Duration) {
        let what = format!("{} is seen as {state:?}", other.name);
        self.wait(&what, within, |now| seen(now, other).is_some_and(|seen| seen.state == state));
    }

    /// Waits until `other`, which died without a word, is shown as one that cannot answer, and then
    /// until it is offline.
    #[track_caller]
    pub(crate) fn misses(&self, other: &Machine) {
        self.wait(&format!("{} is missed", other.name), MISSED_WITHIN, |now| {
            let is_gone = |state| matches!(state, MachineState::Offline | MachineState::NoDirectLink);
            seen(now, other).is_some_and(|seen| is_gone(seen.state))
        });
        self.sees(other, MachineState::Offline, OFFLINE_WITHIN);
    }

    /// Waits until `other` is seen with so many requests that run, and that wait.
    #[track_caller]
    pub(crate) fn hears(&self, other: &Machine, running: u32, waiting: u32) {
        let what = format!("{} has {running} running and {waiting} waiting", other.name);
        self.wait(&what, HEARD_WITHIN, |now| {
            seen(now, other).is_some_and(|seen| (seen.running, seen.waiting) == (running, waiting))
        });
    }

    /// Whether others may answer for it when it is busy.
    #[track_caller]
    pub(crate) fn set_overflow(&self, overflow: bool) {
        let settings = Settings { overflow, ..self.latest().settings.clone() };
        self.core.send(Command::SaveSettings(settings));
        self.wait("the switch is saved", PATIENCE, |now| now.settings.overflow == overflow);
    }

    /// Waits until the row of the request that came last is in this state. Returns the row.
    #[track_caller]
    pub(crate) fn last_row(&self, state: RequestState, within: Duration) -> RequestRow {
        let now = self.wait(&format!("the last request is {state:?}"), within, |now| {
            now.activity.recent.first().is_some_and(|row| row.state == state)
        });
        now.activity.recent[0].clone()
    }

    /// Waits until there are so many rows, and all are done. Returns them, the newest first.
    #[track_caller]
    pub(crate) fn all_done(&self, count: usize) -> Arc<[RequestRow]> {
        let now = self.wait(&format!("{count} requests are done"), PATIENCE, |now| {
            let rows = &now.activity.recent;
            rows.len() == count && rows.iter().all(|row| row.state == RequestState::Done)
        });
        now.activity.recent.clone()
    }

    /// The models that a program on this machine is offered.
    pub(crate) fn offers(&self) -> Vec<String> {
        let list = request(self.port, local("GET /v1/models")).json();
        let models = list["data"].as_array().unwrap().iter();
        models.map(|model| model["id"].as_str().unwrap().into()).collect()
    }

    /// Sends what a program on this machine would, and leaves the answer to be read.
    pub(crate) fn send(&self, body: &str) -> Client {
        let mut client = Client::connect(self.port);
        client.send(post(body));
        client
    }

    #[track_caller]
    pub(crate) fn ask(&self, body: &str) -> Answer {
        self.send(body).answer().unwrap()
    }

    /// The program on this machine that asks is told that nobody has a model.
    #[track_caller]
    pub(crate) fn has_nobody_to_ask(&self) {
        for body in [chat(Some(B_MODEL)), chat(None)] {
            let answer = self.ask(&body);
            assert_eq!((answer.status, answer.code()), (503, json!("no_model_loaded")));
        }
    }
}

/// One that was free a moment ago.
pub(crate) fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

pub(crate) fn seen<'a>(
    by: &'a Snapshot,
    machine: &Machine,
) -> Option<&'a crate::core::state::Machine> {
    by.network.machines.iter().find(|seen| seen.name == machine.name)
}

pub(crate) fn code_in(invitation: &str) -> InviteCode {
    InviteCode::parse(split(invitation).1).unwrap()
}

pub(crate) fn id_of(invitation: &str) -> NetworkId {
    code_in(invitation).network_id()
}

/// A request for a streamed answer.
pub(crate) fn chat(model: Option<&str>) -> String {
    let mut body = json!({ "stream": true, "messages": [{ "role": "user", "content": "filler" }] });
    if let Some(model) = model {
        body["model"] = model.into();
    }
    body.to_string()
}

/// What the engine of a machine that has `B_MODEL` gets for one of its own that names no model.
pub(crate) fn chat_here() -> String {
    chat(None).replacen('{', &format!(r#"{{"model":"{B_MODEL}","#), 1)
}

/// What a program sends at this turn of a conversation: all that was said before, and one thing more.
fn turn(number: usize) -> String {
    let says = |role: &str, at: usize| json!({ "role": role, "content": format!("filler {at}") });
    let before = (1..number).flat_map(|at| [says("user", at), says("assistant", at)]);
    let messages: Vec<_> = before.chain([says("user", number)]).collect();
    json!({ "model": B_MODEL, "stream": true, "messages": messages }).to_string()
}

pub(crate) const STREAMED: [&str; 4] = [ROLE, WORD, LAST, DONE];

/// The same as Ben or Cleo gives it to a friend: under the name that the model has for everybody.
pub(crate) fn streamed_by_b() -> String {
    STREAMED.concat().replace(MODEL, B_MODEL)
}

/// An answer with the name that the engine has for the model, whoever gave it.
pub(crate) fn as_said(answer: &str) -> String {
    answer.replace(B_MODEL, MODEL).replace("a-model", MODEL)
}

/// An engine that streams the same answer to everything.
pub(crate) fn streaming() -> StandIn {
    StandIn::start(|call| {
        call.stream()?;
        STREAMED.iter().try_for_each(|piece| call.piece(piece))?;
        call.end()
    })
}

/// An engine that stops in the middle of each streamed answer until it is released.
pub(crate) fn stopping() -> StandIn {
    StandIn::start(|call| {
        call.stream()?;
        call.piece(ROLE)?;
        call.piece(WORD)?;
        call.hold()?;
        call.piece(LAST)?;
        call.piece(DONE)?;
        call.end()
    })
}

/// An update thread that the test drives through the sink it is given.
#[derive(Default)]
struct ReadyForRestart {
    sink: Mutex<Option<UpdateSink>>,
    checks: AtomicUsize,
    fetched: Mutex<Vec<FetchId>>,
    swapped: AtomicBool,
}

impl UpdateControl for ReadyForRestart {
    fn check(&self) {
        self.checks.fetch_add(1, SeqCst);
    }

    fn fetch(&self, fetch: FetchId, _release: Release) {
        self.fetched.lock().unwrap().push(fetch);
    }

    fn cancel(&self) {}

    fn swap(&self) -> Result<(), UpdateProblem> {
        self.swapped.store(true, SeqCst);
        Ok(())
    }

    fn drop_old(&self) -> bool {
        true
    }

    fn place(&self) -> Place {
        Place::of("llm_mesh.exe".into())
    }
}

/// Anna and Ben in one network, as each sees the other. Returns the invitation too.
#[track_caller]
pub(crate) fn pair(engine_of_b: StandIn) -> (Machine, Machine, String) {
    let a = Machine::new("Anna", None, StandIn::whole());
    let b = Machine::new("Ben", Some(B_MODEL), engine_of_b);
    let invitation = a.create("Home");
    b.join(&invitation);
    a.sees(&b, MachineState::Ready, MEETING);
    b.sees(&a, MachineState::NoModel, MEETING);
    (a, b, invitation)
}

/// An engine that says at once that it will answer, and nothing more until it is released: it reads
/// the prompt.
pub(crate) fn reading() -> StandIn {
    StandIn::start(|call| {
        call.stream()?;
        call.hold()?;
        STREAMED.iter().try_for_each(|piece| call.piece(piece))?;
        call.end()
    })
}

/// Anna, and Ben and Cleo with the same model, in one network, as each sees the others. Returns the
/// invitation too. Which of the two a new conversation of Anna's goes to is another one each time.
#[track_caller]
pub(crate) fn trio(engine: impl Fn() -> StandIn) -> (Machine, [Machine; 2], String) {
    let a = Machine::new("Anna", None, StandIn::whole());
    let others = ["Ben", "Cleo"].map(|name| Machine::new(name, Some(B_MODEL), engine()));
    let invitation = a.create("Home");
    others.iter().for_each(|other| other.join(&invitation));
    let [b, c] = &others;
    for (one, other) in [(&a, b), (&a, c), (b, c), (c, b)] {
        one.sees(other, MachineState::Ready, MEETING);
    }
    for other in [b, c] {
        other.sees(&a, MachineState::NoModel, MEETING);
    }
    (a, others, invitation)
}

/// Waits until the engine of one of the two has got a request. Returns that machine first.
#[track_caller]
pub(crate) fn who_is_asked([b, c]: [Machine; 2]) -> (Machine, Machine) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        match [&b, &c].map(|machine| machine.engine.got().len()) {
            [0, 0] => assert!(Instant::now() < deadline, "nobody is asked"),
            [_, 0] => return (b, c),
            [0, _] => return (c, b),
            both => panic!("both are asked: {both:?}"),
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// Reads what `stopping` gives before it stops.
#[track_caller]
pub(crate) fn begins(client: &mut Client) {
    assert_eq!(client.head().unwrap().status, 200);
    let mut begun = String::new();
    while begun.matches("\n\n").count() < 2 {
        begun += &client.piece().unwrap().expect("more of the answer");
    }
    assert_eq!(as_said(&begun), ROLE.to_owned() + WORD);
}

/// The answer that `client` reads breaks off, and does not look whole.
#[track_caller]
pub(crate) fn breaks_off(client: &mut Client, within: Duration) {
    client.0.get_ref().set_read_timeout(Some(within)).unwrap();
    match client.piece() {
        Err(e) if !matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
        other => panic!("the answer did not break off within {within:?}: {other:?}"),
    }
}

/// Not even the head of an answer has come.
#[track_caller]
pub(crate) fn has_nothing(client: &Client) {
    let stream = client.0.get_ref();
    stream.set_nonblocking(true).unwrap();
    let peeked = stream.peek(&mut [0]);
    stream.set_nonblocking(false).unwrap();
    assert!(client.0.buffer().is_empty());
    assert_eq!(peeked.map_err(|e| e.kind()), Err(ErrorKind::WouldBlock));
}

/// The rest of an answer that was begun.
#[track_caller]
pub(crate) fn rest(client: &mut Client) -> String {
    let mut rest = String::new();
    while let Some(piece) = client.piece().unwrap() {
        rest += &piece;
    }
    as_said(&rest)
}

pub(crate) fn named(name: &str) -> MachineName {
    name.into()
}

/// The port of its own endpoint is among those at which the app is to look.
#[test]
fn an_engine_that_is_found_is_used_and_the_app_does_not_find_itself() {
    let engine = StandIn::whole();
    let port = engine.port;
    let a = Machine::looking("Anna", None, engine, |own| vec![own, port]);
    let found = |now: &Snapshot| {
        now.found.iter().map(|found| (found.address.clone(), found.models)).collect::<Vec<_>>()
    };
    let address = format!("127.0.0.1:{port}");
    let now = a.wait("an engine is found", PATIENCE, |now| !now.found.is_empty());
    assert_eq!(found(&now), [(address.clone(), 1)]);
    assert_eq!(a.offers(), [""; 0], "it is not used yet");

    a.core.send(Command::UseEngine { address });
    let now = a.wait("it is used", PATIENCE, |now| {
        now.engines.first().is_some_and(|engine| engine.running == EngineRunning::Running)
    });
    assert_eq!(now.engines[0].name, "llama.cpp");
    assert_eq!(now.engines[0].models, [(MODEL.into(), ModelShown::Loaded)]);
    assert_eq!(found(&now), []);
    assert_eq!(a.offers(), [MODEL]);
    assert_eq!(a.ask(&chat(None)).status, 200);
    assert_eq!(a.engine.got().len(), 1);

    let own = format!("localhost:{}", a.latest().settings.port);
    a.core.send(Command::AddEngine { address: own.into(), key: "".into() });
    a.wait("its own address is refused", PATIENCE, |now| now.engine_error.is_some());
    let id = a.latest().engines[0].id;
    a.core.send(Command::RemoveEngine { id });
    a.wait("it is not used any more", PATIENCE, |now| now.engines.is_empty());
    a.has_nobody_to_ask();
    // It is found again once the page is looked at.
    a.core.send(Command::ShowEngines(true));
    a.wait("it is found again", PATIENCE, |now| found(now).len() == 1);
}

#[test]
fn a_is_answered_by_b() {
    let (a, b, _) = pair(streaming());
    assert_eq!(a.offers(), [B_MODEL]);
    assert_eq!(b.offers(), [B_MODEL]);
    let asks = [chat(Some(B_MODEL)), chat(None)];
    for (count, (body, as_got)) in (1..).zip(asks.iter().zip([asks[0].clone(), chat_here()])) {
        let answer = a.ask(body);
        assert_eq!(answer.status, 200, "{answer:?}");
        assert_eq!(answer.header("content-type"), Some("text/event-stream"));
        assert_eq!(answer.body, streamed_by_b());
        let got = b.engine.got().last().cloned().unwrap();
        assert_eq!((got.path.as_str(), got.body), ("/v1/chat/completions", as_got));

        let row = &a.all_done(count)[0];
        assert_eq!(row.model.as_deref(), Some(B_MODEL));
        assert_eq!(row.asked_by, AskedBy::You);
        assert_eq!(row.served_by, Some(ServedBy::Machine(named("Ben"))));
        assert_eq!((row.tokens, row.tokens_exact), (Some(8), true));
        let row = &b.all_done(count)[0];
        assert_eq!(row.model.as_deref(), Some(B_MODEL));
        assert_eq!(row.asked_by, AskedBy::Machine(named("Anna")));
        assert_eq!(row.served_by, Some(ServedBy::ThisMachine));
    }
    assert_eq!(a.engine.got().len(), 0);
    assert_eq!(b.engine.got().len(), 2);
}

#[test]
fn anna_gets_the_whole_answer_before_ben_restarts() {
    let update = Arc::new(ReadyForRestart::default());
    let captured = update.clone();
    let control: Arc<dyn UpdateControl> = update.clone();
    let start: StartUpdate = Box::new(move |sink| {
        *captured.sink.lock().unwrap() = Some(sink);
        Ok(control)
    });
    let b = Machine::with_update("Ben", Some(B_MODEL), stopping(), start);
    let a = Machine::new("Anna", None, StandIn::whole());
    let invitation = a.create("Home");
    b.join(&invitation);
    a.sees(&b, MachineState::Ready, MEETING);
    b.sees(&a, MachineState::NoModel, MEETING);

    let mut client = a.send(&chat(Some(B_MODEL)));
    begins(&mut client);
    let version: Version = "99.0.0".parse().unwrap();
    let release = Release { version, size: 1, sha256: [0; 32] };
    let sink = update.sink.lock().unwrap().clone().expect("the update sink");
    b.core.send(Command::CheckForUpdate);
    let deadline = Instant::now() + PATIENCE;
    while update.checks.load(SeqCst) == 0 {
        assert!(Instant::now() < deadline, "Ben did not ask for a check");
        thread::sleep(Duration::from_millis(5));
    }
    sink(UpdateNews::Checked(Ok(Some(release))));
    let found = UpdateLine::Found { version };
    b.wait("the update is found", PATIENCE, |now| {
        now.update.as_ref().and_then(|update| update.line) == Some(found)
    });
    b.core.send(Command::InstallUpdate);
    b.wait("the download begins", PATIENCE, |now| {
        matches!(
            now.update.as_ref().and_then(|update| update.line),
            Some(UpdateLine::Downloading { .. })
        )
    });
    let fetch = update.fetched.lock().unwrap().last().copied().expect("a fetch");
    sink(UpdateNews::Ready { fetch });
    let waiting = UpdateLine::Waiting { version };
    b.wait("Ben waits to restart", PATIENCE, |now| {
        now.update.as_ref().and_then(|update| update.line) == Some(waiting)
    });
    a.sees(&b, MachineState::NotSharing, HEARD_WITHIN);
    // Several ticks pass while Anna's answer is still held.
    thread::sleep(Duration::from_millis(600));
    assert_eq!(
        b.latest().update.as_ref().and_then(|update| update.line),
        Some(waiting),
        "Ben restarted while Anna's answer was still due"
    );
    assert!(!update.swapped.load(SeqCst), "the program was swapped while an answer was owed");
    let reader = thread::spawn(move || rest(&mut client));
    b.engine.release();
    b.wait("Ben restarts", PATIENCE, |now| {
        now.update.as_ref().and_then(|update| update.line) == Some(UpdateLine::Restarting)
    });
    assert!(update.swapped.load(SeqCst));
    // Ben ends as the app does when its window closes; Anna still gets all of it.
    drop(b);
    assert_eq!(reader.join().expect("the reader"), LAST.to_owned() + DONE);
    a.last_row(RequestState::Done, PATIENCE);
}

#[test]
fn each_asks_the_other_at_once() {
    let a = Machine::new("Anna", Some("a-model"), stopping());
    let b = Machine::new("Ben", Some(B_MODEL), stopping());
    b.join(&a.create("Home"));
    a.sees(&b, MachineState::Ready, MEETING);
    b.sees(&a, MachineState::Ready, MEETING);
    assert_eq!(a.offers().len(), 2);
    let mut answers = [a.send(&chat(Some(B_MODEL))), b.send(&chat(Some("a-model")))];
    // Each is with the other's engine while the other one is.
    answers.iter_mut().for_each(begins);
    a.sees(&b, MachineState::Answering, HEARD_WITHIN);
    b.sees(&a, MachineState::Answering, HEARD_WITHIN);
    a.engine.release();
    b.engine.release();
    for client in &mut answers {
        assert_eq!(rest(client), LAST.to_owned() + DONE);
    }
    assert_eq!((a.engine.got().len(), b.engine.got().len()), (1, 1));
}

#[test]
fn a_s_client_leaves() {
    let (a, b, _) = pair(stopping());
    let mut leaves = a.send(&chat(Some(B_MODEL)));
    begins(&mut leaves);
    let mut own = b.send(&chat(Some(B_MODEL)));
    b.wait("its own request waits", PATIENCE, |now| now.activity.queued == 1);
    let left = Instant::now();
    drop(leaves);
    b.engine.wait_until_abandoned(0);
    let let_go = left.elapsed();
    assert!(let_go < Duration::from_secs(1), "{let_go:?}");
    begins(&mut own);
    b.engine.release();
    assert_eq!(rest(&mut own), LAST.to_owned() + DONE);
    a.last_row(RequestState::Cancelled, PATIENCE);
    b.wait("the row of Anna's request says that it left", PATIENCE, |now| {
        now.activity.recent[1].state == RequestState::Cancelled
    });
}

/// The one that is with the engine runs to its end.
#[test]
fn b_stops_sharing() {
    let (a, b, invitation) = pair(stopping());
    let member = Member::new(&invitation);
    member.meet(b.peer(), |link| matches!(link, Link::Direct { .. }));
    let mut first = a.send(&chat(Some(B_MODEL)));
    begins(&mut first);
    let mut second = a.send(&chat(Some(B_MODEL)));
    b.wait("the second one waits", PATIENCE, |now| now.activity.queued == 1);
    b.core.send(Command::SetSharing(false));
    a.sees(&b, MachineState::NotSharing, HEARD_WITHIN);
    assert_eq!(a.offers(), [""; 0]);
    a.has_nobody_to_ask();
    let refused = second.answer().unwrap();
    assert_eq!((refused.status, refused.code()), (503, json!("not_sharing")));
    // Nor is one answered that comes all the same: whoever sends it may not have heard yet.
    let refused = member.ask(b.peer(), &asks_as_member()).answer().unwrap();
    assert_eq!((refused.status, refused.code()), (503, json!("not_sharing")));
    b.engine.release();
    assert_eq!(rest(&mut first), LAST.to_owned() + DONE);
    assert_eq!(b.engine.got().len(), 1);
    // And back.
    b.core.send(Command::SetSharing(true));
    a.sees(&b, MachineState::Ready, HEARD_WITHIN);
    assert_eq!(a.offers(), [B_MODEL]);
}

/// Its owner ends the program, whoever uses it.
#[test]
fn b_s_engine_ends() {
    let (a, b, _) = pair(stopping());
    let mut client = a.send(&chat(Some(B_MODEL)));
    begins(&mut client);
    b.engine.end();
    breaks_off(&mut client, HEARD_WITHIN);
    b.wait("it is known that the engine has ended", PATIENCE, |now| {
        now.engines[0].running == EngineRunning::NotRunning
    });
    a.sees(&b, MachineState::NoModel, HEARD_WITHIN);
    assert_eq!(a.offers(), [""; 0]);
    a.last_row(RequestState::CutOff, PATIENCE);
    a.has_nobody_to_ask();
}

/// Its only network, with a request of the other one under way.
#[test]
fn b_leaves() {
    let (a, b, invitation) = pair(stopping());
    let mut client = a.send(&chat(Some(B_MODEL)));
    begins(&mut client);
    b.leave(&invitation);
    breaks_off(&mut client, HEARD_WITHIN);
    a.wait("Ben is gone", HEARD_WITHIN, |now| now.network.machines.is_empty());
    assert_eq!(a.offers(), [""; 0]);
    a.last_row(RequestState::CutOff, PATIENCE);
    b.engine.wait_until_abandoned(0);
    b.wait("its node has ended", PATIENCE, |now| now.network.node == NodeState::Off);
    assert_eq!(b.latest().network.machines, []);
    a.has_nobody_to_ask();
}

/// The one that asks leaves the network that it asked through.
#[test]
fn a_leaves() {
    let (a, b, invitation) = pair(stopping());
    let mut client = a.send(&chat(Some(B_MODEL)));
    begins(&mut client);
    a.leave(&invitation);
    breaks_off(&mut client, HEARD_WITHIN);
    a.last_row(RequestState::CutOff, PATIENCE);
    b.last_row(RequestState::Cancelled, HEARD_WITHIN);
    b.engine.wait_until_abandoned(0);
    b.wait("Anna is gone", HEARD_WITHIN, |now| now.network.machines.is_empty());
    assert_eq!(a.offers(), [""; 0]);
    a.has_nobody_to_ask();
}

/// It is still a member, and offline. Nobody has to wait for it to be missed.
#[test]
fn a_quits() {
    let (a, b, _) = pair(stopping());
    let mut client = a.send(&chat(Some(B_MODEL)));
    begins(&mut client);
    a.core.shutdown();
    breaks_off(&mut client, HEARD_WITHIN);
    b.last_row(RequestState::Cancelled, HEARD_WITHIN);
    b.engine.wait_until_abandoned(0);
    b.wait("Anna is offline", HEARD_WITHIN, |now| {
        now.network.machines.iter().all(|one| one.state == MachineState::Offline)
    });
    assert_eq!(b.latest().network.machines.len(), 1);
}

/// Whoever of the two leaves one of them.
#[test]
fn a_network_that_is_left_is_nothing_to_a_request_if_there_is_another() {
    let (a, b, first) = pair(stopping());
    let (second, third) = (a.create("Work"), a.create("Club"));
    b.join(&second);
    b.join(&third);
    let shares = |one: &Machine, other: &Machine, networks: &[&String], within| {
        let ids: Vec<_> = networks.iter().map(|invitation| id_of(invitation)).collect();
        let what = format!("{} shares {} networks", other.name, ids.len());
        one.wait(&what, within, |now| seen(now, other).is_some_and(|seen| seen.networks == ids));
    };
    for (one, other) in [(&a, &b), (&b, &a)] {
        shares(one, other, &[&first, &second, &third], MEETING);
    }
    for (leaves, stays, left, still) in
        [(&b, &a, &first, &[&second, &third][..]), (&a, &b, &second, &[&third])]
    {
        let mut client = a.send(&chat(Some(B_MODEL)));
        begins(&mut client);
        leaves.leave(left);
        shares(stays, leaves, still, HEARD_WITHIN);
        shares(leaves, stays, still, HEARD_WITHIN);
        b.engine.release();
        assert_eq!(rest(&mut client), LAST.to_owned() + DONE);
        a.last_row(RequestState::Done, PATIENCE);
    }
    a.sees(&b, MachineState::Ready, HEARD_WITHIN);
}

#[test]
fn b_s_node_dies_mid_answer() {
    let (a, b, _) = pair(stopping());
    let mut client = a.send(&chat(Some(B_MODEL)));
    begins(&mut client);
    b.node.lock().unwrap().as_ref().unwrap().break_node();
    // It says no goodbye. The pings of the other one are what notices.
    breaks_off(&mut client, Duration::from_secs(60));
    let row = a.last_row(RequestState::CutOff, PATIENCE);
    assert_eq!(row.served_by, Some(ServedBy::Machine(named("Ben"))));
    a.misses(&b);
    b.engine.wait_until_abandoned(0);
    b.wait("its node is said to have ended", PATIENCE, |now| {
        now.network.node == NodeState::Failed(NodeProblem::Ended)
    });
}

/// Though that one is busy each time, and the other is not.
#[test]
fn a_conversation_stays_with_one_of_two() {
    let (a, others, _) = trio(stopping);
    let mut client = a.send(&turn(1));
    let (its, other) = who_is_asked(others);
    begins(&mut client);
    its.engine.release();
    assert_eq!(rest(&mut client), LAST.to_owned() + DONE);
    for number in 2..=4 {
        a.hears(&its, 0, 0);
        let mut own = its.send(&chat(None));
        begins(&mut own);
        a.hears(&its, 1, 0);
        let mut client = a.send(&turn(number));
        its.wait("the next turn waits", PATIENCE, |now| now.activity.queued == 1);
        its.engine.release();
        assert_eq!(rest(&mut own), LAST.to_owned() + DONE);
        begins(&mut client);
        its.engine.release();
        assert_eq!(rest(&mut client), LAST.to_owned() + DONE);
    }
    let own = chat_here;
    let all = [turn(1), own(), turn(2), own(), turn(3), own(), turn(4)];
    assert_eq!(its.engine.bodies(), all);
    assert_eq!(other.engine.bodies(), [""; 0]);

    for row in a.all_done(4).iter() {
        assert_eq!(row.served_by, Some(ServedBy::Machine(named(its.name))));
        assert_eq!(row.also_sent_to, []);
    }
    let askers: Vec<_> = its.all_done(7).iter().map(|row| row.asked_by.clone()).collect();
    let anna = || AskedBy::Machine(named("Anna"));
    let you = || AskedBy::You;
    assert_eq!(askers, [anna(), you(), anna(), you(), anna(), you(), anna()]);
    assert_eq!(other.latest().activity, Activity::default());
}

/// The one that has the conversation quits. It has said goodbye, so it is not even tried.
#[test]
fn the_other_takes_over() {
    let (a, others, _) = trio(streaming);
    for number in 1..=2 {
        assert_eq!(a.ask(&turn(number)).body, streamed_by_b());
    }
    let (its, other) = who_is_asked(others);
    assert_eq!(its.engine.bodies(), [turn(1), turn(2)]);
    its.core.shutdown();
    a.wait("the one that quit is offline", HEARD_WITHIN, |now| {
        let mut machines = now.network.machines.iter();
        machines.any(|one| one.name == its.name && one.state == MachineState::Offline)
    });
    for number in 3..=4 {
        let answer = a.ask(&turn(number));
        assert_eq!((answer.status, answer.body), (200, streamed_by_b()));
        let row = &a.all_done(number)[0];
        assert_eq!(row.served_by, Some(ServedBy::Machine(named(other.name))));
        assert_eq!(row.also_sent_to, []);
    }
    assert_eq!(other.engine.bodies(), [turn(3), turn(4)]);
    assert_eq!(its.engine.got().len(), 2);
}

/// While it reads the prompt. It has said 200 by then, which the client has not been told.
#[test]
fn a_node_that_dies_silently() {
    let (a, others, _) = trio(reading);
    let mut client = a.send(&turn(1));
    let (dies, other) = who_is_asked(others);
    // What it says after it has sent the head of its answer is heard. That comes on another stream, so
    // it is all but certain, and not more, that the head has come too. If it has not, the test proves
    // less, and passes.
    a.hears(&dies, 1, 0);
    let mut own = dies.send(&chat(None));
    a.hears(&dies, 1, 1);
    has_nothing(&client);
    other.engine.release();
    dies.node.lock().unwrap().as_ref().unwrap().break_node();

    client.0.get_ref().set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    let answer = client.answer().unwrap();
    assert_eq!((answer.status, &answer.body), (200, &streamed_by_b()));
    assert_eq!(answer.header("content-type"), Some("text/event-stream"));
    assert_eq!(other.engine.bodies(), [turn(1)]);
    let row = a.last_row(RequestState::Done, PATIENCE);
    assert_eq!(row.served_by, Some(ServedBy::Machine(named(other.name))));
    assert_eq!(row.also_sent_to, [named(dies.name)]);
    assert_eq!((row.tokens, row.tokens_exact), (Some(8), true));
    a.misses(&dies);
    // Its engine is free for its own user.
    dies.engine.wait_until_abandoned(0);
    dies.engine.release();
    assert_eq!(own.answer().unwrap().body, STREAMED.concat());
    assert_eq!(dies.engine.bodies(), [turn(1), chat_here()]);
}

#[test]
fn a_busy_machine_lets_a_friend_help() {
    let (a, [b, c], _) = trio(stopping);
    let mut first = b.send(&turn(1));
    begins(&mut first);
    a.hears(&b, 1, 0);
    // Nobody has said that anything may leave.
    let mut stays = b.send(&turn(2));
    a.hears(&b, 1, 1);
    a.hears(&c, 0, 0);
    assert_eq!(b.latest().activity.queued, 1);

    b.set_overflow(true);
    let mut leaves = b.send(&turn(3));
    begins(&mut leaves);
    assert_eq!(c.engine.bodies(), [turn(3)]);
    let row = b.last_row(RequestState::Generating, PATIENCE);
    assert_eq!(row.served_by, Some(ServedBy::Machine(named("Cleo"))));
    a.hears(&c, 1, 0);
    a.hears(&b, 1, 1);
    c.engine.release();
    assert_eq!(rest(&mut leaves), LAST.to_owned() + DONE);
    let row = b.last_row(RequestState::Done, PATIENCE);
    assert_eq!(row.served_by, Some(ServedBy::Machine(named("Cleo"))));
    assert_eq!(c.last_row(RequestState::Done, PATIENCE).asked_by, AskedBy::Machine(named("Ben")));
    a.hears(&c, 0, 0);

    // The one that came before that stays where it is.
    b.engine.release();
    assert_eq!(rest(&mut first), LAST.to_owned() + DONE);
    begins(&mut stays);
    a.hears(&b, 1, 0);
    b.set_overflow(false);
    let mut last = b.send(&turn(4));
    a.hears(&b, 1, 1);
    b.engine.release();
    assert_eq!(rest(&mut stays), LAST.to_owned() + DONE);
    begins(&mut last);
    b.engine.release();
    assert_eq!(rest(&mut last), LAST.to_owned() + DONE);
    a.hears(&b, 0, 0);
    a.hears(&c, 0, 0);
    assert_eq!(b.engine.bodies(), [turn(1), turn(2), turn(4)]);
    assert_eq!(c.engine.got().len(), 1);

    // One that was away has never counted as one that waits here, nor as more than one there.
    let mut updates = a.updates.borrow_mut();
    while let Ok(now) = updates.try_recv() {
        for (machine, most) in [(&b, 2), (&c, 1)] {
            let Some(seen) = seen(&now, machine) else { continue };
            assert!(seen.running <= 1 && seen.running + seen.waiting <= most, "{seen:?}");
        }
    }
}

/// It announces itself where the two do, and cannot prove that it belongs there.
#[test]
fn a_third_who_is_only_connected() {
    let (a, b, invitation) = pair(streaming());
    let third = Outsider::start(&NET, &code_in(&invitation));
    let ids = [&a, &b].map(Machine::peer);
    for id in ids {
        let deadline = Instant::now() + MEETING;
        while !third.is_connected_to(id) {
            assert!(Instant::now() < deadline, "not connected in time");
            thread::sleep(Duration::from_millis(20));
        }
    }
    let status = format!("GET {STATUS_PATH} HTTP/1.1\r\nHost: b\r\n\r\n");
    let asked = post_to(
        "/v1/chat/completions",
        &format!("{MODEL_HEADER}: {B_MODEL}\r\n"),
        &chat(Some(B_MODEL)),
    );
    let answers = [status, asked].map(|request| third.open(ids[1], request.into()));
    for answer in answers {
        // It is told that there will be none.
        assert_eq!(answer.recv_timeout(PATIENCE), Err(RecvTimeoutError::Disconnected));
    }
    assert_eq!(b.engine.got().len(), 0);
    assert_eq!(b.latest().activity, Activity::default());
    for machine in [&a, &b] {
        assert_eq!(machine.latest().network.machines.len(), 1);
    }
}

/// How many pieces of 64 KiB a large answer has.
const PIECES: usize = 512;

/// Not two pieces are the same.
fn piece(at: usize) -> String {
    format!("data: {{\"a\":\"{}\"}}\n\n", format!("{at:08}").repeat(8 * 1024))
}

/// More than all that is between the two can hold, so whoever writes has to wait for whoever reads.
#[test]
fn large_bodies_go_both_ways() {
    let sent = Arc::<AtomicUsize>::default();
    let count = sent.clone();
    let (a, b, _) = pair(StandIn::start(move |call| {
        call.stream()?;
        for at in 0..PIECES {
            call.piece(&piece(at))?;
            count.fetch_add(1, SeqCst);
        }
        call.end()
    }));
    let words: String = (0..1_500_000).map(|at| format!("{at:07} ")).collect();
    let body = json!({ "model": B_MODEL, "stream": true, "stop": words }).to_string();
    let mut client = a.send(&body);
    b.engine.wait_for_requests(1);
    assert!(b.engine.got()[0].body == body, "another request");
    assert_eq!(client.head().unwrap().status, 200);

    // Nobody reads on, and before long nobody writes.
    let (deadline, mut last) = (Instant::now() + PATIENCE, (Instant::now(), 0));
    while last.1 == 0 || last.0.elapsed() < Duration::from_millis(500) {
        assert!(Instant::now() < deadline, "the engine is never held up");
        let now = sent.load(SeqCst);
        if now != last.1 {
            last = (Instant::now(), now);
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(last.1 < PIECES, "all of it was sent to nobody");

    let answer = rest(&mut client);
    assert!(answer == (0..PIECES).map(piece).collect::<String>(), "another answer");
    a.last_row(RequestState::Done, PATIENCE);
    b.last_row(RequestState::Done, PATIENCE);
}

/// A member whose streams the test opens, and that asks what the test writes.
pub(crate) struct Member {
    node: Handle,
    _dir: TempDir,
}

impl Member {
    pub(crate) fn new(invitation: &str) -> Self {
        Self::with(invitation, |_| {})
    }

    pub(crate) fn with(invitation: &str, set: impl FnOnce(&mut TestSwitches)) -> Self {
        let dir = tempdir().unwrap();
        let (identity, _) = Identity::load_or_create(dir.path()).unwrap();
        let mut options = Options::on_test_net(identity, &NET);
        set(&mut options.test);
        let node = mesh_net::start(options).unwrap();
        node.join(code_in(invitation), Vec::new());
        Self { node, _dir: dir }
    }

    /// Waits until this end has verified `peer`, and has such a connection to it.
    #[track_caller]
    pub(crate) fn meet(&self, peer: PeerId, is_so: impl Fn(Link) -> bool) {
        let deadline = Instant::now() + MEETING;
        loop {
            let status = self.node.status();
            let mut members = status.networks.iter().flat_map(|network| &network.members);
            if members.any(|member| {
                let is_verified = member.state == MemberState::Verified;
                member.peer_id == peer && is_verified && is_so(member.link)
            }) {
                return;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "not met in time: {status:#?}");
            self.node.next(status.revision, left);
        }
    }

    /// Opens a stream and writes a request to it. The sending half stays open.
    #[track_caller]
    pub(crate) fn ask(&self, peer: PeerId, request: &str) -> Client<Piped<MemberStream>> {
        let opened = self.node.streams();
        let opened = runtime().block_on(async move { opened.open(peer, Need::Any).await });
        let mut client = Client(BufReader::new(Piped::new(opened.unwrap())));
        client.send(request);
        client
    }
}

pub(crate) fn asks_as_member() -> String {
    let named = format!("{MODEL_HEADER}: {B_MODEL}\r\n");
    post_to("/v1/chat/completions", &named, &chat(Some(B_MODEL)))
}

/// One that says nothing more is still there, and one that is gone is not waited for.
#[test]
fn a_member_that_leaves_its_sending_half_open() {
    let b = Machine::new("Ben", Some(B_MODEL), stopping());
    let invitation = b.create("Home");
    let member = Member::new(&invitation);
    let id = b.peer();
    member.meet(id, |link| matches!(link, Link::Direct { .. }));
    let mut client = member.ask(id, &asks_as_member());
    let mut status = member.ask(id, &format!("GET {STATUS_PATH} HTTP/1.1\r\nHost: b\r\n\r\n"));
    assert_eq!(status.head().unwrap().status, 200);
    // The request is watched for a second and more: there is one status a second at most.
    let running = |line: &str| serde_json::from_str::<Value>(line).unwrap()["running"].clone();
    let mut line = status.piece().unwrap().unwrap();
    while running(&line) != 1 {
        line = status.piece().unwrap().unwrap();
    }
    assert_eq!(client.head().unwrap().status, 200);
    b.engine.release();
    let mut answer = String::new();
    while let Some(piece) = client.piece().unwrap() {
        answer += &piece;
    }
    assert_eq!(answer, streamed_by_b());
    b.last_row(RequestState::Done, PATIENCE);

    let mut client = member.ask(id, &asks_as_member());
    assert_eq!(client.head().unwrap().status, 200);
    let gone = Instant::now();
    drop(client);
    b.engine.wait_until_abandoned(1);
    assert!(gone.elapsed() < Duration::from_secs(2), "{:?}", gone.elapsed());
    b.last_row(RequestState::Cancelled, PATIENCE);
}

/// The proxy gives a stream a second to be closed at both ends, and this asker does not close its
/// own. Then the stream is dropped, with most of the answer still to be sent: the asker's machine
/// takes nothing in the meantime.
fn arrives_after_the_stream_was_dropped(over: Transport, bytes: usize) {
    let words: String = (0..bytes / 8).map(|at| format!("{at:07} ")).collect();
    let answer = json!({ "a": words }).to_string();
    let whole = answer.clone();
    let engine = StandIn::start(move |call| {
        call.hold()?;
        call.json(200, &whole)
    });
    let b = Machine::new("Ben", Some(B_MODEL), engine);
    // Two that speak both may settle on either.
    let member = Member::with(&b.create("Home"), |test| {
        test.no_quic = over == Transport::Tcp;
        test.no_tcp = over == Transport::Quic;
    });
    let id = b.peer();
    member.meet(id, |link| matches!(link, Link::Direct { transport, .. } if transport == over));
    let mut client = member.ask(id, &asks_as_member());
    b.engine.wait_for_requests(1);
    let frozen = member.node.streams().freeze_node();
    b.engine.release();
    b.last_row(RequestState::Done, PATIENCE);
    // Not for things to settle: it is the second that the proxy gives, and one more.
    thread::sleep(Limits::APP.drain + Duration::from_secs(1));
    drop(frozen);
    let got = client.answer().unwrap();
    assert_eq!(got.status, 200);
    assert!(got.body == answer, "{} bytes of {}", got.body.len(), answer.len());
    assert_eq!(client.0.read(&mut [0]).unwrap(), 0, "more than the answer");
    // While the other end has the stream it takes whatever comes, and throws it away. This is far more
    // than one takes that nobody reads.
    let mut stream = client.0.into_inner().into_stream();
    let more = vec![0; 2 << 20];
    let taken = runtime().block_on(async { timeout(PATIENCE / 8, stream.write_all(&more)).await });
    assert!(!matches!(taken, Ok(Ok(()))), "the stream was not dropped");
}

/// As much as is taken from the writer while nobody reads.
#[test]
fn an_answer_arrives_after_its_stream_was_dropped_over_quic() {
    arrives_after_the_stream_was_dropped(Transport::Quic, 5 << 20);
}

#[test]
fn an_answer_arrives_after_its_stream_was_dropped_over_tcp() {
    arrives_after_the_stream_was_dropped(Transport::Tcp, 200_000);
}

/// It has seen the proof of the other one, which has yet to see its own.
#[test]
fn a_member_that_asks_before_it_is_verified() {
    let b = Machine::new("Ben", Some(B_MODEL), streaming());
    let invitation = b.create("Home");
    let member = Member::with(&invitation, |test| test.proves_after = Duration::from_secs(4));
    let id = b.peer();
    member.meet(id, |link| link != Link::None);
    let mut status = member.ask(id, &format!("GET {STATUS_PATH} HTTP/1.1\r\nHost: b\r\n\r\n"));
    let mut client = member.ask(id, &asks_as_member());
    assert_eq!(b.latest().network.machines, [], "it is verified too soon for this test");
    assert_eq!(b.engine.got().len(), 0);

    assert_eq!(status.head().unwrap().status, 200);
    let line: Value = serde_json::from_str(&status.piece().unwrap().unwrap()).unwrap();
    assert_eq!((&line["name"], &line["models"][0]["name"]), (&json!("Ben"), &json!(B_MODEL)));
    assert_eq!(client.answer().unwrap().body, streamed_by_b());
    b.wait("the member is seen", HEARD_WITHIN, |now| now.network.machines.len() == 1);
    assert_eq!(b.engine.got().len(), 1);
}

/// Waits until nobody writes there any more: a machine that ends waits for a slow disk no longer than a
/// second.
#[track_caller]
pub(crate) fn wait_written(dir: &TempDir) {
    let deadline = Instant::now() + PATIENCE;
    while FileLock::take(&dir.path().join("settings/network.lock")).is_err() {
        assert!(Instant::now() < deadline, "the folder stays locked");
        thread::sleep(Duration::from_millis(10));
    }
}

/// What a machine that has ended remembers.
#[track_caller]
pub(crate) fn remembered(dir: &TempDir) -> Value {
    wait_written(dir);
    let file = std::fs::read(dir.path().join("settings/friends.json")).unwrap();
    serde_json::from_slice(&file).unwrap()
}

/// Whether the one that remembers `a` can reach the one that remembers `b`: at the relay which that one
/// is to have again. Nothing else leads from one to the other here without a server.
fn knows_way(a: &Value, b: &Value) -> bool {
    let Some(relay) = b["relay"]["peer"].as_str() else { return false };
    let friends = a["networks"].as_object().unwrap().values().flat_map(|of| of.as_array().unwrap());
    let mut said = friends.flat_map(|friend| friend["said"].as_array().unwrap());
    said.any(|addr| addr[0].as_str().unwrap().contains(relay))
}

#[test]
fn anna_and_ben_restarted_meet_without_the_servers() {
    let start = |dir: Arc<TempDir>, name, model| {
        Machine::in_folder(dir, &FORGETFUL_NET, name, model, streaming(), |_| Vec::new())
    };
    let new = || Arc::new(tempdir().unwrap());
    let (a, b) = (start(new(), "Anna", None), start(new(), "Ben", Some(B_MODEL)));
    b.join(&a.create("Home"));
    a.sees(&b, MachineState::Ready, MEETING);
    b.sees(&a, MachineState::NoModel, MEETING);
    let [a, b] = [a, b].map(|machine| {
        machine.core.shutdown();
        machine.dir
    });
    let (of_a, of_b) = (remembered(&a), remembered(&b));
    assert!(knows_way(&of_a, &of_b) || knows_way(&of_b, &of_a), "neither knows the other's relay");
    FORGETFUL_NET.forget_announcements();

    let (a, b) = (start(a, "Anna", None), start(b, "Ben", Some(B_MODEL)));
    a.sees(&b, MachineState::Ready, MEETING);
    b.sees(&a, MachineState::NoModel, MEETING);
    let answer = a.ask(&chat(Some(B_MODEL)));
    assert_eq!((answer.status, answer.body), (200, streamed_by_b()));
    assert_eq!((a.engine.got().len(), b.engine.got().len()), (0, 1));
    assert_eq!(a.all_done(1)[0].served_by, Some(ServedBy::Machine(named("Ben"))));
    has_named_nobody([&a, &b]);
}

#[track_caller]
pub(crate) fn has_named_nobody(machines: [&Machine; 2]) {
    for machine in machines {
        let told = machine.told.lock().unwrap();
        let found = told.iter().filter(|news| news.contains("machines: "));
        let mut found = found.filter(|news| !news.contains("machines: 0"));
        assert!(found.next().is_none(), "{}: a server has named somebody", machine.name);
    }
}

#[test]
fn ben_joins_with_anna_s_invitation_while_no_server_knows_the_key() {
    SILENT_NET.forget_announcements();
    let start = |name, model| {
        let dir = Arc::new(tempdir().unwrap());
        Machine::in_folder(dir, &SILENT_NET, name, model, streaming(), |_| Vec::new())
    };
    let (a, b) = (start("Anna", None), start("Ben", Some(B_MODEL)));
    a.create("Home");
    let invitation = a.invites();
    b.join(&invitation);
    a.sees(&b, MachineState::Ready, MEETING);
    b.sees(&a, MachineState::NoModel, MEETING);
    has_named_nobody([&a, &b]);
    let answer = a.ask(&chat(Some(B_MODEL)));
    assert_eq!((answer.status, answer.body), (200, streamed_by_b()));
}

/// As when the app is started twice, and nothing stops the second copy.
#[test]
fn two_machines_with_the_same_folder_do_not_fall_over() {
    let (first, b, _) = pair(streaming());
    let dir = first.dir.clone();
    let second = Machine::in_folder(dir.clone(), &NET, "Anna", None, streaming(), |_| Vec::new());
    second.wait("the first one has the networks", PATIENCE, |now| {
        now.network.node == NodeState::Failed(NodeProblem::InUse)
    });
    assert_eq!(first.ask(&chat(Some(B_MODEL))).status, 200);
    first.core.shutdown();
    let kept = remembered(&dir);
    second.core.send(Command::RetryNetwork);
    second.sees(&b, MachineState::Ready, MEETING);
    assert_eq!(second.ask(&chat(Some(B_MODEL))).body, streamed_by_b());
    second.core.shutdown();
    let friends = |file: &Value| {
        let networks = file["networks"].as_object().unwrap().iter();
        let of = |(id, of): (&String, &Value)| (id.clone(), of[0]["peer"].clone(), of[1].clone());
        networks.map(of).collect::<Vec<_>>()
    };
    assert_eq!(friends(&remembered(&dir)), friends(&kept));
    assert_eq!(friends(&kept).len(), 1);
    assert!(friends(&kept)[0].1.is_string());
    assert!(!dir.path().join("settings/friends.json.bad").exists());
}

/// As when the app was gone before that was written.
#[test]
fn friends_of_a_network_that_was_left_are_gone_after_the_next_start() {
    let dir = tempdir().unwrap();
    let settings = dir.path().join("settings");
    std::fs::create_dir(&settings).unwrap();
    std::fs::write(settings.join("networks.json"), r#"{"chosen":null,"networks":[]}"#).unwrap();
    let x = InviteCode::generate().network_id();
    friends::write(&settings, &friends::remembering(&[(x, &[PeerId::random()])]));
    let a = Machine::in_folder(dir.into(), &NET, "Anna", None, streaming(), |_| Vec::new());
    let deadline = Instant::now() + PATIENCE;
    while friends::friends_in(&settings, x).is_some() {
        assert!(Instant::now() < deadline, "they stay");
        thread::sleep(Duration::from_millis(10));
    }
    a.core.shutdown();
}

/// Neither occurs anywhere by chance.
pub(crate) const PROMPT: &str = "Vq7-prompt-marker-81c6e0";
pub(crate) const REPLY: &str = "Kx2-answer-marker-f59d3b";

#[test]
fn nothing_leaks() {
    // What whoever gets the next request does first.
    let (refuses, holds) = (Arc::<AtomicBool>::default(), Arc::<AtomicBool>::default());
    let (a, [b, c], invitation) = trio(|| {
        let (refuses, holds) = (refuses.clone(), holds.clone());
        StandIn::start(move |call| {
            if refuses.swap(false, SeqCst) {
                return call.json(500, &json!({ "error": { "message": REPLY } }).to_string());
            }
            if holds.swap(false, SeqCst) {
                call.hold()?;
            }
            if call.is_streamed() {
                call.stream()?;
                call.piece(&WORD.replace("filler", REPLY))?;
                call.piece(LAST)?;
                call.piece(DONE)?;
                return call.end();
            }
            call.json(200, &WHOLE.replace("filler", REPLY))
        })
    });
    let first = a.invites();
    b.create("Work");
    c.create("Club");
    let (second, third) = (b.invites(), c.invites());
    let ways = [&first, &second, &third].map(|text| text.split_once(" +").unwrap().1.to_string());
    for (machine, other) in [(&a, &second), (&a, &third), (&b, &third), (&c, &second)] {
        machine.join(other);
    }
    let says = |model: Option<&str>, stream| {
        let messages = [json!({ "role": "user", "content": PROMPT })];
        let mut body = json!({ "stream": stream, "messages": messages });
        if let Some(model) = model {
            body["model"] = model.into();
        }
        body.to_string()
    };
    // One that leaves a busy machine. Cleo has had nothing to do yet, so she is free.
    holds.store(true, SeqCst);
    let mut held = b.send(&says(None, true));
    // Until it does, the next one could be held in its place.
    b.wait("its engine holds the request", PATIENCE, |_| !holds.load(SeqCst));
    b.set_overflow(true);
    assert!(b.ask(&says(None, true)).body.contains(REPLY));
    let row = b.last_row(RequestState::Done, PATIENCE);
    assert_eq!(row.served_by, Some(ServedBy::Machine(named("Cleo"))));
    b.engine.release();
    assert!(held.answer().unwrap().body.contains(REPLY));
    for (model, stream) in [(Some(B_MODEL), true), (None, false), (Some("nobody-has-it"), true)] {
        for machine in [&a, &b, &c] {
            let answer = machine.ask(&says(model, stream));
            assert_eq!(answer.body.contains(REPLY), answer.status == 200, "{answer:?}");
            assert_eq!(answer.status == 200, model != Some("nobody-has-it"), "{answer:?}");
        }
    }
    // One that the first member fails and the second answers.
    refuses.store(true, SeqCst);
    assert!(a.ask(&says(None, true)).body.contains(REPLY));
    assert_eq!(a.last_row(RequestState::Done, PATIENCE).also_sent_to.len(), 1);

    let bodies = [&b, &c].map(|machine| machine.engine.bodies()).concat();
    assert!(bodies.iter().all(|body| body.contains(PROMPT)));
    assert_eq!(bodies.len(), 10);
    for machine in [&a, &b, &c] {
        machine.wait("all of them are in Activity", PATIENCE, |now| {
            now.activity.recent.len() >= 3 && now.activity.in_flight == 0
        });
    }
    assert!(a.told.lock().unwrap().iter().any(|news| news.contains("Moved")));

    // Whatever asks for this conversation is known by it.
    let known = fingerprint(&says(None, true), B_MODEL);
    assert_eq!(known, fingerprint(&says(Some(B_MODEL), false), B_MODEL));
    let known = [known.iter().map(|byte| format!("{byte:02x}")).collect(), format!("{known:?}")];
    let codes = [&invitation, &second, &third].map(|text| code_in(text).to_string());
    let bare = codes.iter().map(|code| code.replace('-', ""));
    let secrets: Vec<String> = codes.iter().cloned().chain(bare).chain(ways.clone()).collect();
    let holds = |text: &str, secret: &str| text.to_lowercase().contains(&secret.to_lowercase());
    for machine in [a, b, c] {
        let Machine { name, core, updates, told, dir, .. } = machine;
        // Everything is written once it has ended.
        core.shutdown();
        let mut updates = updates.into_inner();
        let mut texts = Vec::new();
        let mut invited = false;
        while let Ok(snapshot) = updates.try_recv() {
            invited |= snapshot.network.invitation.is_some();
            texts.push(("a snapshot", format!("{snapshot:?} {snapshot:#?}")));
        }
        assert!(invited, "no snapshot of {name} has an open invitation");
        let told = told.lock().unwrap().clone();
        for kind in ["Queued", "Ended", "Refused", "Started", "networks", "tokens_per_sec"] {
            assert!(told.iter().any(|news| news.contains(kind)), "{name}: {kind} was not seen");
        }
        texts.extend(told.into_iter().map(|news| ("an event", news)));
        for (what, text) in &texts {
            let secrets = secrets.iter().chain(&known).map(String::as_str);
            for secret in [PROMPT, REPLY, "Fingerprint"].into_iter().chain(secrets) {
                // Not what it is: this is printed.
                assert!(!holds(text, secret), "{name}: there is a secret in {what}");
            }
            assert!(!holds(text, KEY), "{name}: there is a key in {what}");
        }

        let mut files = Vec::new();
        find_files(dir.path(), &mut files);
        assert!(files.len() >= 4, "{files:?}");
        for file in files {
            let text = String::from_utf8_lossy(&std::fs::read(&file).unwrap()).into_owned();
            let is_networks = file.ends_with("settings/networks.json");
            let is_keys = file.ends_with("settings/engine-keys.json");
            assert_eq!(holds(&text, KEY), is_keys, "{name}: {}", file.display());
            for secret in [PROMPT, REPLY].into_iter().chain(known.iter().map(String::as_str)) {
                assert!(!holds(&text, secret), "{name}: {} has a text", file.display());
            }
            for code in &secrets {
                let is_out = !is_networks && holds(&text, code);
                assert!(!is_out, "{name}: {} has a code", file.display());
            }
            for way in &ways {
                assert!(!holds(&text, way), "{name}: {} has a way", file.display());
            }
            if is_networks {
                assert!(codes.iter().all(|code| holds(&text, code)), "that is where they are");
            }
        }
    }
}

/// What an older version has left stays as it is: it can be all that the user has of a model.
#[test]
fn the_app_starts_no_program_and_writes_only_its_settings() {
    let old = ["models/a.gguf", "models/b.gguf.part", "settings/logs/engine.log"];
    let dir = tempdir().unwrap();
    for name in old {
        let file = dir.path().join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, name).unwrap();
    }
    let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
    #[cfg(windows)]
    let programs = children();
    let a = Machine::new("Anna", None, StandIn::whole());
    let b = Machine::in_folder(dir.into(), &NET, "Ben", Some(B_MODEL), streaming(), |_| Vec::new());
    b.join(&a.create("Home"));
    a.sees(&b, MachineState::Ready, MEETING);
    assert_eq!(a.ask(&chat(Some(B_MODEL))).body, streamed_by_b());
    #[cfg(windows)]
    assert_eq!(children(), programs);
    let [a, b] = [a, b].map(|machine| {
        machine.core.shutdown();
        machine.dir
    });
    #[cfg(windows)]
    assert_eq!(children(), programs);

    let own = [
        "config.json",
        "friend-names.json",
        "friends.json",
        "identity.key",
        "network.lock",
        "networks.json",
    ];
    let own = own.map(|name| format!("settings/{name}"));
    let of_b = old.map(String::from).into_iter().chain(["settings/engine-keys.json".into()]);
    let of_b: Vec<_> = of_b.chain(own.clone()).collect();
    for (dir, expected, folders) in [(&a, &own[..], 1), (&b, &of_b, 2)] {
        wait_written(dir);
        let mut files = Vec::new();
        find_files(dir.path(), &mut files);
        let mut expected: Vec<_> = expected.iter().map(|name| dir.path().join(name)).collect();
        files.sort();
        expected.sort();
        assert_eq!(files, expected);
        // None is there that is empty.
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), folders);
    }
    for name in old {
        assert_eq!(std::fs::read_to_string(b.path().join(name)).unwrap(), name);
    }
}

/// The programs that this one has started and that still run, by their process ids.
#[cfg(windows)]
fn children() -> Vec<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    let mut entry =
        PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut children = Vec::new();
    // SAFETY: the entry can be written and says its size, and the handle is closed once.
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        assert_ne!(all, INVALID_HANDLE_VALUE);
        let mut is_one = Process32FirstW(all, &mut entry);
        while is_one != 0 {
            if entry.th32ParentProcessID == std::process::id() {
                children.push(entry.th32ProcessID);
            }
            is_one = Process32NextW(all, &mut entry);
        }
        CloseHandle(all);
    }
    children.sort();
    children
}

pub(crate) fn find_files(dir: &Path, files: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() { find_files(&path, files) } else { files.push(path) }
    }
}
