//! The core with the engines of the user: the test plays who follows them.

use super::*;
use crate::config::SavedEngine;
use crate::core::engines::Engines;
use crate::core::state::EngineError;
use crate::engines::{EngineId, Found, Leads, News, NewsSink, Silent};
use crate::network::invitation::Hidden;

const KEY: &str = "filler-key-3141";

/// A core whose follower and proxy the test plays.
struct Rig {
    h: CoreHandle,
    follower: Arc<FakeFollower>,
    news: NewsSink,
    requests: Sink,
    serving: ServingCell,
    own: OwnStatus,
    at_work: AtWork,
    updates: Updates,
    temp: tempfile::TempDir,
}

fn rig(setup: impl FnOnce(&mut CoreDeps, &Path)) -> Rig {
    let inbox = inbox();
    let (news, requests) = (inbox.engine_sink(), inbox.request_sink());
    let follower = Arc::new(FakeFollower::default());
    let mut cells = None;
    let (h, temp, updates) = harness_in(inbox, |deps, temp| {
        deps.engines = follower.clone();
        cells = Some((deps.serving.clone(), deps.own.clone(), deps.at_work.clone()));
        setup(deps, temp);
    });
    let (serving, own, at_work) = cells.unwrap();
    Rig { h, follower, news, requests, serving, own, at_work, updates, temp }
}

/// One that begins with these engines in its settings.
fn rig_with(engines: &[(&str, &str)]) -> Rig {
    let engines = engines.iter().map(|(address, name)| saved(address, name)).collect();
    rig(|deps, _| deps.config.as_mut().unwrap().engines = engines)
}

/// One that begins where the other is. The files of that one stay.
fn restarted(before: &Rig) -> Rig {
    let config = saved_config(&before.temp);
    rig(|deps, _| {
        deps.config = Some(config);
        deps.keys_path = keys_path(before);
    })
}

fn keys_path(rig: &Rig) -> PathBuf {
    rig.temp.path().join("engine-keys.json")
}

fn saved(address: &str, name: &str) -> SavedEngine {
    SavedEngine { address: address.into(), name: name.into() }
}

fn address(text: &str) -> Address {
    Address::read(text).unwrap()
}

/// To be followed.
fn engine(id: u32, text: &str, key: Option<&str>) -> EngineToFollow {
    (EngineId(id), address(text), key.map(|key| Key::new(key).unwrap()))
}

fn listed(name: &str, loaded: ModelLoaded) -> Listed {
    Listed { id: format!("id of {name}"), name: name.into(), loaded, is_embedding: false }
}

impl Rig {
    /// The snapshot once everything sent so far has been handled.
    fn view(&self) -> Arc<Snapshot> {
        round_trip(&self.h);
        self.h.latest()
    }

    fn send(&self, command: Command) -> Arc<Snapshot> {
        self.h.send(command);
        self.view()
    }

    fn add(&self, address: &str, key: &str) -> Arc<Snapshot> {
        self.send(Command::AddEngine { address: address.into(), key: key.into() })
    }

    /// Adds one that has to be added at once.
    #[track_caller]
    fn uses(&self, address: &str, key: &str) {
        let count = self.h.latest().engines.len();
        let now = self.add(address, key);
        assert_eq!((now.engine_error, now.engines.len()), (None, count + 1), "{address}");
    }

    fn tell(&self, news: News) -> Arc<Snapshot> {
        (self.news)(news);
        self.view()
    }

    fn hears(&self, id: u32, kind: Kind, models: Vec<Listed>) -> Arc<Snapshot> {
        self.tell(News::Heard { id: EngineId(id), result: Ok((kind, models)) })
    }

    fn loses(&self, id: u32, silent: Silent) -> Arc<Snapshot> {
        self.tell(News::Heard { id: EngineId(id), result: Err(silent) })
    }

    fn finds(&self, found: &[(&str, Kind, usize)]) -> Arc<Snapshot> {
        let found: Found =
            found.iter().map(|(place, kind, models)| (address(place), *kind, *models)).collect();
        self.tell(News::Found(found))
    }

    /// The lookup that was ordered last since the orders were last taken, which is of `text`.
    #[track_caller]
    fn looks_up(&self, text: &str) -> LookupId {
        let orders = self.follower.take();
        let Some(Order::Trace(lookup, traced)) = orders.last() else { panic!("{orders:?}") };
        assert_eq!(*traced, address(text));
        *lookup
    }

    fn traced(&self, lookup: LookupId, leads: Leads) -> Arc<Snapshot> {
        self.tell(News::Traced { lookup, leads })
    }

    /// The ids in the proxy's table, in its order.
    fn table(&self) -> Vec<u32> {
        self.serving.get().iter().map(|engine| engine.id.0).collect()
    }

    /// The names of the models that members are told.
    fn offered(&self) -> Vec<String> {
        self.view();
        self.own.watch().borrow().models.iter().map(|model| model.name.clone()).collect()
    }

    /// What it was last told to follow since the last call.
    #[track_caller]
    fn followed(&self) -> Vec<EngineToFollow> {
        let orders = self.follower.take().into_iter().rev();
        let mut lists = orders.filter_map(|order| match order {
            Order::Follow(engines) => Some(engines),
            _ => None,
        });
        lists.next().expect("an order to follow")
    }

    fn keys(&self) -> String {
        std::fs::read_to_string(keys_path(self)).unwrap_or_default()
    }
}

/// Of each engine its number, name and address.
fn entries(now: &Snapshot) -> Vec<(u32, &str, &str)> {
    now.engines.iter().map(|one| (one.id.0, &*one.name, &*one.address)).collect()
}

#[test]
fn an_engine_found_is_used_only_after_the_click() {
    let rig = rig(|_, _| {});
    rig.view();
    let orders = [Order::OwnPort(4010), Order::Follow(vec![]), Order::Look { always: false }];
    assert_eq!(rig.follower.take(), orders);
    let now = rig.finds(&[("11434", Kind::Ollama, 2), ("8000", Kind::Other, 1)]);
    let ollama =
        FoundEngine { address: "127.0.0.1:11434".into(), name: "Ollama".into(), models: 2 };
    let other = FoundEngine {
        address: "127.0.0.1:8000".into(),
        name: "Engine on port 8000".into(),
        models: 1,
    };
    assert_eq!(now.found, [ollama, other.clone()]);
    assert_eq!(now.engines, []);
    assert_eq!((rig.table(), rig.offered()), (vec![], vec![]));
    assert_eq!(rig.follower.take(), [], "nobody asks it more than that");
    assert!(!config_path(&rig.temp).exists());

    let now = rig.send(Command::UseEngine { address: "127.0.0.1:11434".into() });
    assert_eq!(rig.follower.take(), [Order::Follow(vec![engine(1, "11434", None)])]);
    assert_eq!(now.found, [other]);
    assert_eq!(entries(&now), [(1, "Ollama", "127.0.0.1:11434")]);
    assert_eq!(now.engines[0].running, EngineRunning::NotRunning, "it has yet to answer");
    assert_eq!(rig.table(), [0; 0]);
    assert_eq!(saved_config(&rig.temp).engines, [saved("127.0.0.1:11434", "Ollama")]);

    let models = vec![listed("a", ModelLoaded::Yes), listed("b", ModelLoaded::No)];
    let now = rig.hears(1, Kind::Ollama, models.clone());
    assert_eq!(now.engines[0].running, EngineRunning::Running);
    let served = ServedEngine {
        id: EngineId(1),
        address: address("11434"),
        key: None,
        kind: Kind::Ollama,
        models,
    };
    assert_eq!(*rig.serving.get(), [served], "all its models, loaded or not");
    assert_eq!(rig.offered(), ["a"]);
}

/// The second click can come before the first one shows.
#[test]
fn what_is_not_found_is_used_as_if_it_was_typed() {
    let rig = rig(|_, _| {});
    rig.finds(&[("8000", Kind::Vllm, 1)]);
    let use_it = |address: &str| rig.send(Command::UseEngine { address: address.into() });
    assert_eq!(use_it("127.0.0.1:8000").engine_error, None);
    assert_eq!(use_it("127.0.0.1:8000").engine_error, Some(EngineError::AlreadyUsed));
    assert_eq!(use_it("8.8.8.8:80").engine_error, Some(EngineError::NotAtHome));
    assert_eq!(entries(&use_it("127.0.0.1:8001")).len(), 2);
    // It has nothing to do with one that was typed and is still being looked up.
    assert!(rig.add("nas:80", "").adding_engine);
    rig.finds(&[("8002", Kind::Vllm, 1)]);
    let now = use_it("127.0.0.1:8002");
    assert_eq!((now.engines.len(), now.adding_engine), (3, true));
}

#[test]
fn an_added_address_is_checked() {
    let rig = rig(|_, _| {});
    rig.view();
    rig.follower.take();
    let assert_refused = |typed: &str, error| {
        let now = rig.add(typed, "");
        assert_eq!(now.engine_error, Some(error), "{typed}");
        assert!(!now.adding_engine, "{typed}");
        assert_eq!(rig.follower.take(), [], "{typed}");
    };
    for typed in ["", "nas", "http://user:pw@nas:80", "127.1:80"] {
        assert_refused(typed, EngineError::NotAnAddress);
    }
    for typed in ["8.8.8.8:80", "https://api.example.com/v1", "0.0.0.0:80"] {
        assert_refused(typed, EngineError::NotAtHome);
    }
    for own in [
        "4010",
        "localhost:4010",
        "http://LOCALHOST:4010/v1",
        "127.0.0.1:4010",
        "127.0.0.2:4010",
        "[::1]:4010",
        "[::ffff:127.0.0.1]:4010",
    ] {
        assert_refused(own, EngineError::OwnAddress);
    }
    assert_eq!(rig.h.latest().engines, []);

    // What is typed next takes the refusal away, and so does an edit.
    let now = rig.add(" localhost:8080 ", "");
    assert_eq!(now.engine_error, None);
    assert_eq!(entries(&now), [(1, "Engine on port 8080", "localhost:8080")]);
    assert_eq!(rig.followed(), [engine(1, "localhost:8080", None)]);
    assert_refused("127.0.0.1:8080", EngineError::AlreadyUsed);
    assert_eq!(rig.send(Command::ClearEngineError).engine_error, None);

    for port in 1..=15 {
        rig.uses(&format!("192.168.0.2:{port}"), "");
    }
    rig.follower.take();
    assert_refused("192.168.0.2:16", EngineError::TooMany);
    assert_refused("localhost:8080", EngineError::AlreadyUsed);
    let now = rig.send(Command::RemoveEngine { id: EngineId(1) });
    assert_eq!(now.engines.len(), 15);
    rig.uses("192.168.0.2:16", "");
}

/// The own address is the one that the endpoint has now.
#[test]
fn another_port_of_the_endpoint_is_the_own_one_from_then_on() {
    let rig = rig(|_, _| {});
    // Told before the follower knew the port.
    let both = [("4010", Kind::Vllm, 1), ("4011", Kind::Ollama, 1)];
    let found = |now: &Snapshot| now.found.iter().map(|one| one.name.clone()).collect::<Vec<_>>();
    assert_eq!(found(&rig.finds(&both)), ["Ollama"]);
    rig.follower.take();
    let settings = Settings { port: 4011, ..rig.view().settings.clone() };
    let now = rig.send(Command::SaveSettings(settings));
    assert_eq!(rig.follower.take(), [Order::OwnPort(4011)]);
    assert_eq!(found(&now), ["vLLM"]);
    assert_eq!(rig.add("localhost:4011", "").engine_error, Some(EngineError::OwnAddress));
    rig.uses("localhost:4010", "");
}

#[test]
fn a_name_is_added_once_it_is_known_where_it_leads() {
    let rig = rig(|_, _| {});
    rig.view();
    rig.follower.take();

    let now = rig.add("http://NAS:4010/v1", KEY);
    assert_eq!((now.adding_engine, now.engine_error), (true, None));
    assert_eq!(now.engines, [], "it is not in the list before");
    let lookup = rig.looks_up("nas:4010");
    assert!(rig.keys().is_empty());
    let now = rig.traced(lookup, Leads::Here);
    assert_eq!((now.adding_engine, now.engine_error), (false, Some(EngineError::OwnAddress)));
    assert_eq!(rig.add("nas:80", KEY).engine_error, None);
    let now = rig.traced(rig.looks_up("nas:80"), Leads::Elsewhere);
    assert_eq!((now.adding_engine, now.engine_error), (false, Some(EngineError::NotAtHome)));
    assert_eq!(now.engines, []);

    // One of a computer that is off is added all the same.
    for (count, (text, leads)) in (1..).zip([
        ("nas:80", Leads::Home),
        ("nas:81", Leads::Nowhere),
        ("me:80", Leads::Here),
    ]) {
        rig.add(text, KEY);
        let now = rig.traced(rig.looks_up(text), leads);
        assert_eq!((now.adding_engine, now.engine_error), (false, None));
        assert_eq!(now.engines.len(), count);
        assert_eq!(rig.followed().last(), Some(&engine(count as u32, text, Some(KEY))));
    }

    // Only the last one that was typed counts, and only once.
    rig.add("one:80", "");
    let one = rig.looks_up("one:80");
    rig.add("two:80", "");
    let two = rig.looks_up("two:80");
    let now = rig.traced(one, Leads::Home);
    assert_eq!((now.adding_engine, now.engines.len()), (true, 3));
    assert_eq!(rig.traced(two, Leads::Home).engines.len(), 4);
    assert_eq!(rig.traced(two, Leads::Home).engines.len(), 4);
    rig.follower.take();
    rig.add("three:80", "");
    let three = rig.looks_up("three:80");
    assert!(!rig.add("no address", "").adding_engine);
    assert_eq!(rig.traced(three, Leads::Home).engines.len(), 4);
}

/// The user took it back, with its key.
#[test]
fn what_is_cancelled_while_its_name_is_looked_up_is_never_added() {
    let rig = rig(|_, _| {});
    rig.view();
    rig.follower.take();
    rig.add("nas:80", KEY);
    let first = rig.looks_up("nas:80");
    // An edit is no such thing.
    assert!(rig.send(Command::ClearEngineError).adding_engine);
    assert!(!rig.send(Command::CancelAddingEngine).adding_engine);
    let assert_nothing_came = |now: &Snapshot| {
        assert_eq!((now.engine_error, now.engines.len()), (None, 0));
        assert!(rig.keys().is_empty() && !config_path(&rig.temp).exists());
        assert_eq!(rig.follower.take(), []);
    };
    assert_nothing_came(&rig.traced(first, Leads::Home));

    // The same once more, before the first one is answered.
    rig.add("nas:80", "another-key");
    let second = rig.looks_up("nas:80");
    assert_ne!(first, second);
    let now = rig.traced(first, Leads::Home);
    assert!(now.adding_engine, "the late answer is taken for this one");
    assert_nothing_came(&now);
    // Nor does it say what is wrong with one that nobody wants.
    rig.send(Command::CancelAddingEngine);
    assert_nothing_came(&rig.traced(second, Leads::Elsewhere));

    rig.add("nas:80", "");
    assert_eq!(rig.traced(rig.looks_up("nas:80"), Leads::Home).engines.len(), 1);
    // It takes a refusal away too.
    assert_eq!(rig.add("nas:80", "").engine_error, Some(EngineError::AlreadyUsed));
    assert_eq!(rig.send(Command::CancelAddingEngine).engine_error, None);
}

/// Whatever becomes of who looks it up, the page does not wait for ever.
#[test]
fn a_name_of_which_nothing_is_told_is_added_all_the_same() {
    let temp = tempfile::tempdir().unwrap();
    let follower = Arc::new(FakeFollower::default());
    let mut engines = Engines::new(
        &[],
        temp.path().join("engine-keys.json"),
        4010,
        follower.clone(),
        ServingCell::default(),
        AtWork::default(),
    );
    let before = Instant::now();
    engines.add("nas:80", KEY);
    engines.wait_no_longer(before + Duration::from_secs(9));
    assert!(engines.is_adding() && engines.entries().is_empty());
    engines.wait_no_longer(Instant::now() + Duration::from_secs(10));
    assert_eq!((engines.is_adding(), engines.error()), (false, None));
    assert_eq!(engines.entries()[0].address, "nas:80");
    // Told after all.
    let Order::Trace(lookup, _) = follower.take()[0] else { panic!("nobody looks it up") };
    engines.hear(News::Traced { lookup, leads: Leads::Home });
    assert_eq!((engines.entries().len(), engines.error()), (1, None));
    // One that is cancelled waits for nobody.
    engines.add("nas:81", KEY);
    engines.cancel_adding();
    engines.wait_no_longer(Instant::now() + Duration::from_secs(10));
    assert_eq!(engines.entries().len(), 1);
}

#[test]
fn a_name_that_waited_is_checked_again() {
    let rig = rig(|_, _| {});
    for port in 1..=15 {
        rig.uses(&format!("192.168.0.2:{port}"), "");
    }
    rig.finds(&[("8000", Kind::Vllm, 1)]);
    rig.follower.take();
    rig.add("nas:80", "");
    let lookup = rig.looks_up("nas:80");
    rig.send(Command::UseEngine { address: "127.0.0.1:8000".into() });
    let now = rig.traced(lookup, Leads::Home);
    assert_eq!(now.engine_error, Some(EngineError::TooMany));
    assert_eq!(now.engines.len(), 16);
}

#[test]
fn engines_come_back_after_a_restart_in_their_order() {
    let before = rig(|_, _| {});
    before.uses("localhost:8080", "");
    before.uses("192.168.0.2:8000", KEY);
    before.uses("[::1]:9000", "");
    before.hears(1, Kind::LlamaCpp, vec![]);
    before.hears(2, Kind::Vllm, vec![]);

    let after = restarted(&before);
    let now = after.view();
    let expected = [
        (1, "llama.cpp", "localhost:8080"),
        (2, "vLLM", "192.168.0.2:8000"),
        (3, "Engine on port 9000", "[::1]:9000"),
    ];
    assert_eq!(entries(&now), expected);
    assert!(now.engines.iter().all(|one| one.running == EngineRunning::NotRunning));
    let followed = vec![
        engine(1, "localhost:8080", None),
        engine(2, "192.168.0.2:8000", Some(KEY)),
        engine(3, "[::1]:9000", None),
    ];
    let orders =
        [Order::OwnPort(4010), Order::Follow(followed), Order::Look { always: false }];
    assert_eq!(after.follower.take(), orders);
}

#[test]
fn what_the_settings_have_and_nobody_can_use_is_dropped() {
    let mut engines = vec![
        ("8.8.8.8:80", "Public"),
        ("localhost:1", "Ollama"),
        ("no address", "None"),
        ("127.0.0.1:1", "Twice"),
        ("192.168.0.2:1", "a\nb"),
        ("192.168.0.2:2", " "),
    ];
    let others: Vec<_> = (3..=20).map(|port| format!("192.168.0.2:{port}")).collect();
    engines.extend(others.iter().map(|address| (&**address, "vLLM")));
    let rig = rig_with(&engines);
    let now = rig.view();
    assert_eq!(now.engines.len(), 16);
    let expected = [
        (1, "Ollama", "localhost:1"),
        (2, "Engine on port 1", "192.168.0.2:1"),
        (3, "Engine on port 2", "192.168.0.2:2"),
        (4, "vLLM", "192.168.0.2:3"),
    ];
    assert_eq!(entries(&now)[..4], expected);
    // The file has them until it is written the next time.
    rig.send(Command::SetSharing(false));
    let engines = saved_config(&rig.temp).engines;
    assert_eq!(engines.len(), 16);
    assert_eq!(engines[0], saved("localhost:1", "Ollama"));
}

#[test]
fn an_engine_that_stops_keeps_its_entry_and_loses_its_models() {
    let rig = rig_with(&[("1", "Ollama"), ("2", "vLLM")]);
    let models = || vec![listed("a", ModelLoaded::Yes)];
    rig.hears(2, Kind::Vllm, models());
    rig.hears(1, Kind::Ollama, models());
    assert_eq!(rig.table(), [1, 2], "in the order of the list");
    let states = |now: &Snapshot| -> Vec<_> {
        now.engines.iter().map(|one| (one.running, one.models.len())).collect()
    };
    let running = (EngineRunning::Running, 1);
    for (silent, state) in [
        (Silent::Refused, EngineRunning::NotRunning),
        (Silent::Slow, EngineRunning::NotRunning),
        (Silent::NoEngine, EngineRunning::NotRunning),
        (Silent::NeedsKey, EngineRunning::NeedsKey { refused_keys: 0 }),
    ] {
        let now = rig.loses(1, silent);
        assert_eq!(states(&now), [(state, 0), running], "{silent:?}");
        assert_eq!(now.engines[0].name, "Ollama");
        assert_eq!(rig.table(), [2]);
        let now = rig.hears(1, Kind::Ollama, models());
        assert_eq!(states(&now), [running, running]);
        assert_eq!(rig.table(), [1, 2]);
    }
}

#[test]
fn what_is_offered_follows_what_is_loaded() {
    let rig = rig_with(&[("1", "Ollama")]);
    let (yes, no) = (ModelLoaded::Yes, ModelLoaded::No);
    let search = |loaded| Listed { is_embedding: true, ..listed("search", loaded) };
    let unknown = listed("unknown", ModelLoaded::Unknown);
    assert_eq!(rig.offered(), [""; 0]);
    let now = rig.hears(1, Kind::Ollama, vec![listed("a", no), unknown.clone(), search(yes)]);
    let shown = [
        ("a".into(), ModelShown::NotLoaded),
        ("unknown".into(), ModelShown::OnlyForYou),
        ("search".into(), ModelShown::Embeddings),
    ];
    assert_eq!(now.engines[0].models, shown);
    assert_eq!(rig.offered(), [""; 0]);

    let loaded = || vec![listed("a", yes), unknown.clone(), search(no)];
    let now = rig.hears(1, Kind::Ollama, loaded());
    assert_eq!(now.engines[0].models[0], ("a".into(), ModelShown::Loaded));
    assert_eq!(now.engines[0].models[2], ("search".into(), ModelShown::Embeddings));
    assert_eq!(rig.offered(), ["a"]);
    rig.send(Command::SetSharing(false));
    assert_eq!(rig.offered(), [""; 0]);
    rig.send(Command::SetSharing(true));
    assert_eq!(rig.offered(), ["a"]);

    rig.hears(1, Kind::Ollama, vec![listed("a", no)]);
    assert_eq!(rig.offered(), [""; 0]);
    rig.hears(1, Kind::Ollama, loaded());
    rig.loses(1, Silent::Refused);
    assert_eq!(rig.offered(), [""; 0]);
    rig.hears(1, Kind::Ollama, loaded());
    rig.send(Command::RemoveEngine { id: EngineId(1) });
    assert_eq!(rig.offered(), [""; 0]);
}

#[test]
fn removing_forgets_the_key_and_the_address_only() {
    let rig = rig(|_, _| {});
    rig.uses("1", KEY);
    rig.uses("2", "another-key");
    rig.uses("3", "");
    let found = [("4", Kind::Ollama, 1)];
    rig.finds(&found);
    for id in [1, 2, 3] {
        rig.hears(id, Kind::LlamaCpp, vec![]);
    }
    rig.follower.take();
    let now = rig.send(Command::RemoveEngine { id: EngineId(1) });
    let others = vec![engine(2, "2", Some("another-key")), engine(3, "3", None)];
    assert_eq!(rig.follower.take(), [Order::Follow(others)]);
    let left = [(2, "llama.cpp", "127.0.0.1:2"), (3, "llama.cpp", "127.0.0.1:3")];
    assert_eq!(entries(&now), left);
    assert_eq!(now.found.len(), 1);
    assert_eq!(rig.table(), [2, 3]);
    let config = saved_config(&rig.temp);
    let engines = [saved("127.0.0.1:2", "llama.cpp"), saved("127.0.0.1:3", "llama.cpp")];
    assert_eq!(config.engines, engines);
    assert_eq!((config.display_name.as_str(), config.port), ("Tester", 4010));
    assert!(!rig.keys().contains(KEY));
    assert!(rig.keys().contains("another-key"));
    // One that is not there.
    rig.send(Command::RemoveEngine { id: EngineId(1) });
    assert_eq!(rig.follower.take(), []);
    // Used again, it has no key.
    rig.uses("1", "");
    assert_eq!(rig.followed().last(), Some(&engine(1, "1", None)));
}

#[test]
fn an_id_stays_with_its_place_for_the_whole_session() {
    let rig = rig_with(&[("localhost:1", ""), ("2", "")]);
    let ids = |now: &Snapshot| now.engines.iter().map(|one| one.id.0).collect::<Vec<_>>();
    rig.send(Command::RemoveEngine { id: EngineId(1) });
    // Another place never gets it, also while it is free.
    rig.uses("3", "");
    // The same place by another of its names does.
    rig.uses("[::1]:1", "");
    assert_eq!(ids(&rig.view()), [2, 3, 1]);
    rig.send(Command::RemoveEngine { id: EngineId(3) });
    rig.uses("192.168.0.2:3", "");
    rig.uses("3", "");
    assert_eq!(ids(&rig.view()), [2, 1, 4, 3]);
}

#[test]
fn news_of_an_engine_that_is_not_used_is_ignored() {
    let rig = rig_with(&[("1", "Ollama")]);
    let models = || vec![listed("a", ModelLoaded::Yes)];
    rig.hears(1, Kind::Ollama, models());
    let before = rig.send(Command::RemoveEngine { id: EngineId(1) });
    // The first one was under way when the engine was removed.
    for id in [1, 0, 2, u32::MAX] {
        let now = rig.hears(id, Kind::Ollama, models());
        assert_eq!((now.engines.len(), rig.table()), (0, vec![]));
        let rejected_saves = before.rejected_saves; // the test itself has some rejected
        assert_eq!(Snapshot { rejected_saves, ..(*now).clone() }, *before);
    }
    assert_eq!((rig.table(), rig.offered()), (vec![], vec![]));
}

/// As M8 wrote it, when the app had an engine and a model folder of its own.
#[test]
fn an_old_settings_file_loads_and_what_it_says_of_the_old_engine_goes() {
    let m8 = r#"{ "display_name": "Ada", "port": 5000, "model_dir": "D:/gguf",
        "engine_bin": "D:/llama-server.exe", "last_model": "D:/gguf/a.gguf", "sharing": false,
        "port_mapping": false, "overflow": true }"#;
    let rig = rig(|deps, _| {
        std::fs::write(&deps.config_path, m8).unwrap();
        let Loaded::Config(config) = Config::load_from(&deps.config_path) else { panic!("{m8}") };
        deps.config = Some(config);
    });
    let now = rig.view();
    assert!(!now.first_run);
    assert_eq!((now.settings.display_name.as_str(), now.settings.port), ("Ada", 5000));
    assert_eq!((now.settings.port_mapping, now.settings.overflow), (false, true));
    assert!(!now.network.sharing);
    assert_eq!((&now.engines[..], &now.notices[..]), (&[][..], &[][..]));
    assert_eq!(rig.followed(), []);
    assert_eq!(rig.serving.get().len(), 0);
    let written = || std::fs::read_to_string(config_path(&rig.temp)).unwrap();
    assert_eq!(written(), m8, "nothing has changed");

    rig.uses("8080", "");
    let settings: serde_json::Value = serde_json::from_str(&written()).unwrap();
    let engine = serde_json::json!({ "address": "127.0.0.1:8080", "name": "Engine on port 8080" });
    let expected = serde_json::json!({ "display_name": "Ada", "port": 5000, "sharing": false,
        "port_mapping": false, "overflow": true, "look_for_updates": true,
        "failed_update": null, "lan": false, "engines": [engine] });
    assert_eq!(settings, expected);
}

#[test]
fn no_snapshot_config_or_debug_holds_a_key() {
    let mut rig = rig(|_, _| {});
    let assert_none = |what: &str, text: &str| {
        for key in ["3141", "2718"] {
            assert!(!text.contains(key), "{what}");
        }
    };
    let commands = [
        Command::AddEngine { address: "1".into(), key: KEY.into() },
        // One that was pasted into the wrong field, and one that is none.
        Command::AddEngine { address: KEY.into(), key: KEY.into() },
        Command::AddEngine { address: "nas:80".into(), key: KEY.into() },
        Command::SetEngineKey { id: EngineId(1), key: "filler key 2718".into() },
        Command::SetEngineKey { id: EngineId(1), key: "filler-key-2718".into() },
    ];
    for command in commands {
        assert_none("a command", &format!("{command:?} {command:#?}"));
        rig.send(command);
    }
    rig.hears(1, Kind::Other, vec![listed("a", ModelLoaded::Yes)]);
    assert_eq!(rig.followed(), [engine(1, "1", Some("filler-key-2718"))]);
    assert!(rig.keys().contains("filler-key-2718"));

    let config = std::fs::read_to_string(config_path(&rig.temp)).unwrap();
    assert!(config.contains("127.0.0.1:1"));
    assert_none("the settings file", &config);
    assert_none("the settings", &format!("{:?}", saved_config(&rig.temp)));
    assert_none("the table", &format!("{:?}", rig.serving.get()));
    assert_none("the status", &format!("{:?}", rig.own.watch().borrow()));
    while let Ok(snapshot) = rig.updates.try_recv() {
        assert_none("a snapshot", &format!("{snapshot:?} {snapshot:#?}"));
    }
}

#[test]
fn a_key_is_set_changed_and_taken_away() {
    let rig = rig_with(&[("1", "Ollama")]);
    rig.loses(1, Silent::NeedsKey);
    let set = |id, key: &str| {
        let key = Hidden::new(key);
        rig.send(Command::SetEngineKey { id: EngineId(id), key })
    };
    rig.follower.take();
    for bad in ["a b", "clé", &"k".repeat(513)] {
        assert_eq!(set(1, bad).engine_error, Some(EngineError::NotAKey));
        assert_eq!(rig.add("2", bad).engine_error, Some(EngineError::NotAKey));
    }
    assert_eq!(rig.follower.take(), []);
    assert_eq!(rig.h.latest().engines.len(), 1);
    // As it is pasted.
    assert_eq!(set(1, &format!(" {KEY}\n")).engine_error, None);
    assert_eq!(rig.followed(), [engine(1, "1", Some(KEY))]);
    assert!(rig.keys().contains(KEY));
    // The proxy uses the new one at once.
    rig.hears(1, Kind::Ollama, vec![]);
    set(1, "another-key");
    assert!(rig.serving.get()[0].key == Key::new("another-key"));
    assert!(!rig.keys().contains(KEY));
    set(1, "");
    assert_eq!(rig.followed(), [engine(1, "1", None)]);
    assert!(rig.serving.get()[0].key.is_none());
    assert!(!rig.keys().contains("another-key"));
    // One that was removed meanwhile.
    set(7, KEY);
    assert!(!rig.keys().contains(KEY));
    assert_eq!(rig.follower.take(), []);
}

#[test]
fn an_engine_says_how_many_keys_it_has_refused() {
    let rig = rig(|_, _| {});
    rig.uses("1", "");
    let refused = |now: &Snapshot| match now.engines[0].running {
        EngineRunning::NeedsKey { refused_keys } => Some(refused_keys),
        _ => None,
    };
    let set = |key: &str| {
        let key = Hidden::new(key);
        rig.send(Command::SetEngineKey { id: EngineId(1), key })
    };
    assert_eq!(refused(&rig.loses(1, Silent::NeedsKey)), Some(0), "it was given none");
    assert_eq!(refused(&set("one")), Some(0), "it has yet to answer");
    assert_eq!(refused(&rig.loses(1, Silent::KeyRefused)), Some(1));
    // The same key is refused once, whatever happens in between.
    assert_eq!(refused(&rig.loses(1, Silent::Slow)), None);
    assert_eq!(refused(&rig.loses(1, Silent::KeyRefused)), Some(1));
    // Nobody asks again about the same one: the answer is known.
    assert_eq!(refused(&set("one")), Some(2));
    assert_eq!(refused(&set("two")), Some(2));
    assert_eq!(refused(&rig.loses(1, Silent::KeyRefused)), Some(3));
    // One that was good can be refused later.
    set("three");
    assert_eq!(refused(&rig.hears(1, Kind::Vllm, vec![])), None);
    assert_eq!(refused(&rig.loses(1, Silent::KeyRefused)), Some(4));
    // Used anew it has refused none.
    rig.send(Command::RemoveEngine { id: EngineId(1) });
    rig.uses("1", KEY);
    assert_eq!(refused(&rig.loses(1, Silent::KeyRefused)), Some(1), "one of the dialog counts");
}

#[test]
fn removing_takes_away_what_was_wrong_with_the_list() {
    let rig = rig(|_, _| {});
    for port in 1..=16 {
        rig.uses(&format!("192.168.0.2:{port}"), "");
    }
    let remove = |id| rig.send(Command::RemoveEngine { id: EngineId(id) }).engine_error;
    assert_eq!(rig.add("192.168.0.2:17", "").engine_error, Some(EngineError::TooMany));
    assert_eq!(remove(1), None);
    assert_eq!(rig.add("192.168.0.2:2", "").engine_error, Some(EngineError::AlreadyUsed));
    assert_eq!(remove(2), None);
    let bad = Command::SetEngineKey { id: EngineId(3), key: "a b".into() };
    assert_eq!(rig.send(bad).engine_error, Some(EngineError::NotAKey));
    assert_eq!(remove(4), Some(EngineError::NotAKey), "it is about another engine");
}

/// It can be there if the settings were set aside, and may be of another engine by now.
#[test]
fn a_key_in_the_file_is_only_for_an_engine_that_is_used() {
    let keys = r#"{ "127.0.0.1:1": "filler-key-3141", "127.0.0.1:2": "a", "x": "b" }"#;
    let rig = rig(|deps, _| {
        deps.config.as_mut().unwrap().engines = vec![saved("2", "Ollama")];
        std::fs::write(&deps.keys_path, keys).unwrap();
    });
    rig.view();
    assert_eq!(rig.followed(), [engine(1, "2", Some("a"))]);
    assert_eq!(rig.keys(), keys, "nothing is lost before something changes");
    rig.uses("1", "");
    assert_eq!(rig.followed(), [engine(1, "2", Some("a")), engine(2, "1", None)]);
    assert_eq!(rig.keys().matches(':').count(), 2, "one address with its port, and one key");
}

#[test]
fn trouble_with_the_file_of_keys_is_noticed() {
    let rig = rig(|deps, _| std::fs::write(&deps.keys_path, "{ not json").unwrap());
    let path = keys_path(&rig);
    let kept_as = path.with_file_name("engine-keys.json.bad");
    assert_eq!(std::fs::read_to_string(&kept_as).unwrap(), "{ not json");
    let set_aside = Notice::EngineKeysSetAside { path: kept_as };
    assert_eq!(rig.view().notices, [set_aside.clone()]);
    // A file cannot take the place of a folder with something in it.
    std::fs::create_dir_all(path.join("something")).unwrap();
    rig.uses("1", KEY);
    let notices = [Notice::EngineKeysNotSaved, set_aside.clone()];
    assert_eq!(rig.view().notices, notices);
    assert_eq!(rig.followed(), [engine(1, "1", Some(KEY))], "it works until the app ends");
    std::fs::remove_dir_all(&path).unwrap();
    rig.uses("2", "");
    assert_eq!(rig.view().notices, [set_aside]);
    assert!(rig.keys().contains(KEY));
}

/// As while a virus scanner has it open at launch: the keys in it are good.
#[cfg(windows)]
#[test]
fn a_file_of_keys_that_cannot_be_moved_is_never_written_over() {
    use std::os::windows::fs::OpenOptionsExt;
    let keys = r#"{ "127.0.0.1:1": "filler-key-3141", "127.0.0.1:2": "a" }"#;
    let mut held = None;
    let rig = rig(|deps, _| {
        deps.config.as_mut().unwrap().engines = vec![saved("1", "Ollama"), saved("2", "vLLM")];
        std::fs::write(&deps.keys_path, keys).unwrap();
        let mut options = std::fs::File::options();
        held = Some(options.read(true).share_mode(0).open(&deps.keys_path).unwrap());
    });
    let path = keys_path(&rig);
    let set_aside = Notice::EngineKeysSetAside { path };
    assert_eq!(rig.view().notices, std::slice::from_ref(&set_aside));
    drop(held);
    let assert_kept = || {
        assert_eq!(rig.view().notices, [Notice::EngineKeysNotSaved, set_aside.clone()]);
        assert!(rig.keys() == keys);
    };
    // Its key would come back later if nothing was said.
    rig.send(Command::RemoveEngine { id: EngineId(1) });
    assert_kept();
    rig.uses("3", KEY);
    assert_kept();
    assert_eq!(rig.followed().last(), Some(&engine(3, "3", Some(KEY))), "it works all the same");
}

#[test]
fn what_another_copy_of_the_app_did_to_the_keys_is_not_written_over() {
    let rig = rig(|_, _| {});
    rig.uses("1", KEY);
    let others = r#"{ "127.0.0.1:9": "another-key" }"#;
    std::fs::write(keys_path(&rig), others).unwrap();
    rig.uses("2", "a-third-key");
    assert_eq!(rig.view().notices, [Notice::EngineKeysNotSaved]);
    assert_eq!(rig.keys(), others);
    // One that is gone is written again, with all of them.
    std::fs::remove_file(keys_path(&rig)).unwrap();
    rig.uses("3", "");
    assert_eq!(rig.view().notices, []);
    assert!(rig.keys().contains(KEY) && rig.keys().contains("a-third-key"));
}

#[test]
fn an_engine_without_a_key_is_no_trouble_with_the_keys_of_another_copy() {
    let rig = rig(|_, _| {});
    rig.uses("1", "");
    let others = r#"{ "127.0.0.1:9": "another-key" }"#;
    std::fs::write(keys_path(&rig), others).unwrap();
    rig.uses("2", "");
    assert_eq!(rig.view().notices, []);
    assert_eq!(rig.keys(), others);
}

#[test]
fn an_engine_is_called_after_what_it_is() {
    let rig = rig(|_, _| {});
    rig.uses("192.168.0.2:1", "");
    let name = |now: &Snapshot| now.engines[0].name.clone();
    assert_eq!(name(&rig.loses(1, Silent::Refused)), "Engine on port 1");
    for (kind, expected) in [
        (Kind::LlamaCpp, "llama.cpp"),
        (Kind::Ollama, "Ollama"),
        (Kind::LmStudio, "LM Studio"),
        (Kind::Vllm, "vLLM"),
        (Kind::Other, "Engine on port 1"),
        (Kind::Ollama, "Ollama"),
    ] {
        assert_eq!(name(&rig.hears(1, kind, vec![])), expected);
        assert_eq!(saved_config(&rig.temp).engines, [saved("192.168.0.2:1", expected)]);
    }
    assert_eq!(name(&rig.loses(1, Silent::NeedsKey)), "Ollama");
}

#[test]
fn the_page_shown_starts_looking_and_the_page_left_stops_it() {
    let rig = rig_with(&[("1", "Ollama")]);
    rig.view();
    rig.follower.take();
    let show = |is_shown| {
        rig.send(Command::ShowEngines(is_shown));
        rig.follower.take()
    };
    assert_eq!(show(false), []);
    assert_eq!(show(true), [Order::Look { always: true }]);
    assert_eq!(show(true), [], "it does not begin anew");
    // One that is removed is one of the others from then on.
    rig.send(Command::RemoveEngine { id: EngineId(1) });
    assert_eq!(rig.follower.take(), [Order::Follow(vec![]), Order::Look { always: true }]);
    assert_eq!(show(false), [Order::StopLooking]);
    rig.uses("1", "");
    rig.send(Command::RemoveEngine { id: EngineId(1) });
    let followed = [Order::Follow(vec![engine(1, "1", None)]), Order::Follow(vec![])];
    assert_eq!(rig.follower.take(), followed, "nobody looks for it");
}

#[test]
fn an_engine_with_something_to_do_is_told_to_who_follows_it() {
    let rig = rig_with(&[("1", ""), ("2", "")]);
    let at_work = || {
        rig.view();
        [1, 2].map(|id| rig.at_work.has(EngineId(id)))
    };
    let server = Server::Here(EngineId(2));
    assert_eq!(at_work(), [false, false]);
    tell(&rig.requests, 1, EventKind::Queued { model: "a".into(), asker: Asker::You, server });
    assert_eq!(at_work(), [false, true]);
    tell(&rig.requests, 1, EventKind::Started);
    assert_eq!(at_work(), [false, true]);
    tell(&rig.requests, 1, EventKind::Ended { outcome: Outcome::Done, figures: None });
    assert_eq!(at_work(), [false, false]);
}

#[test]
fn no_engine_is_used_during_first_run() {
    let rig = rig(|deps, _| deps.config = None);
    let found = rig.finds(&[("1", Kind::Ollama, 1)]);
    assert_eq!(found.found.len(), 1, "it is looked for all the same");
    rig.follower.take();
    rig.send(Command::UseEngine { address: "127.0.0.1:1".into() });
    assert_eq!(rig.add("2", KEY).engines, []);
    assert_eq!(rig.follower.take(), []);
    assert!(rig.keys().is_empty());
    rig.send(Command::CompleteFirstRun { display_name: "Ada".into() });
    let now = rig.send(Command::UseEngine { address: "127.0.0.1:1".into() });
    assert_eq!(now.engines.len(), 1);
}
