//! Tests of the server's commands, its stop and its retries.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use mesh_net::{InviteCode, PeerId};

use super::answer::{Stage, Steering, Waits};
use super::ask;
use super::control::{self, Answer, Request, Secret};
use super::run::{self, Ended, Retries, Rhythm};
use super::stop::StopSignal;
use crate::core::state::{
    Command, EndpointState, EngineEntry, EngineRunning, FoundEngine, Invitation, KnownRelease,
    LanProblem, LanView, LinkShown, Machine as PeerMachine, MachineState, ModelShown, NetworkName,
    NodeState, NotOffered, Snapshot, UpdateLine, UpdateView,
};
use crate::engines::EngineId;
use crate::network::invitation::Hidden;
use crate::proxy::tests::StandIn;
use crate::proxy::{Gate, PortProblem};
use crate::update::Version;
use crate::whole_machines::{
    begins, breaks_off, chat, code_in, free_port, rest, streamed_by_b, streaming, stopping, B_MODEL,
    KEY, MEETING, STREAMED,
};

static LOGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub(crate) fn record(text: &str) {
    LOGS.lock().unwrap_or_else(|e| e.into_inner()).push(text.to_owned());
}

pub(crate) fn logs() -> Vec<String> {
    LOGS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn steering(core: Arc<crate::core::CoreHandle>, gate: Gate) -> (Arc<Steering>, StopSignal) {
    steering_with(core, gate, Waits::REAL)
}

fn steering_with(
    core: Arc<crate::core::CoreHandle>,
    gate: Gate,
    waits: Waits,
) -> (Arc<Steering>, StopSignal) {
    let stop = StopSignal::new();
    let steer = Steering::with_waits(stop.clone(), gate, waits);
    steer.attach(core);
    steer.set_stage(Stage::Running);
    (steer, stop)
}

fn quick_waits(request: Duration, invite: Duration) -> Waits {
    Waits {
        request,
        invite,
        engine_look: Duration::from_millis(250),
        add_engine: Duration::from_millis(120),
        poll: Duration::from_millis(10),
    }
}

fn wait_until(what: &str, within: Duration, mut is_so: impl FnMut() -> bool) {
    let deadline = Instant::now() + within;
    while !is_so() {
        assert!(Instant::now() < deadline, "not within {within:?}: {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

fn steer_of(machine: &crate::whole_machines::Machine) -> (Arc<Steering>, StopSignal) {
    steering(machine.core.clone(), machine.gate.clone())
}

fn rhythm(stop_wait: Duration) -> Rhythm {
    Rhythm {
        stop_wait,
        endpoint_every: Duration::from_secs(30),
        lan_every: Duration::from_secs(30),
        node_every: Duration::from_secs(60),
    }
}

fn secrets_of(invitation: &str) -> Vec<String> {
    let (_, code, _) = crate::network::invitation::split(invitation);
    let mut secrets = vec![code.to_owned(), code.replace('-', "")];
    if let Some((_, way)) = invitation.split_once(" +") {
        secrets.push(way.to_owned());
    }
    secrets.push(KEY.to_owned());
    secrets
}

fn assert_logs_clean(secrets: &[String]) {
    let logs = logs();
    for secret in secrets {
        for form in [secret.clone(), secret.replace('-', "")] {
            for line in &logs {
                assert!(
                    !line.to_lowercase().contains(&form.to_lowercase()),
                    "the log has a secret: {line}"
                );
            }
        }
    }
}

#[test]
fn the_first_run_name_is_the_computer_or_server() {
    assert_eq!(run::choose_name(None, None), "server");
    assert_eq!(run::choose_name(Some("  ".into()), Some("host".into())), "host");
    assert_eq!(run::choose_name(Some(" attic ".into()), Some("host".into())), "attic");
}

#[test]
fn a_first_run_is_completed_at_once() {
    let machine = crate::whole_machines::Machine::first_run(StandIn::whole());
    let name = run::choose_name(Some("attic".into()), None);
    let snapshot = machine.core.ask(Command::CompleteFirstRun { display_name: name });
    assert!(!snapshot.first_run);
    assert_eq!(snapshot.settings.display_name, "attic");
    let saved = std::fs::read(machine.dir.path().join("settings/config.json")).unwrap();
    let config: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    assert_eq!(config["display_name"], "attic");
}

#[test]
fn status_reads_as_the_example() {
    let id = InviteCode::generate().network_id();
    let mut snapshot = Snapshot::for_tests();
    snapshot.settings.display_name = "attic".into();
    snapshot.endpoint = EndpointState::Listening { port: 4010 };
    snapshot.lan = LanView { wanted: true, on: true, key: None, problem: None };
    snapshot.network.node = NodeState::Online;
    snapshot.network.sharing = true;
    snapshot.network.networks = vec![NetworkName { id, name: "Friends".into() }];
    snapshot.network.machines = vec![
        PeerMachine {
            peer: PeerId::random(),
            name: "Ben".into(),
            mark: None,
            networks: vec![id],
            state: MachineState::Ready,
            models: vec!["qwen3:8b".into()],
            running: 0,
            waiting: 0,
            tokens_per_sec: None,
            link: LinkShown::Nothing,
        },
        PeerMachine {
            peer: PeerId::random(),
            name: "Carla".into(),
            mark: None,
            networks: vec![id],
            state: MachineState::Offline,
            models: Vec::new(),
            running: 0,
            waiting: 0,
            tokens_per_sec: None,
            link: LinkShown::Nothing,
        },
    ];
    snapshot.engines = vec![EngineEntry {
        id: EngineId(1),
        name: "Ollama".into(),
        address: "http://127.0.0.1:11434".into(),
        running: EngineRunning::Running,
        models: vec![
            ("qwen3:8b".into(), ModelShown::Loaded),
            ("llama3".into(), ModelShown::NotLoaded),
        ],
    }];
    snapshot.activity.in_flight = 1;
    let version: Version = "0.4.0".parse().unwrap();
    snapshot.update = Some(UpdateView {
        running: Version::running(),
        known: KnownRelease::Available(version),
        line: Some(UpdateLine::Found { version }),
        can_update: true,
        not_offered: None,
    });
    let text = super::texts::status(&snapshot);
    let expected = format!(
        "Server     attic, version {}\n\
         Endpoint   http://127.0.0.1:4010/v1, and on the LAN with its key\n\
         Network    online, answering for its networks\n\
         Networks   Friends (2 machines)\n\
         Machines   Ben     ready     qwen3:8b\n\
         \x20          Carla   offline\n\
         Engines    http://127.0.0.1:11434   Ollama   qwen3:8b (loaded), llama3 (not loaded)\n\
         Requests   1 running, 0 waiting\n\
         Update     Version 0.4.0 is available. It is installed at the next start.",
        Version::running()
    );
    assert_eq!(text, expected);

    snapshot.lan.on = false;
    snapshot.lan.problem = Some(LanProblem::Port(crate::proxy::PortProblem::InUse));
    let text = super::texts::status(&snapshot);
    assert!(text.contains("the LAN is asked for, but it is closed: Port 4010 is in use"), "{text}");

    let mut empty = Snapshot::for_tests();
    empty.endpoint = EndpointState::Listening { port: 4010 };
    let text = super::texts::status(&empty);
    assert!(text.contains("Network    not in a network"), "{text}");
    assert!(text.contains("Networks   none"), "{text}");
    assert!(text.contains("Machines   none"), "{text}");
    assert!(text.contains("Engines    none"), "{text}");
}

#[test]
fn the_log_line_for_a_node_that_is_off_does_not_repeat_network() {
    assert_eq!(
        super::texts::node_line(NodeState::Off, false),
        "server: not in a network"
    );
    assert_eq!(
        super::texts::node_line(NodeState::Online, true),
        "server: network online, answering for its networks"
    );
}

#[test]
fn accented_names_are_counted_as_characters() {
    let id = InviteCode::generate().network_id();
    let mut snapshot = Snapshot::for_tests();
    snapshot.endpoint = EndpointState::Listening { port: 4010 };
    snapshot.network.networks = vec![NetworkName { id, name: "Friends".into() }];
    snapshot.network.machines = vec![
        PeerMachine {
            peer: PeerId::random(),
            name: "Zoé".into(),
            mark: None,
            networks: vec![id],
            state: MachineState::Ready,
            models: Vec::new(),
            running: 0,
            waiting: 0,
            tokens_per_sec: None,
            link: LinkShown::Nothing,
        },
        PeerMachine {
            peer: PeerId::random(),
            name: "Ben".into(),
            mark: None,
            networks: vec![id],
            state: MachineState::Offline,
            models: Vec::new(),
            running: 0,
            waiting: 0,
            tokens_per_sec: None,
            link: LinkShown::Nothing,
        },
    ];
    let text = super::texts::status(&snapshot);
    assert!(text.contains("Machines   Zoé   ready\n           Ben   offline"), "{text}");
    assert!(text.lines().all(|line| line.trim_end() == line), "{text}");
}

#[test]
fn the_lan_address_is_not_loopback_when_there_is_no_way_out() {
    assert_eq!(
        super::answer::lan_address_for(None, 4010),
        "This computer's address on the LAN is not known now; the port is 4010."
    );
    assert_eq!(
        super::answer::lan_address_for(Some(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)), 4010),
        "This computer's address on the LAN is not known now; the port is 4010."
    );
    assert_eq!(
        super::answer::lan_address_for(
            Some(std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 10))),
            4010
        ),
        "http://192.0.2.10:4010/v1"
    );
}

#[test]
fn stop_lets_a_streaming_answer_arrive_whole() {
    let machine = crate::whole_machines::Machine::new("Ben", Some(B_MODEL), stopping());
    let (steer, stop) = steer_of(&machine);
    let mut client = machine.send(&chat(Some(B_MODEL)));
    begins(&mut client);

    let core = machine.core.clone();
    let gate = machine.gate.clone();
    let serve_steer = steer.clone();
    let serve_stop = stop.clone();
    let serving = thread::spawn(move || {
        run::serve(&core, &serve_steer, &serve_stop, &gate, rhythm(Duration::from_secs(5)))
    });
    let stop_steer = steer.clone();
    let stopper = thread::spawn(move || stop_steer.answer(Request::Stop));

    let deadline = Instant::now() + Duration::from_secs(5);
    while steer.stage() != Stage::Stopping {
        assert!(Instant::now() < deadline, "the server did not begin to stop");
        thread::sleep(Duration::from_millis(10));
    }
    let status = steer.answer(Request::Status);
    assert_eq!(status.code, 0);
    assert!(status.out.contains("Stopping: 1 request left"), "{}", status.out);
    assert!(!stopper.is_finished(), "stop answered before the core ended");

    let refused = machine.ask(&chat(Some(B_MODEL)));
    assert_eq!(refused.status, 503);
    assert!(refused.header("retry-after").is_some(), "{refused:?}");

    machine.engine.release();
    let tail = rest(&mut client);
    assert_eq!(tail, STREAMED[2].to_owned() + STREAMED[3]);
    assert_eq!(stopper.join().unwrap().code, 0);
    assert_eq!(serving.join().unwrap(), Ended::Well);
    let logs = logs();
    assert!(logs.iter().any(|line| line.contains("server: stopped")), "{logs:?}");
    assert!(!logs.iter().any(|line| line.contains("0 answers")), "{logs:?}");
}

#[test]
fn stop_cuts_off_an_answer_that_never_ends_after_the_limit() {
    let machine = crate::whole_machines::Machine::new("Ben", Some(B_MODEL), stopping());
    let (steer, stop) = steer_of(&machine);
    let mut client = machine.send(&chat(Some(B_MODEL)));
    begins(&mut client);

    let core = machine.core.clone();
    let gate = machine.gate.clone();
    let serve_steer = steer.clone();
    let serve_stop = stop.clone();
    let serving = thread::spawn(move || {
        run::serve(&core, &serve_steer, &serve_stop, &gate, rhythm(Duration::from_secs(1)))
    });
    let stop_steer = steer.clone();
    let stopper = thread::spawn(move || stop_steer.answer(Request::Stop));
    let begun = Instant::now();
    assert_eq!(stopper.join().unwrap().code, 0);
    assert_eq!(serving.join().unwrap(), Ended::Well);
    let waited = begun.elapsed();
    assert!(waited >= Duration::from_millis(900), "{waited:?}");
    assert!(waited < Duration::from_secs(10), "{waited:?}");
    breaks_off(&mut client, Duration::from_secs(5));
    machine.engine.release();
    let logs = logs();
    assert!(
        logs.iter().any(|line| line.contains("1 answer was cut off")),
        "{logs:?}"
    );
}

#[test]
fn the_lan_retry_waits_longer_on_linux() {
    assert_eq!(run::Rhythm::REAL.endpoint_every, Duration::from_secs(30));
    #[cfg(windows)]
    assert_eq!(run::Rhythm::REAL.lan_every, Duration::from_secs(30));
    #[cfg(not(windows))]
    assert_eq!(run::Rhythm::REAL.lan_every, Duration::from_secs(300));
}

#[test]
fn a_closed_endpoint_and_a_closed_lan_are_tried_again() {
    let rhythm = Rhythm {
        stop_wait: Duration::from_secs(120),
        endpoint_every: Duration::from_secs(30),
        lan_every: Duration::from_secs(30),
        node_every: Duration::from_secs(60),
    };
    let start = Instant::now();
    let mut retries = Retries::new(start, &rhythm);
    let mut snapshot = Snapshot::for_tests();
    snapshot.endpoint = EndpointState::Unavailable {
        port: 4010,
        reason: crate::proxy::PortProblem::InUse,
    };
    snapshot.network.node = NodeState::Failed(crate::network::life::NodeProblem::Ended);

    assert!(retries.due(&snapshot, start, &rhythm).is_empty());
    let thirty = start + Duration::from_secs(30);
    let due = retries.due(&snapshot, thirty, &rhythm);
    assert!(due.iter().any(|cmd| matches!(cmd, Command::SaveSettings(_))), "{due:?}");
    assert!(!due.iter().any(|cmd| matches!(cmd, Command::RetryNetwork)), "{due:?}");
    retries.tried(&Command::SaveSettings(snapshot.settings.clone()), thirty, &rhythm);
    let sixty = start + Duration::from_secs(60);
    let due = retries.due(&snapshot, sixty, &rhythm);
    assert!(due.iter().any(|cmd| matches!(cmd, Command::SaveSettings(_))), "{due:?}");
    assert!(due.iter().any(|cmd| matches!(cmd, Command::RetryNetwork)), "{due:?}");

    // A trouble first seen after an old due time does not fire at once.
    let mut retries = Retries::new(start, &rhythm);
    let later = start + Duration::from_secs(45);
    assert!(retries.due(&snapshot, later, &rhythm).is_empty());
    assert_eq!(retries.next(&snapshot), Some(later + Duration::from_secs(30)));
    let first_due = later + Duration::from_secs(30);
    assert!(retries.due(&snapshot, first_due, &rhythm).iter().any(|cmd| {
        matches!(cmd, Command::SaveSettings(_))
    }));
    retries.tried(&Command::SaveSettings(snapshot.settings.clone()), first_due, &rhythm);
    assert_eq!(retries.next(&snapshot), Some(first_due + Duration::from_secs(30)));

    // The endpoint opens; the LAN is still asked for, and is tried.
    snapshot.endpoint = EndpointState::Listening { port: 4010 };
    snapshot.lan = LanView {
        wanted: true,
        on: false,
        key: None,
        problem: Some(LanProblem::Port(crate::proxy::PortProblem::InUse)),
    };
    let mut retries = Retries::new(start, &rhythm);
    let ninety = start + Duration::from_secs(90);
    assert!(retries.due(&snapshot, ninety, &rhythm).is_empty());
    let due = retries.due(&snapshot, ninety + Duration::from_secs(30), &rhythm);
    assert!(due.iter().any(|cmd| matches!(cmd, Command::SetLan(true))), "{due:?}");
    assert!(!due.iter().any(|cmd| matches!(cmd, Command::SaveSettings(_))), "{due:?}");

    // The LAN opens later: nothing more is tried for it.
    snapshot.lan.on = true;
    snapshot.lan.problem = None;
    let mut retries = Retries::new(start, &rhythm);
    let due = retries.due(&snapshot, start + Duration::from_secs(120), &rhythm);
    assert!(!due.iter().any(|cmd| matches!(cmd, Command::SetLan(true))), "{due:?}");
    assert!(
        retries.next(&snapshot).is_none_or(|next| next > start + Duration::from_secs(120)),
        "the LAN is still waited for"
    );
}

#[test]
fn lan_off_ends_the_attempts_and_a_refused_lan_on_is_not_tried_again() {
    let rhythm = Rhythm {
        stop_wait: Duration::from_secs(120),
        endpoint_every: Duration::from_secs(30),
        lan_every: Duration::from_secs(30),
        node_every: Duration::from_secs(60),
    };
    let start = Instant::now();
    let later = start + Duration::from_secs(300);
    let mut snapshot = Snapshot::for_tests();
    snapshot.endpoint = EndpointState::Listening { port: 4010 };
    snapshot.lan = LanView {
        wanted: true,
        on: false,
        key: None,
        problem: Some(LanProblem::Port(crate::proxy::PortProblem::InUse)),
    };
    let mut retries = Retries::new(start, &rhythm);
    assert!(retries.due(&snapshot, later, &rhythm).is_empty());
    let due_time = later + Duration::from_secs(30);
    assert!(retries.due(&snapshot, due_time, &rhythm).iter().any(|c| matches!(c, Command::SetLan(true))));

    // `lan off`: the saved switch is off, so nothing is tried again.
    snapshot.lan = LanView { wanted: false, on: false, key: None, problem: None };
    let mut retries = Retries::new(start, &rhythm);
    let due = retries.due(&snapshot, later, &rhythm);
    assert!(!due.iter().any(|cmd| matches!(cmd, Command::SetLan(true))), "{due:?}");
    assert!(retries.next(&snapshot).is_none());

    // A refused `lan on` keeps the saved switch off, so it is not tried again either.
    snapshot.lan = LanView {
        wanted: false,
        on: false,
        key: Some("sk-not-a-real-key".into()),
        problem: Some(LanProblem::Port(crate::proxy::PortProblem::InUse)),
    };
    let mut retries = Retries::new(start, &rhythm);
    let due = retries.due(&snapshot, later, &rhythm);
    assert!(!due.iter().any(|cmd| matches!(cmd, Command::SetLan(true))), "{due:?}");
    assert!(retries.next(&snapshot).is_none());
}

#[test]
fn a_refused_lan_on_says_why_and_keeps_the_switch_off() {
    let machine = crate::whole_machines::Machine::new("attic", None, StandIn::whole());
    std::fs::create_dir(machine.dir.path().join("settings/lan-key.json")).unwrap();
    let (steer, _stop) = steer_of(&machine);
    let reply = steer.answer(Request::Lan(true));
    assert_eq!(reply.code, 1);
    assert!(reply.err.contains("LAN key could not be saved"), "{}", reply.err);
    let new_key = steer.answer(Request::NewLanKey);
    assert_eq!(new_key.code, 1);
    assert!(new_key.err.contains("LAN key could not be saved"), "{}", new_key.err);
    let snapshot = machine.latest();
    assert!(!snapshot.lan.on);
    assert!(!snapshot.lan.wanted);
    assert_eq!(snapshot.lan.problem, Some(LanProblem::KeyNotSaved));
    let status = steer.answer(Request::Status);
    assert!(!status.out.contains("the LAN is asked for"), "{}", status.out);
}

#[test]
fn a_request_during_starting_is_refused_and_status_says_what_it_does() {
    let stop = StopSignal::new();
    let steer = Steering::new(stop, Gate::default());
    let status = steer.answer(Request::Status);
    assert_eq!(status.code, 0);
    assert!(status.out.starts_with("Starting: "), "{}", status.out);
    let refused = steer.answer(Request::Networks);
    assert_eq!(refused.code, 1);
    assert_eq!(refused.err.trim(), "The server is still starting. Try again in a moment.");
}

#[test]
fn serve_wakes_for_a_lost_port_and_a_closed_lan_that_are_freed_later() {
    let every = Duration::from_millis(200);
    let rhythm = Rhythm {
        stop_wait: Duration::from_secs(1),
        endpoint_every: every,
        lan_every: every,
        node_every: every,
    };

    // The port is lost after the server has run well for longer than the interval.
    let blocked = Arc::new(AtomicBool::new(false));
    let react_blocked = blocked.clone();
    let (core, script, updates) = crate::core::CoreHandle::scripted(
        Snapshot::for_tests(),
        move |snapshot, command| {
            if let Command::SaveSettings(settings) = command {
                snapshot.settings = settings.clone();
                if !react_blocked.load(Ordering::SeqCst) {
                    snapshot.endpoint = EndpointState::Listening { port: settings.port };
                }
            }
        },
    );
    let core = Arc::new(core);
    let gate = Gate::default();
    let (steer, stop) = steering(core.clone(), gate.clone());
    let logger = run::spawn_logger(updates, steer.clone());
    let serving = {
        let core = core.clone();
        let steer = steer.clone();
        let stop = stop.clone();
        let gate = gate.clone();
        thread::spawn(move || run::serve(&core, &steer, &stop, &gate, rhythm))
    };
    thread::sleep(every + Duration::from_millis(60));
    blocked.store(true, Ordering::SeqCst);
    let lost = Instant::now();
    script.update(|snapshot| {
        snapshot.endpoint = EndpointState::Unavailable {
            port: 4010,
            reason: PortProblem::InUse,
        };
    });
    wait_until("the port is tried", Duration::from_secs(2), || {
        script.commands().iter().any(|command| matches!(command, Command::SaveSettings(_)))
    });
    let waited = lost.elapsed();
    assert!(waited >= every.mul_f64(0.75), "the retry came at once: {waited:?}");
    blocked.store(false, Ordering::SeqCst);
    wait_until("the port opens", Duration::from_secs(2), || {
        core.latest().endpoint == EndpointState::Listening { port: 4010 }
    });
    assert!(
        script.commands().iter().all(|command| matches!(command, Command::SaveSettings(_))),
        "{:?}",
        script.commands()
    );
    stop.ask();
    assert_eq!(serving.join().unwrap(), Ended::Well);
    logger.wait(Duration::from_secs(2));

    // The LAN is closed by a taken port after it was well open, and opens after the port is freed.
    let mut initial = Snapshot::for_tests();
    initial.lan = LanView {
        wanted: true,
        on: true,
        key: Some(Hidden::new("sk-test")),
        problem: None,
    };
    let blocked = Arc::new(AtomicBool::new(false));
    let react_blocked = blocked.clone();
    let (core, script, updates) = crate::core::CoreHandle::scripted(
        initial,
        move |snapshot, command| {
            if matches!(command, Command::SetLan(true)) && !react_blocked.load(Ordering::SeqCst) {
                snapshot.lan.on = true;
                snapshot.lan.problem = None;
            }
        },
    );
    let core = Arc::new(core);
    let gate = Gate::default();
    let (steer, stop) = steering(core.clone(), gate.clone());
    let logger = run::spawn_logger(updates, steer.clone());
    let serving = {
        let core = core.clone();
        let steer = steer.clone();
        let stop = stop.clone();
        let gate = gate.clone();
        thread::spawn(move || run::serve(&core, &steer, &stop, &gate, rhythm))
    };
    thread::sleep(every + Duration::from_millis(60));
    blocked.store(true, Ordering::SeqCst);
    let closed = Instant::now();
    script.update(|snapshot| {
        snapshot.lan.on = false;
        snapshot.lan.problem = Some(LanProblem::Port(PortProblem::InUse));
    });
    wait_until("the LAN is tried", Duration::from_secs(2), || {
        script.commands().iter().any(|command| matches!(command, Command::SetLan(true)))
    });
    let waited = closed.elapsed();
    assert!(waited >= every.mul_f64(0.75), "the LAN retry came at once: {waited:?}");
    blocked.store(false, Ordering::SeqCst);
    wait_until("the LAN opens", Duration::from_secs(2), || {
        core.latest().lan.on
    });
    assert!(
        script.commands().iter().all(|command| matches!(command, Command::SetLan(true))),
        "{:?}",
        script.commands()
    );
    stop.ask();
    assert_eq!(serving.join().unwrap(), Ended::Well);
    logger.wait(Duration::from_secs(2));
}

#[test]
fn a_retried_endpoint_keeps_the_settings_changed_meanwhile() {
    let every = Duration::from_millis(150);
    let rhythm = Rhythm {
        stop_wait: Duration::from_secs(1),
        endpoint_every: every,
        lan_every: every,
        node_every: every,
    };
    let mut initial = Snapshot::for_tests();
    initial.settings.display_name = "Old".into();
    initial.endpoint = EndpointState::Unavailable {
        port: 4010,
        reason: PortProblem::InUse,
    };
    let (core, script, updates) = crate::core::CoreHandle::scripted(
        initial,
        |snapshot, command| {
            if let Command::SaveSettings(settings) = command {
                snapshot.settings = settings.clone();
                snapshot.endpoint = EndpointState::Listening { port: settings.port };
            }
        },
    );
    let core = Arc::new(core);
    let gate = Gate::default();
    let (steer, stop) = steering(core.clone(), gate.clone());
    let held = steer.change_lock();
    let logger = run::spawn_logger(updates, steer.clone());
    let serving = {
        let core = core.clone();
        let steer = steer.clone();
        let stop = stop.clone();
        let gate = gate.clone();
        thread::spawn(move || run::serve(&core, &steer, &stop, &gate, rhythm))
    };
    // The retry is due and waits for the change lock.
    thread::sleep(every + Duration::from_millis(60));
    assert!(script.commands().is_empty(), "{:?}", script.commands());
    script.update(|snapshot| snapshot.settings.display_name = "New".into());
    thread::sleep(Duration::from_millis(50));
    assert!(script.commands().is_empty(), "{:?}", script.commands());
    drop(held);
    wait_until("the retried endpoint", Duration::from_secs(2), || {
        script.commands().iter().any(|command| matches!(command, Command::SaveSettings(_)))
    });
    let settings = script
        .commands()
        .into_iter()
        .find_map(|command| match command {
            Command::SaveSettings(settings) => Some(settings),
            _ => None,
        })
        .expect("the retried SaveSettings");
    assert_eq!(settings.display_name, "New");
    wait_until("the port opens", Duration::from_secs(2), || {
        core.latest().endpoint == EndpointState::Listening { port: 4010 }
    });
    stop.ask();
    assert_eq!(serving.join().unwrap(), Ended::Well);
    logger.wait(Duration::from_secs(2));
}

#[test]
fn an_ended_core_stops_the_server_and_answers_a_waiting_stop() {
    let (core, script, updates) =
        crate::core::CoreHandle::scripted(Snapshot::for_tests(), |_, _| {});
    let core = Arc::new(core);
    let gate = Gate::default();
    let (steer, stop) = steering(core.clone(), gate.clone());
    let logger = run::spawn_logger(updates, steer.clone());
    script.end();
    wait_until("the logger sees the end", Duration::from_secs(2), || {
        steer.core_ended()
    });
    let stop_steer = steer.clone();
    let waiting = thread::spawn(move || stop_steer.answer(Request::Stop));
    wait_until("a stop is asked for", Duration::from_secs(1), || stop.is_asked());
    let serving = {
        let core = core.clone();
        let steer = steer.clone();
        let gate = gate.clone();
        thread::spawn(move || {
            run::serve(&core, &steer, &stop, &gate, rhythm(Duration::from_secs(1)))
        })
    };
    assert_eq!(serving.join().unwrap(), Ended::Failed);
    assert_eq!(waiting.join().unwrap().code, 0);
    assert!(logs().iter().any(|line| line.contains("the core ended by itself")), "{:?}", logs());
    let begun = Instant::now();
    let _ = core.ask(Command::ShowEngines(false));
    assert!(begun.elapsed() < Duration::from_secs(1), "ask hung after the core ended");
    logger.wait(Duration::from_secs(2));
}

#[test]
fn the_logger_wait_is_limited() {
    let (sender, updates) = futures::channel::mpsc::unbounded::<Arc<Snapshot>>();
    let steer = Steering::new(StopSignal::new(), Gate::default());
    let logger = run::spawn_logger(updates, steer);
    let begun = Instant::now();
    logger.wait(Duration::from_millis(100));
    assert!(begun.elapsed() < Duration::from_secs(1), "the logger wait hung");
    drop(sender);
}

#[test]
fn engine_list_waits_the_whole_time_and_lists_all_engines() {
    let first = FoundEngine {
        address: "127.0.0.1:11434".into(),
        name: "Ollama".into(),
        models: 1,
    };
    let second = FoundEngine {
        address: "127.0.0.1:1234".into(),
        name: "LM Studio".into(),
        models: 2,
    };
    let asked = first.clone();
    let (core, script, _updates) = crate::core::CoreHandle::scripted(
        Snapshot::for_tests(),
        move |snapshot, command| {
            if matches!(command, Command::ShowEngines(true)) {
                snapshot.found = vec![asked.clone()];
            }
        },
    );
    let waits = quick_waits(Duration::from_secs(5), Duration::from_secs(5));
    let (steer, _stop) = steering_with(Arc::new(core), Gate::default(), waits);
    let begun = Instant::now();
    let asking = {
        let steer = steer.clone();
        thread::spawn(move || steer.answer(Request::Engines))
    };
    thread::sleep(Duration::from_millis(80));
    script.update(|snapshot| snapshot.found.push(second.clone()));
    let reply = asking.join().unwrap();
    let waited = begun.elapsed();
    assert!(waited >= waits.engine_look.mul_f64(0.75), "engine list returned early: {waited:?}");
    assert_eq!(reply.code, 0, "{}", reply.err);
    assert!(reply.out.contains(&first.address), "{}", reply.out);
    assert!(reply.out.contains(&second.address), "{}", reply.out);
}

#[test]
fn a_command_that_cannot_get_the_lock_in_time_is_refused_and_does_nothing() {
    let (core, script, _updates) =
        crate::core::CoreHandle::scripted(Snapshot::for_tests(), |_, _| {});
    let waits = quick_waits(Duration::from_millis(150), Duration::from_secs(5));
    let (steer, _stop) = steering_with(Arc::new(core), Gate::default(), waits);
    let _held = steer.change_lock();
    let begun = Instant::now();
    let reply = steer.answer(Request::SetName(Secret::new("Zoé")));
    let waited = begun.elapsed();
    assert_eq!(reply.code, 1);
    assert_eq!(reply.err.trim(), "The server is busy with another command. Try again.");
    assert!(waited >= Duration::from_millis(100) && waited < Duration::from_secs(1), "{waited:?}");
    assert!(script.commands().is_empty(), "{:?}", script.commands());
}

#[test]
fn create_waits_for_the_way_until_its_deadline() {
    let (core, script, _updates) = crate::core::CoreHandle::scripted(
        Snapshot::for_tests(),
        |snapshot, command| match command {
            Command::CreateNetwork { .. } => {
                let id = InviteCode::generate().network_id();
                snapshot.network.invitation = Some(Invitation {
                    id,
                    name: "Friends".into(),
                    text: Hidden::new("Friends: CODE"),
                    code: Hidden::new("CODE"),
                    way: None,
                });
            }
            Command::CloseInvitation => snapshot.network.invitation = None,
            _ => {}
        },
    );
    let waits = quick_waits(Duration::from_millis(220), Duration::from_secs(5));
    let (steer, _stop) = steering_with(Arc::new(core), Gate::default(), waits);
    let guard = steer.change_lock();
    let begun = Instant::now();
    let creating = {
        let steer = steer.clone();
        thread::spawn(move || steer.answer(Request::Create { name: Secret::new("Friends") }))
    };
    thread::sleep(Duration::from_millis(90));
    drop(guard);
    let reply = creating.join().unwrap();
    let waited = begun.elapsed();
    assert!(waited >= Duration::from_millis(180), "too early: {waited:?}");
    assert!(waited < Duration::from_secs(1), "the deadline was not shared: {waited:?}");
    assert_eq!(reply.code, 0, "{}", reply.err);
    assert!(reply.out.contains("Friends: CODE"), "{}", reply.out);
    assert!(reply.err.contains("does not say where this server is"), "{}", reply.err);
    assert!(script.commands().iter().any(|command| matches!(command, Command::CloseInvitation)));
}

#[test]
fn new_key_succeeds_while_the_lan_is_closed_by_its_port() {
    let mut snapshot = Snapshot::for_tests();
    snapshot.lan = LanView {
        wanted: true,
        on: false,
        key: Some(Hidden::new("sk-old")),
        problem: Some(LanProblem::Port(PortProblem::InUse)),
    };
    let (core, _script, _updates) =
        crate::core::CoreHandle::scripted(snapshot, |snapshot, command| {
            if matches!(command, Command::NewLanKey) {
                snapshot.lan.key = Some(Hidden::new("sk-new"));
            }
        });
    let (steer, _stop) = steering(Arc::new(core), Gate::default());
    let reply = steer.answer(Request::NewLanKey);
    assert_eq!(reply.code, 0, "{}", reply.err);
    assert_eq!(reply.out.trim(), "sk-new");
}

#[test]
fn lan_on_succeeds_when_already_on_after_a_failed_new_key() {
    let mut snapshot = Snapshot::for_tests();
    snapshot.lan = LanView {
        wanted: true,
        on: true,
        key: Some(Hidden::new("sk-old")),
        problem: Some(LanProblem::KeyNotSaved),
    };
    let (core, _script, _updates) =
        crate::core::CoreHandle::scripted(snapshot, |_, _| {});
    let (steer, _stop) = steering(Arc::new(core), Gate::default());
    let reply = steer.answer(Request::Lan(true));
    assert_eq!(reply.code, 0, "{}", reply.err);
    assert!(reply.out.contains("sk-old"), "{}", reply.out);
}

#[test]
fn set_port_says_on_stderr_when_the_lan_is_closed() {
    let (core, _script, _updates) =
        crate::core::CoreHandle::scripted(Snapshot::for_tests(), |snapshot, command| {
            if let Command::SaveSettings(settings) = command {
                snapshot.settings = settings.clone();
                snapshot.endpoint = EndpointState::Listening { port: settings.port };
                snapshot.lan = LanView {
                    wanted: true,
                    on: false,
                    key: Some(Hidden::new("sk-test")),
                    problem: Some(LanProblem::Port(PortProblem::InUse)),
                };
            }
        });
    let (steer, _stop) = steering(Arc::new(core), Gate::default());
    let reply = steer.answer(Request::SetPort(5000));
    assert_eq!(reply.code, 0, "{}", reply.err);
    assert!(reply.out.is_empty(), "{}", reply.out);
    assert_eq!(
        reply.err.trim(),
        "The LAN is closed: Port 5000 is in use. It is tried again."
    );
}

#[test]
fn a_stop_command_does_not_count_as_a_signal() {
    let stop = StopSignal::new();
    stop.ask();
    stop.signal();
    assert!(!stop.is_asked_again());
    assert!(!stop.wait_again(Duration::from_millis(20)));
    stop.signal();
    assert!(stop.is_asked_again());
    assert!(stop.wait_again(Duration::from_millis(20)));

    let first = StopSignal::new();
    first.signal();
    assert!(first.is_asked());
    assert!(!first.is_asked_again());
    first.signal();
    assert!(first.is_asked_again());
}

#[test]
fn the_available_version_is_in_the_status_and_once_in_the_log() {
    let version: Version = "9.9.9".parse().unwrap();
    let mut snapshot = Snapshot::for_tests();
    snapshot.update = Some(UpdateView {
        running: Version::running(),
        known: KnownRelease::Available(version),
        line: Some(UpdateLine::Found { version }),
        can_update: false,
        not_offered: None,
    });
    let text = super::texts::status(&snapshot);
    assert!(
        text.contains("Update     Version 9.9.9 is available. It is installed at the next start."),
        "{text}"
    );
    let (sender, updates) = futures::channel::mpsc::unbounded::<Arc<Snapshot>>();
    let steer = Steering::new(StopSignal::new(), Gate::default());
    let logger = run::spawn_logger(updates, steer);
    let _ = sender.unbounded_send(Arc::new(snapshot.clone()));
    let _ = sender.unbounded_send(Arc::new(snapshot.clone()));
    drop(sender);
    logger.wait(Duration::from_secs(2));
    let lines: Vec<String> = logs()
        .into_iter()
        .filter(|line| {
            line.contains("Version 9.9.9 is available. It is installed at the next start.")
        })
        .collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
}

#[test]
fn a_failed_or_switched_off_version_says_why_in_the_status_and_log() {
    let version: Version = "9.9.8".parse().unwrap();
    for (why, sentence) in [
        (
            NotOffered::FailedHere,
            "Version 9.9.8 is available, but it did not start here. It is not tried again.",
        ),
        (NotOffered::UpdatesOff, "Version 9.9.8 is available. Updates are off."),
    ] {
        let mut snapshot = Snapshot::for_tests();
        snapshot.update = Some(UpdateView {
            running: Version::running(),
            known: KnownRelease::Available(version),
            line: None,
            can_update: false,
            not_offered: Some(why),
        });
        let text = super::texts::status(&snapshot);
        assert!(text.contains(&format!("Update     {sentence}")), "{text}");
        let (sender, updates) = futures::channel::mpsc::unbounded::<Arc<Snapshot>>();
        let steer = Steering::new(StopSignal::new(), Gate::default());
        let logger = run::spawn_logger(updates, steer);
        let _ = sender.unbounded_send(Arc::new(snapshot.clone()));
        let _ = sender.unbounded_send(Arc::new(snapshot));
        drop(sender);
        logger.wait(Duration::from_secs(2));
        let lines: Vec<String> =
            logs().into_iter().filter(|line| line.contains(sentence)).collect();
        assert_eq!(lines.len(), 1, "{why:?}: {lines:?}");
    }
}

#[test]
fn confirm_happens_after_the_time_or_at_an_orderly_stop() {
    assert_eq!(run::CONFIRM_WITHIN, Duration::from_secs(60));
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("settings");
    std::fs::create_dir_all(&dir).unwrap();
    let program = temp.path().join("llm-mesh-server");
    std::fs::write(&program, b"program").unwrap();
    let place = crate::update::replace::Place::of(program);
    let note = super::update::Note {
        from: "0.0.1".parse().unwrap(),
        to: Version::running(),
        starts: 1,
    };
    let note_bytes = serde_json::to_vec(&note).unwrap();

    std::fs::write(dir.join("update.json"), &note_bytes).unwrap();
    let has_started = crate::core::state::HasStarted::default();
    let confirmer = run::Confirm::start(&dir, &place, &has_started, Duration::from_millis(80));
    assert!(!has_started.is_set());
    wait_until("the update to be confirmed", Duration::from_secs(2), || {
        has_started.is_set()
    });
    assert!(!dir.join("update.json").exists());
    confirmer.cancel();

    std::fs::write(dir.join("update.json"), &note_bytes).unwrap();
    let has_started = crate::core::state::HasStarted::default();
    let confirmer = run::Confirm::start(&dir, &place, &has_started, Duration::from_secs(60));
    assert!(!has_started.is_set());
    confirmer.confirm_now(&dir, &place, &has_started);
    assert!(has_started.is_set());
    assert!(!dir.join("update.json").exists());

    std::fs::write(dir.join("update.json"), &note_bytes).unwrap();
    let has_started = crate::core::state::HasStarted::default();
    let confirmer = run::Confirm::start(&dir, &place, &has_started, Duration::from_secs(60));
    confirmer.cancel();
    assert!(!has_started.is_set());
    assert!(dir.join("update.json").exists());
}

struct LateStop {
    arrived: std::sync::mpsc::Sender<()>,
    release: Arc<(Mutex<bool>, Condvar)>,
    stop: StopSignal,
}

impl Answer for LateStop {
    fn answer(&self, request: Request) -> super::control::Reply {
        if request == Request::Stop {
            self.arrived.send(()).ok();
            let (lock, changed) = &*self.release;
            let mut go = lock.lock().unwrap();
            while !*go {
                go = changed.wait(go).unwrap();
            }
            self.stop.ask();
        }
        super::control::Reply { code: 0, out: String::new(), err: String::new() }
    }
}

#[test]
fn a_stop_that_arrives_as_late_as_the_control_channel_allows_ends_well() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().to_path_buf();
    let stop = StopSignal::new();
    let steering = Steering::new(stop.clone(), Gate::default());
    let (arrived_tx, arrived_rx) = std::sync::mpsc::channel();
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let answer = Arc::new(LateStop {
        arrived: arrived_tx,
        release: release.clone(),
        stop: stop.clone(),
    });
    let listening = control::listen(&dir, None, answer).unwrap();
    let instance = crate::instance::start_server(&dir, Duration::ZERO).unwrap();
    let client_dir = dir.clone();
    let client = thread::spawn(move || {
        control::send(&client_dir, &Request::Stop, Duration::from_secs(5))
    });
    arrived_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the stop reached the answer");
    let hand_over_steering = steering.clone();
    let hand_over_stop = stop.clone();
    let handover = thread::spawn(move || {
        run::end_hand_over(&hand_over_steering, listening, instance, &hand_over_stop)
    });
    // A helper that looked at `stop` before the control channel was dropped would return here
    // before the answer was let go.
    thread::sleep(Duration::from_millis(200));
    {
        let (lock, changed) = &*release;
        *lock.lock().unwrap() = true;
        changed.notify_all();
    }
    assert_eq!(handover.join().unwrap(), Ended::Well);
    assert_eq!(client.join().unwrap().unwrap().code, 0);
}

/// Left out of the fast tests, for they take seconds each.
mod slow {
    use super::*;

    #[test]
    fn every_request_works_or_says_why() {
        let engine = StandIn::whole();
        let machine = crate::whole_machines::Machine::new("attic", Some(B_MODEL), engine);
        let (steer, _stop) = steer_of(&machine);

        let status = steer.answer(Request::Status);
        assert_eq!(status.code, 0);
        assert!(status.out.contains("Server     attic, version"), "{}", status.out);

        assert_eq!(steer.answer(Request::Networks).out.trim(), "none");
        assert_eq!(steer.answer(Request::Create { name: Secret::new("") }).code, 1);

        let created = steer.answer(Request::Create { name: Secret::new("Friends") });
        assert_eq!(created.code, 0, "{}", created.err);
        let invitation = created.out.trim().to_owned();
        let first_id = crate::whole_machines::id_of(&invitation);
        assert_eq!(machine.latest().network.networks.len(), 1);

        let second = steer.answer(Request::Create { name: Secret::new("Friends") });
        assert_eq!(second.code, 0, "{}", second.err);
        let second_id = crate::whole_machines::id_of(second.out.trim());
        assert_ne!(first_id, second_id);
        let list = steer.answer(Request::Networks);
        assert_eq!(list.code, 0);
        assert!(list.out.contains("#1  Friends"), "{}", list.out);
        assert!(list.out.contains("#2  Friends"), "{}", list.out);
        let ambiguous = steer.answer(Request::Invite { name: Secret::new("Friends") });
        assert_eq!(ambiguous.code, 1);
        let by_number = steer.answer(Request::Invite { name: Secret::new("#2") });
        assert_eq!(by_number.code, 0, "{}", by_number.err);
        assert_eq!(crate::whole_machines::id_of(by_number.out.trim()), second_id);
        assert_eq!(steer.answer(Request::Leave { name: Secret::new("#2") }).code, 0);
        assert_eq!(machine.latest().network.networks.len(), 1);
        assert_eq!(steer.answer(Request::Invite { name: Secret::new("Friends") }).code, 0);
        assert_eq!(steer.answer(Request::Leave { name: Secret::new("Friends") }).code, 0);
        assert_eq!(steer.answer(Request::Leave { name: Secret::new("Friends") }).code, 1);
        assert_eq!(steer.answer(Request::Invite { name: Secret::new("Friends") }).code, 1);

        let joined =
            steer.answer(Request::Join { name: None, text: Secret::new(invitation.clone()) });
        assert_eq!(joined.code, 0, "{}", joined.err);
        let bad = steer.answer(Request::Join {
            name: None,
            text: Secret::new("not-an-invitation-sekret"),
        });
        assert_eq!(bad.code, 1);
        assert!(!bad.err.contains("sekret"), "{}", bad.err);
        assert_eq!(steer.answer(Request::Leave { name: Secret::new("Friends") }).code, 0);

        let engines = steer.answer(Request::Engines);
        assert_eq!(engines.code, 0);
        assert!(engines.out.contains(B_MODEL), "{}", engines.out);

        let own = format!("http://127.0.0.1:{}", machine.latest().settings.port);
        let own_refused = steer.answer(Request::AddEngine {
            address: Secret::new(own),
            key: None,
        });
        assert_eq!(own_refused.code, 1);
        let not_address = steer.answer(Request::AddEngine {
            address: Secret::new("not an address"),
            key: None,
        });
        assert_eq!(not_address.code, 1);
        let second_engine = StandIn::whole();
        let address = format!("127.0.0.1:{}", second_engine.port);
        let added = steer.answer(Request::AddEngine {
            address: Secret::new(address.clone()),
            key: None,
        });
        assert_eq!(added.code, 0, "{}", added.err);
        let bad_key = steer.answer(Request::EngineKey {
            address: Secret::new(address.clone()),
            key: Some(Secret::new("bad key")),
        });
        assert_eq!(bad_key.code, 1);
        let good_key = steer.answer(Request::EngineKey {
            address: Secret::new(address.clone()),
            key: Some(Secret::new("good-key")),
        });
        assert_eq!(good_key.code, 0, "{}", good_key.err);
        let removed = steer.answer(Request::RemoveEngine { address: Secret::new(address.clone()) });
        assert_eq!(removed.code, 0, "{}", removed.err);
        let missing = steer.answer(Request::RemoveEngine { address: Secret::new(address) });
        assert_eq!(missing.code, 1);

        let named = steer.answer(Request::SetName(Secret::new("attic")));
        assert_eq!(named.code, 0, "{}", named.err);
        assert_eq!(machine.latest().settings.display_name, "attic");
        assert_eq!(steer.answer(Request::SetName(Secret::new(""))).code, 1);

        let port = free_port();
        let set_port = steer.answer(Request::SetPort(port));
        assert_eq!(set_port.code, 0, "{}", set_port.err);
        assert_eq!(machine.latest().settings.port, port);
        assert_eq!(machine.latest().endpoint, EndpointState::Listening { port });
        assert_eq!(steer.answer(Request::SetPort(80)).code, 1);

        assert_eq!(steer.answer(Request::SetSwitch(super::super::args::Switch::Sharing, false)).code, 0);
        assert!(!machine.latest().network.sharing);
        assert_eq!(steer.answer(Request::SetSwitch(super::super::args::Switch::Sharing, true)).code, 0);
        assert_eq!(steer.answer(Request::SetSwitch(super::super::args::Switch::RouterPort, false)).code, 0);
        assert!(!machine.latest().settings.port_mapping);
        assert_eq!(steer.answer(Request::SetSwitch(super::super::args::Switch::Overflow, true)).code, 0);
        assert!(machine.latest().settings.overflow);
        assert_eq!(steer.answer(Request::SetSwitch(super::super::args::Switch::Updates, false)).code, 0);
        assert!(!machine.latest().settings.look_for_updates);

        assert_eq!(steer.answer(Request::LanKey).code, 1);
        let lan_on = steer.answer(Request::Lan(true));
        assert_eq!(lan_on.code, 0, "{}", lan_on.err);
        assert!(
            lan_on.out.contains("http://")
                || lan_on.out.contains("This computer's address on the LAN is not known now;"),
            "{}",
            lan_on.out
        );
        assert!(
            lan_on.out.contains(&format!("The computer's firewall may have to let port {port} in.")),
            "{}",
            lan_on.out
        );
        let key = lan_on.out.lines().nth(1).expect("a key line").to_owned();
        assert!(key.starts_with("sk-"), "{key}");
        assert_eq!(machine.latest().lan.key.as_ref().unwrap().reveal(), key);
        let shown = steer.answer(Request::LanKey);
        assert_eq!(shown.code, 0);
        assert_eq!(shown.out.trim(), key);
        let new_key = steer.answer(Request::NewLanKey);
        assert_eq!(new_key.code, 0, "{}", new_key.err);
        let new_key = new_key.out.trim().to_owned();
        assert_ne!(new_key, key);
        assert_eq!(steer.answer(Request::LanKey).out.trim(), new_key);
        assert_eq!(steer.answer(Request::Lan(false)).code, 0);
        assert!(!machine.latest().lan.on);
        assert_eq!(steer.answer(Request::LanKey).out.trim(), new_key);

        assert_logs_clean(&secrets_of(&invitation).into_iter().chain([key, new_key]).collect::<Vec<_>>());
    }

    #[test]
    fn network_changes_say_why_when_another_copy_has_the_networks() {
        use crate::network::life::NodeProblem;

        let first = crate::whole_machines::Machine::new("attic", None, StandIn::whole());
        let (first_steer, _) = steer_of(&first);
        let created = first_steer.answer(Request::Create { name: Secret::new("Friends") });
        assert_eq!(created.code, 0, "{}", created.err);
        let invitation = created.out.trim().to_owned();
        let second = crate::whole_machines::Machine::in_folder(
            first.dir.clone(),
            &crate::whole_machines::NET,
            "attic",
            None,
            StandIn::whole(),
            |_| Vec::new(),
        );
        second.wait("the node is held by the first copy", Duration::from_secs(20), |now| {
            matches!(now.network.node, NodeState::Failed(NodeProblem::InUse))
        });
        let (steer, _) = steer_of(&second);
        for (reply, what) in [
            (steer.answer(Request::Create { name: Secret::new("Other") }), "create"),
            (
                steer.answer(Request::Join { name: None, text: Secret::new(invitation) }),
                "join",
            ),
            (steer.answer(Request::Leave { name: Secret::new("Friends") }), "leave"),
        ] {
            assert_eq!(reply.code, 1, "{what}: {reply:?}");
            assert!(
                reply.err.contains("Another copy of this app is using your networks."),
                "{what}: {}",
                reply.err
            );
        }
        assert_eq!(second.latest().network.networks.len(), 1);
    }

    #[test]
    fn invitations_with_quotes_blanks_line_ends_and_a_bom_are_accepted() {
        let machine = crate::whole_machines::Machine::new("attic", None, StandIn::whole());
        let (steer, _stop) = steer_of(&machine);
        let created = steer.answer(Request::Create { name: Secret::new("Friends") });
        assert_eq!(created.code, 0, "{}", created.err);
        let invitation = created.out.trim().to_owned();
        let (name, rest) = invitation.split_once(": ").expect("an invitation");
        let code = code_in(&invitation).to_string();
        let way = rest.split_once(" +").map(|(_, way)| way.to_owned());
        let messy_code = code.split('-').collect::<Vec<_>>().join("-\r\n");
        let variants = vec![
            format!("\u{feff}{invitation}\r\n"),
            format!("\"{invitation}\""),
            format!("  {invitation}  \r\n"),
            format!("\r\n{invitation}\r\n"),
            match &way {
                Some(way) => format!("{name}: {messy_code}\r\n +{way}"),
                None => format!("{name}: {messy_code}"),
            },
        ];
        for variant in variants {
            assert_eq!(steer.answer(Request::Leave { name: Secret::new("Friends") }).code, 0);
            let cleaned = ask::clean_secret(variant.as_bytes()).unwrap();
            let reply = steer.answer(Request::Join { name: None, text: Secret::new(cleaned) });
            assert_eq!(reply.code, 0, "{}", reply.err);
            assert_eq!(machine.latest().network.networks.len(), 1);
        }
        assert_logs_clean(&secrets_of(&invitation));
    }

    #[test]
    fn two_servers_meet_and_one_asks_the_other() {
        let b = crate::whole_machines::Machine::new("Ben", Some(B_MODEL), streaming());
        let a = crate::whole_machines::Machine::new("Anna", None, StandIn::whole());
        let (steer_a, _) = steer_of(&a);
        let (steer_b, _) = steer_of(&b);
        let created = steer_a.answer(Request::Create { name: Secret::new("Friends") });
        assert_eq!(created.code, 0, "{}", created.err);
        let invitation = created.out.trim().to_owned();
        let joined = steer_b.answer(Request::Join { name: None, text: Secret::new(invitation.clone()) });
        assert_eq!(joined.code, 0, "{}", joined.err);
        a.sees(&b, MachineState::Ready, MEETING);
        let answer = a.ask(&chat(Some(B_MODEL)));
        assert_eq!((answer.status, answer.body.as_str()), (200, streamed_by_b().as_str()));
        assert_eq!(b.engine.got().len(), 1);
        let status = steer_a.answer(Request::Status);
        assert_eq!(status.code, 0);
        assert!(status.out.contains("Ben"), "{}", status.out);
        assert!(status.out.contains("ready"), "{}", status.out);
        assert!(status.out.contains(B_MODEL), "{}", status.out);
        assert!(!status.out.contains(&b.peer().to_string()), "{}", status.out);
        assert_logs_clean(&secrets_of(&invitation));
    }

    #[test]
    fn the_key_is_not_in_a_reply_error_or_log() {
        let machine = crate::whole_machines::Machine::new("attic", None, StandIn::whole());
        let (steer, _stop) = steer_of(&machine);
        let reply = steer.answer(Request::Create { name: Secret::new("Friends") });
        let invitation = reply.out.trim().to_owned();
        let secrets = secrets_of(&invitation);
        let status = steer.answer(Request::Status);
        for secret in &secrets {
            assert!(!status.out.contains(secret), "{}", status.out);
            assert!(!format!("{reply:?}").contains(secret));
        }
        assert_logs_clean(&secrets);
    }
}

