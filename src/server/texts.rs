//! What the server says: the status of the machine, and the words around its lists.

use crate::core::state::{
    EndpointState, EngineEntry, EngineRunning, KnownRelease, LanProblem, Machine, MachineState,
    ModelShown, NodeState, NotOffered, Snapshot, UpdateLine, UpdateView, port_sentence,
};
use crate::network::life::NodeProblem;
use crate::update::{UpdateProblem, Version};

/// The widest label of the status, with three spaces after it.
const LABEL_WIDTH: usize = 8;

/// The status of the server, for `status`.
pub fn status(snapshot: &Snapshot) -> String {
    let mut rows = Vec::new();
    rows.push((
        "Server".to_owned(),
        vec![format!(
            "{}, version {}",
            snapshot.settings.display_name,
            Version::running()
        )],
    ));
    rows.push(("Endpoint".to_owned(), vec![endpoint_text(snapshot)]));
    rows.push(("Network".to_owned(), vec![node_word(snapshot.network.node, snapshot.network.sharing).to_owned()]));
    rows.push(("Networks".to_owned(), network_rows(snapshot)));
    rows.push(("Machines".to_owned(), machine_rows(snapshot)));
    rows.push(("Engines".to_owned(), engine_rows(&snapshot.engines)));
    rows.push((
        "Requests".to_owned(),
        vec![format!(
            "{} running, {} waiting",
            snapshot.activity.in_flight, snapshot.activity.queued
        )],
    ));
    if let Some(text) = snapshot.update.as_ref().and_then(update_text) {
        rows.push(("Update".to_owned(), vec![text]));
    }
    render(&rows)
}

/// The networks, for `network list`.
pub fn networks(snapshot: &Snapshot) -> String {
    let networks = &snapshot.network.networks;
    if networks.is_empty() {
        return "none".to_owned();
    }
    let lines = networks.iter().enumerate().map(|(at, network)| {
        let count = machine_count(snapshot, network.id);
        format!("#{}  {} ({})", at + 1, network.name, machines_word(count))
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// The engines in use and those found, for `engine list`.
pub fn engines(snapshot: &Snapshot) -> String {
    let mut lines = Vec::new();
    let used = engine_rows(&snapshot.engines);
    if used != vec!["none".to_owned()] {
        lines.extend(used);
    }
    for found in &snapshot.found {
        let models = match found.models {
            0 => "no model".to_owned(),
            1 => "1 model".to_owned(),
            n => format!("{n} models"),
        };
        lines.push(format!("{}   {}   {}, not used", found.address, found.name, models));
    }
    if lines.is_empty() {
        "none".to_owned()
    } else {
        lines.join("\n")
    }
}

/// The line that the log writes when the node changes.
pub fn node_line(node: NodeState, sharing: bool) -> String {
    match node {
        NodeState::Off => "server: not in a network".to_owned(),
        _ => format!("server: network {}", node_word(node, sharing)),
    }
}

/// What is said of the node, in the status and in the log.
pub fn node_word(node: NodeState, sharing: bool) -> &'static str {
    match node {
        NodeState::Off => "not in a network",
        NodeState::Starting => "starting",
        NodeState::Looking => "looking for its networks",
        NodeState::Online if sharing => "online, answering for its networks",
        NodeState::Online => "online, not answering for its networks",
        NodeState::NoInternet => "no internet, only machines on the LAN",
        NodeState::Failed(NodeProblem::InUse) => "failed: another copy has the settings",
        NodeState::Failed(NodeProblem::Identity) => "failed: no identity for its networks",
        NodeState::Failed(NodeProblem::Start) => "failed: the network could not start",
        NodeState::Failed(NodeProblem::Ended) => "failed: the network ended by itself",
    }
}

/// Why the LAN is asked for but closed, for the status and the log.
pub fn lan_closed_reason(snapshot: &Snapshot) -> String {
    match snapshot.lan.problem {
        Some(LanProblem::Port(reason)) => port_sentence(snapshot.settings.port, reason),
        Some(LanProblem::KeyNotSaved) => "The key could not be saved.".to_owned(),
        None => match &snapshot.endpoint {
            EndpointState::Unavailable { port, reason } => port_sentence(*port, *reason),
            EndpointState::Listening { .. } => "it is not open.".to_owned(),
        },
    }
}

/// The words of an update, if there is something to say about one.
pub(crate) fn update_text(update: &UpdateView) -> Option<String> {
    if let Some(line) = update.line {
        if matches!(line, UpdateLine::Found { .. } | UpdateLine::Waiting { .. })
            && let KnownRelease::Available(version) = update.known
        {
            match update.not_offered {
                Some(NotOffered::UpdatesOff) => {
                    return Some(format!("Version {version} is available. Updates are off."));
                }
                Some(NotOffered::FailedHere) => {
                    return Some(format!(
                        "Version {version} is available, but it did not start here. It is not tried again."
                    ));
                }
                None => {}
            }
        }
        return Some(match line {
            UpdateLine::Found { version } => format!(
                "Version {version} is available. It is installed at the next start."
            ),
            UpdateLine::Downloading { version, percent } => {
                format!("Downloading version {version}… {percent} %")
            }
            UpdateLine::Waiting { version } => format!(
                "Version {version} is available. It is installed at the next start."
            ),
            UpdateLine::Restarting => "Restarting…".to_owned(),
            UpdateLine::Failed { version, why } => format!(
                "Version {version} was not installed: {}.",
                update_problem(why)
            ),
            UpdateLine::Updated { version } => format!("Updated to version {version}."),
        });
    }
    match update.known {
        KnownRelease::Available(version) => Some(match update.not_offered {
            Some(NotOffered::UpdatesOff) => {
                format!("Version {version} is available. Updates are off.")
            }
            Some(NotOffered::FailedHere) => format!(
                "Version {version} is available, but it did not start here. It is not tried again."
            ),
            None => format!("Version {version} is available. It is installed at the next start."),
        }),
        _ => None,
    }
}

/// The version whose sentence is that it is installed at the next start, if the update says that.
pub(crate) fn installable(update: &UpdateView) -> Option<Version> {
    if update.not_offered.is_some() {
        return None;
    }
    match update.line {
        Some(UpdateLine::Found { version } | UpdateLine::Waiting { version }) => Some(version),
        Some(_) => None,
        None => match update.known {
            KnownRelease::Available(version) => Some(version),
            _ => None,
        },
    }
}

fn update_problem(why: UpdateProblem) -> String {
    match why {
        UpdateProblem::NoConnection => "no connection to GitHub".to_owned(),
        UpdateProblem::BadDownload => "the download was damaged".to_owned(),
        UpdateProblem::FolderNotWritable => "the program's folder cannot be written to".to_owned(),
        UpdateProblem::DiskFull => "there is not enough room on the disk".to_owned(),
        UpdateProblem::SelfCheck => "the new version does not run on this computer".to_owned(),
        UpdateProblem::OldInTheWay => "another copy is running from this folder".to_owned(),
        UpdateProblem::ReplaceRefused => "the program could not be replaced".to_owned(),
        UpdateProblem::Busy => "the server was busy for half an hour".to_owned(),
        UpdateProblem::DidNotStart { back_to } => {
            format!("it did not start, so version {back_to} is back")
        }
    }
}

fn endpoint_text(snapshot: &Snapshot) -> String {
    let mut text = match &snapshot.endpoint {
        EndpointState::Listening { port } => format!("http://127.0.0.1:{port}/v1"),
        EndpointState::Unavailable { port, reason } => {
            format!("http://127.0.0.1:{port}/v1 is not open: {}", port_sentence(*port, *reason))
        }
    };
    if snapshot.lan.on {
        text.push_str(", and on the LAN with its key");
    } else if snapshot.lan.wanted {
        text.push_str(&format!(
            "; the LAN is asked for, but it is closed: {}",
            lan_closed_reason(snapshot)
        ));
    }
    text
}

fn network_rows(snapshot: &Snapshot) -> Vec<String> {
    let networks = &snapshot.network.networks;
    if networks.is_empty() {
        return vec!["none".to_owned()];
    }
    networks
        .iter()
        .map(|network| {
            let count = machine_count(snapshot, network.id);
            format!("{} ({})", network.name, machines_word(count))
        })
        .collect()
}

fn machines_word(count: usize) -> String {
    match count {
        1 => "1 machine".to_owned(),
        n => format!("{n} machines"),
    }
}

fn machine_count(snapshot: &Snapshot, id: mesh_net::NetworkId) -> usize {
    snapshot.network.machines.iter().filter(|machine| machine.networks.contains(&id)).count()
}

fn machine_rows(snapshot: &Snapshot) -> Vec<String> {
    let machines = &snapshot.network.machines;
    if machines.is_empty() {
        return vec!["none".to_owned()];
    }
    let names: Vec<_> = machines.iter().map(machine_name).collect();
    let states: Vec<_> = machines.iter().map(|machine| machine_state(machine.state).to_owned()).collect();
    let name_width = names.iter().map(|name| width(name)).max().unwrap_or(0);
    let state_width = states.iter().map(|state| width(state)).max().unwrap_or(0);
    machines
        .iter()
        .zip(names)
        .zip(states)
        .map(|((machine, name), state)| {
            let models = machine.models.join(", ");
            if models.is_empty() {
                format!("{name:<name_width$}   {state}")
            } else {
                format!("{name:<name_width$}   {state:<state_width$}   {models}")
            }
        })
        .collect()
}

fn machine_name(machine: &Machine) -> String {
    match &machine.mark {
        Some(mark) => format!("{} ({mark})", machine.name),
        None => machine.name.clone(),
    }
}

fn machine_state(state: MachineState) -> &'static str {
    match state {
        MachineState::Ready => "ready",
        MachineState::Answering => "answering",
        MachineState::NoModel => "no model",
        MachineState::NotSharing => "not sharing",
        MachineState::Connecting => "connecting",
        MachineState::NoDirectLink => "no direct link",
        MachineState::NotResponding => "not responding",
        MachineState::Offline => "offline",
        MachineState::OlderVersion => "older version",
        MachineState::NewerVersion => "newer version",
    }
}

fn engine_rows(engines: &[EngineEntry]) -> Vec<String> {
    if engines.is_empty() {
        return vec!["none".to_owned()];
    }
    let address_width = engines.iter().map(|engine| width(&engine.address)).max().unwrap_or(0);
    let name_width = engines.iter().map(|engine| width(&engine.name)).max().unwrap_or(0);
    engines
        .iter()
        .map(|engine| {
            format!(
                "{:<address_width$}   {:<name_width$}   {}",
                engine.address,
                engine.name,
                engine_said(engine),
            )
        })
        .collect()
}

fn engine_said(engine: &EngineEntry) -> String {
    match &engine.running {
        EngineRunning::Running => {
            if engine.models.is_empty() {
                return "no model".to_owned();
            }
            engine
                .models
                .iter()
                .map(|(name, shown)| format!("{name} ({})", model_shown(*shown)))
                .collect::<Vec<_>>()
                .join(", ")
        }
        EngineRunning::NeedsKey { .. } => "needs a key".to_owned(),
        EngineRunning::NotRunning => "not running".to_owned(),
    }
}

fn model_shown(shown: ModelShown) -> &'static str {
    match shown {
        ModelShown::Loaded => "loaded",
        ModelShown::NotLoaded => "not loaded",
        ModelShown::OnlyForYou => "only for you",
        ModelShown::Embeddings => "embeddings",
    }
}

fn render(rows: &[(String, Vec<String>)]) -> String {
    rows.iter()
        .flat_map(|(label, values)| {
            let mut lines = Vec::new();
            let first = values.first().cloned().unwrap_or_else(|| "none".to_owned());
            lines.push(format!("{label:<LABEL_WIDTH$}   {first}").trim_end().to_owned());
            let indent = " ".repeat(LABEL_WIDTH + 3);
            for value in values.iter().skip(1) {
                lines.push(format!("{indent}{value}").trim_end().to_owned());
            }
            lines
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The number of characters that `format!` pads a string to.
fn width(text: &str) -> usize {
    text.chars().count()
}

