//! What the Network page shows: every text, dot and colour in it, and what of it can be used.

use std::collections::HashSet;

use mesh_net::NetworkId;

use super::{DASH, Tone};
use crate::core::state::{
    Invitation, JoinError, LinkShown, MOST_NETWORKS, Machine, MachineState, ModelShown,
    NetworkName, NetworkView, NodeProblem, NodeState, Snapshot,
};
use crate::network::invitation::network_name;
use crate::proxy::compared;
use crate::ui::theme::StatusKind;

const IN_USE: &str = "Another copy of this app is using your networks";
const IDENTITY: &str =
    "This machine's identity can't be used. Check identity.key in the settings folder.";
/// Machines may say any number of themselves. The column has room for this one.
const MOST_SHOWN: u32 = 999;
/// The names in a tooltip come from other machines too, and it is not to cover the page.
const TOOLTIP_NAMES: usize = 12;
const TOOLTIP_NAME_LENGTH: usize = 60;
const NO_DIRECT_LINK: &str = "Your routers don't let these two machines connect.";
const OLDER_VERSION: &str =
    "This friend's app is too old to connect with yours. Ask them to update it.";
const NEWER_VERSION: &str =
    "This friend's app is too new to connect with yours. Update your app.";

/// What whoever gives or takes a code should know, on both sides of it.
pub const WHO_CAN: &str = "Anyone with this code can use the models of every machine in this \
                           network, and any machine that answers can read the question.";
pub const TO_REMOVE: &str = "To remove someone, create a new network.";
/// Of the part of an invitation that says where this machine is.
pub const ITS_ADDRESS: &str = "It also holds this computer's internet address, so that the first \
                               meeting is quicker. Send it only to people you trust.";
pub const TO_COME_BACK: &str = "You need the code to come back.";

/// What is wrong in the dialog that creates or joins a network, by where it is said.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Refusal {
    /// Under the field with the name.
    pub name: Option<String>,
    /// Under the field with the invitation.
    pub invitation: Option<String>,
    /// Under the fields, for it is about neither.
    pub form: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum NetworkPage {
    /// This machine is in no network.
    Alone,
    Joined(Joined),
}

/// The page about the network that is chosen.
#[derive(Clone, Debug, PartialEq)]
pub struct Joined {
    pub id: NetworkId,
    pub title: String,
    /// All networks, in the order of the list. With one there is nothing to choose.
    pub networks: Vec<Choice>,
    /// Why networks cannot be created, joined, chosen or left, if they cannot.
    pub locked: Option<&'static str>,
    pub tiles: [Tile; 3],
    /// Whether this machine answers for its networks.
    pub sharing: bool,
    /// This machine's, then those of the others by name.
    pub rows: Vec<Row>,
    /// Goes under the table.
    pub hint: Option<Hint>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub id: NetworkId,
    pub name: String,
    pub is_chosen: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    pub label: &'static str,
    pub value: String,
}

/// What each cell of a machine's row says.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The same for as long as the machine is there, wherever its row is.
    pub id: String,
    pub name: String,
    /// The end of the name that is never cut off: without it another machine has the same.
    pub mark: Option<String>,
    pub dot: StatusKind,
    /// The first of its models, by name.
    pub model: String,
    /// How many more there are, if there are any.
    pub more: Option<String>,
    /// They all, one on each line, or as many as there is room for. `None` if there are none.
    pub model_tooltip: Option<String>,
    pub state: String,
    pub state_tone: Tone,
    pub state_tooltip: Option<&'static str>,
    pub queue: String,
    pub speed: String,
    pub link: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hint {
    pub text: &'static str,
    /// `None` where nothing is wrong.
    pub dot: Option<StatusKind>,
    pub tone: Tone,
    /// *Retry* starts the node again.
    pub can_retry: bool,
}

/// Why networks cannot be created, joined, chosen or left, if they cannot.
pub fn locked(network: &NetworkView) -> Option<&'static str> {
    (network.node == NodeState::Failed(NodeProblem::InUse)).then_some(IN_USE)
}

pub fn is_joined(network: &NetworkView, id: NetworkId) -> bool {
    network.networks.iter().any(|one| one.id == id)
}

/// The invitation that is open, to a network that this machine is still in.
pub fn invitation(network: &NetworkView) -> Option<&Invitation> {
    network.invitation.as_ref().filter(|open| is_joined(network, open.id))
}

pub fn refusal(error: &JoinError) -> Refusal {
    match error {
        JoinError::Name(reason) => {
            Refusal { name: Some((*reason).into()), ..Default::default() }
        }
        JoinError::Code(reason) => {
            Refusal { invitation: Some(reason.clone()), ..Default::default() }
        }
        JoinError::TooMany => {
            let reason = format!(
                "This machine is in {MOST_NETWORKS} networks, the most it can be in. Leave one \
                 first."
            );
            Refusal { form: Some(reason), ..Default::default() }
        }
        JoinError::InUse => Refusal { form: Some(IN_USE.into()), ..Default::default() },
    }
}

/// What to say of a network's name that is not there. What else can be wrong with one, the core
/// finds.
pub fn missing_name(typed: &str) -> Option<&'static str> {
    if typed.trim().is_empty() { network_name(typed).err() } else { None }
}

pub fn invite_title(name: &str) -> String {
    format!("Invite to {name}")
}

/// The question that comes before a network is left.
pub fn leave_title(network: &NetworkView, id: NetworkId) -> String {
    match network.networks.iter().find(|one| one.id == id) {
        Some(one) => format!("Leave the network {}?", one.name),
        None => "Leave this network?".into(),
    }
}

pub fn page(s: &Snapshot) -> NetworkPage {
    let network = &s.network;
    let chosen = network.networks.iter().find(|one| Some(one.id) == network.chosen);
    // The core always has one chosen where there are any.
    let Some(chosen) = chosen.or(network.networks.first()) else { return NetworkPage::Alone };
    let others = network.machines.iter().filter(|machine| machine.networks.contains(&chosen.id));
    let others: Vec<_> = others.collect();
    let choice = |one: &NetworkName| Choice {
        id: one.id,
        name: one.name.clone(),
        is_chosen: one.id == chosen.id,
    };
    NetworkPage::Joined(Joined {
        id: chosen.id,
        title: chosen.name.clone(),
        networks: network.networks.iter().map(choice).collect(),
        locked: locked(network),
        tiles: tiles(s, &others),
        sharing: network.sharing,
        rows: [your_row(s)].into_iter().chain(others.iter().copied().map(row)).collect(),
        hint: hint(network.node, !others.is_empty()),
    })
}

fn tiles(s: &Snapshot, others: &[&Machine]) -> [Tile; 3] {
    let online = others.iter().filter(|other| dot(other.state) != StatusKind::Away).count();
    let own_models = own_models(s);
    let theirs = others.iter().filter(|other| can_answer(other.state));
    let models = theirs.flat_map(|other| &other.models).chain(&own_models);
    // As the endpoint compares them.
    let models: HashSet<_> = models.map(|model| compared(model)).collect();
    let own = [s.activity.engine_running, s.activity.engine_waiting];
    let requests = others.iter().flat_map(|other| [other.running, other.waiting]).chain(own);
    let requests: u64 = requests.map(u64::from).sum();
    [
        Tile { label: "Machines online", value: (online + 1).to_string() },
        Tile { label: "Models served", value: models.len().to_string() },
        Tile { label: "Requests now", value: requests.to_string() },
    ]
}

/// The models that are loaded here, by name. One that two engines have is there once.
fn own_models(s: &Snapshot) -> Vec<String> {
    let models = s.engines.iter().flat_map(|engine| &engine.models);
    let loaded = models.filter(|(_, shown)| *shown == ModelShown::Loaded).map(|(name, _)| name);
    let mut known = HashSet::new();
    let mut names: Vec<_> = loaded.filter(|name| known.insert(compared(name))).cloned().collect();
    names.sort_by_cached_key(|name| name.to_lowercase());
    names
}

/// Says what this machine could answer with, also while it does not answer for others: the switch
/// that says so is right below it.
fn your_row(s: &Snapshot) -> Row {
    let activity = &s.activity;
    let models = own_models(s);
    let state = if models.is_empty() {
        MachineState::NoModel
    } else if activity.engine_running > 0 {
        MachineState::Answering
    } else {
        MachineState::Ready
    };
    let (queue, speed) =
        figures(can_answer(state), activity.engine_waiting, activity.average_tokens_per_sec);
    let (model, more, model_tooltip) = models_shown(&models);
    Row {
        id: "you".into(),
        name: "You".into(),
        mark: None,
        dot: dot(state),
        model,
        more,
        model_tooltip,
        state: word(state).into(),
        state_tone: tone(state),
        state_tooltip: None,
        queue,
        speed,
        link: DASH.into(),
    }
}

fn row(machine: &Machine) -> Row {
    let state = machine.state;
    let (queue, speed) = figures(can_answer(state), machine.waiting, machine.tokens_per_sec);
    let (model, more, model_tooltip) = models_shown(&machine.models);
    Row {
        id: machine.peer.to_base58(),
        name: machine.name.clone(),
        mark: machine.mark.clone(),
        dot: dot(state),
        model,
        more,
        model_tooltip,
        state: word(state).into(),
        state_tone: tone(state),
        state_tooltip: match state {
            MachineState::NoDirectLink => Some(NO_DIRECT_LINK),
            MachineState::OlderVersion => Some(OLDER_VERSION),
            MachineState::NewerVersion => Some(NEWER_VERSION),
            _ => None,
        },
        queue,
        speed,
        link: link(machine.link),
    }
}

/// The first model, how many more there are, and the tooltip with them all.
fn models_shown(models: &[String]) -> (String, Option<String>, Option<String>) {
    let Some(first) = models.first() else { return (DASH.into(), None, None) };
    let more = (models.len() > 1).then(|| format!("+{}", models.len() - 1));
    let mut lines: Vec<_> = models.iter().take(TOOLTIP_NAMES).map(|name| shortened(name)).collect();
    if models.len() > TOOLTIP_NAMES {
        lines.push(format!("and {} more", models.len() - TOOLTIP_NAMES));
    }
    (first.clone(), more, Some(lines.join("\n")))
}

fn shortened(name: &str) -> String {
    match name.char_indices().nth(TOOLTIP_NAME_LENGTH) {
        Some((end, _)) => format!("{}…", &name[..end]),
        None => name.into(),
    }
}

/// Whether a request to a machine in this state would be answered, now or in its turn.
fn can_answer(state: MachineState) -> bool {
    matches!(state, MachineState::Ready | MachineState::Answering)
}

fn word(state: MachineState) -> &'static str {
    match state {
        MachineState::Ready => "Ready",
        MachineState::Answering => "Answering",
        MachineState::NoModel => "No model",
        MachineState::NotSharing => "Not sharing",
        MachineState::Connecting => "Connecting",
        MachineState::NoDirectLink => "No direct link",
        MachineState::NotResponding => "Not responding",
        MachineState::Offline => "Offline",
        MachineState::OlderVersion => "Older version",
        MachineState::NewerVersion => "Newer version",
    }
}

/// Green for those that can answer and for no others. A ring for those that are not online.
fn dot(state: MachineState) -> StatusKind {
    match state {
        MachineState::Ready | MachineState::Answering => StatusKind::Ok,
        MachineState::Connecting => StatusKind::Busy,
        MachineState::NoModel | MachineState::NotSharing => StatusKind::Offline,
        MachineState::NoDirectLink
        | MachineState::NotResponding
        | MachineState::Offline
        | MachineState::OlderVersion
        | MachineState::NewerVersion => StatusKind::Away,
    }
}

fn tone(state: MachineState) -> Tone {
    match dot(state) {
        StatusKind::Offline | StatusKind::Away => Tone::Muted,
        StatusKind::Ok | StatusKind::Busy | StatusKind::Danger => Tone::Normal,
    }
}

/// Queue and speed: dashes for a machine that cannot answer.
fn figures(can_answer: bool, waiting: u32, tokens_per_sec: Option<f32>) -> (String, String) {
    if !can_answer {
        return (DASH.into(), DASH.into());
    }
    let queue = if waiting > MOST_SHOWN { more() } else { waiting.to_string() };
    (queue, speed(tokens_per_sec))
}

fn more() -> String {
    format!("{MOST_SHOWN}+")
}

/// Tokens per second, with as many digits as are of use.
fn speed(tokens_per_sec: Option<f32>) -> String {
    match tokens_per_sec {
        // What would be rounded to a number beyond.
        Some(speed) if speed.round() > MOST_SHOWN as f32 => more(),
        // What would be rounded up to "10.0" is 10 too.
        Some(speed) if speed >= 9.95 => format!("{speed:.0}"),
        Some(speed) => format!("{speed:.1}"),
        None => DASH.into(),
    }
}

fn link(link: LinkShown) -> String {
    let (lan, rtt_ms) = match link {
        LinkShown::Nothing => return DASH.into(),
        LinkShown::Relayed => return "Relayed".into(),
        LinkShown::Direct { lan, rtt_ms } => (lan, rtt_ms),
    };
    let kind = if lan { "Local" } else { "Direct" };
    match rtt_ms {
        None => kind.into(),
        Some(0) => format!("{kind} · <1 ms"),
        Some(ms) => format!("{kind} · {ms} ms"),
    }
}

/// What is wrong is said always, and that nobody is there only while nobody was seen.
fn hint(node: NodeState, has_others: bool) -> Option<Hint> {
    let plain = |text| Hint { text, dot: None, tone: Tone::Muted, can_retry: false };
    match node {
        NodeState::Failed(problem) => Some(Hint {
            text: match problem {
                NodeProblem::InUse => IN_USE,
                NodeProblem::Identity => IDENTITY,
                NodeProblem::Start => "The connection to your networks couldn't be started",
                NodeProblem::Ended => "The connection to your networks has ended",
            },
            dot: Some(StatusKind::Danger),
            tone: Tone::Danger,
            can_retry: true,
        }),
        NodeState::NoInternet => Some(Hint {
            dot: Some(StatusKind::Busy),
            tone: Tone::Normal,
            ..plain("No internet connection")
        }),
        _ if has_others => None,
        NodeState::Starting | NodeState::Looking => {
            Some(plain("Looking for others. This can take up to a minute."))
        }
        NodeState::Online => Some(plain("Nobody else is here yet. Send the code to a friend.")),
        NodeState::Off => None,
    }
}

#[cfg(test)]
mod tests {
    use mesh_net::{InviteCode, PeerId};

    use super::*;
    use crate::core::state::{Activity, EngineEntry, EngineRunning, NetworkView};
    use crate::engines::EngineId;

    fn network() -> NetworkId {
        InviteCode::generate().network_id()
    }

    fn peer(number: u8) -> PeerId {
        PeerId::from_bytes(&[0, 2, 1, number]).unwrap()
    }

    /// A machine in this network that has nothing to say.
    fn machine(id: NetworkId, number: u8, name: &str, state: MachineState) -> Machine {
        Machine {
            peer: peer(number),
            name: name.into(),
            mark: None,
            networks: vec![id],
            state,
            models: vec![],
            running: 0,
            waiting: 0,
            tokens_per_sec: None,
            link: LinkShown::Nothing,
        }
    }

    /// The network `Friends`, with these machines in it.
    fn friends(id: NetworkId, engines: Vec<EngineEntry>, machines: Vec<Machine>) -> Snapshot {
        let network = NetworkView {
            networks: vec![NetworkName { id, name: "Friends".into() }],
            chosen: Some(id),
            node: NodeState::Online,
            sharing: true,
            machines,
            ..Default::default()
        };
        Snapshot { network, engines, ..Snapshot::for_tests() }
    }

    fn engine(number: u32, models: &[(&str, ModelShown)]) -> EngineEntry {
        EngineEntry {
            id: EngineId(number),
            name: "Ollama".into(),
            address: format!("127.0.0.1:{number}"),
            running: EngineRunning::Running,
            models: models.iter().map(|(name, shown)| (name.to_string(), *shown)).collect(),
        }
    }

    /// An engine that has this model loaded.
    fn ready(model: &str) -> Vec<EngineEntry> {
        vec![engine(1, &[(model, ModelShown::Loaded)])]
    }

    /// What an engine can have that is not offered.
    const NOT_OFFERED: [(&str, ModelShown); 3] = [
        ("x", ModelShown::NotLoaded),
        ("y", ModelShown::OnlyForYou),
        ("z", ModelShown::Embeddings),
    ];

    /// The one that the design draws.
    fn example(id: NetworkId) -> Snapshot {
        let anna = Machine {
            models: vec!["Qwen 9B".into()],
            running: 1,
            waiting: 2,
            tokens_per_sec: Some(18.4),
            link: LinkShown::Direct { lan: false, rtt_ms: Some(24) },
            ..machine(id, 1, "Anna", MachineState::Answering)
        };
        let marc = Machine {
            link: LinkShown::Direct { lan: true, rtt_ms: Some(3) },
            ..machine(id, 2, "Marc", MachineState::NoModel)
        };
        let lea = machine(id, 3, "Léa", MachineState::NoDirectLink);
        let activity = Activity {
            engine_running: 0,
            engine_waiting: 0,
            average_tokens_per_sec: Some(41.2),
            ..Default::default()
        };
        let snapshot = friends(id, ready("Qwen 2B"), vec![anna, lea, marc]);
        Snapshot { activity, ..snapshot }
    }

    #[track_caller]
    fn joined(s: &Snapshot) -> Joined {
        match page(s) {
            NetworkPage::Joined(joined) => joined,
            NetworkPage::Alone => panic!("it is in a network"),
        }
    }

    fn tiles(s: &Snapshot) -> [String; 3] {
        joined(s).tiles.map(|tile| tile.value)
    }

    fn cells(row: &Row) -> [&str; 6] {
        [&row.name, &row.model, &row.state, &row.queue, &row.speed, &row.link]
    }

    /// The row of the only other machine there is.
    fn other(s: &Snapshot) -> Row {
        let mut rows = joined(s).rows;
        assert_eq!(rows.len(), 2);
        rows.remove(1)
    }

    /// This machine's row.
    fn you(s: &Snapshot) -> Row {
        joined(s).rows.remove(0)
    }

    #[test]
    fn without_a_network_this_machine_is_alone() {
        for node in [NodeState::Off, NodeState::Failed(NodeProblem::InUse)] {
            let mut s = Snapshot::for_tests();
            s.network.node = node;
            assert_eq!(page(&s), NetworkPage::Alone);
        }
    }

    #[test]
    fn the_example_of_the_design() {
        let s = example(network());
        let page = joined(&s);
        assert_eq!(page.title, "Friends");
        let labels = page.tiles.each_ref().map(|tile| tile.label);
        assert_eq!(labels, ["Machines online", "Models served", "Requests now"]);
        assert_eq!(tiles(&s), ["3", "2", "3"]);
        // The core has the others in order: by name, whatever the case.
        assert_eq!(page.rows.iter().map(cells).collect::<Vec<_>>(), [
            ["You", "Qwen 2B", "Ready", "0", "41", "—"],
            ["Anna", "Qwen 9B", "Answering", "2", "18", "Direct · 24 ms"],
            ["Léa", "—", "No direct link", "—", "—", "—"],
            ["Marc", "—", "No model", "—", "—", "Local · 3 ms"],
        ]);
        assert_eq!((page.hint, page.locked, page.sharing), (None, None, true));
    }

    #[test]
    fn a_row_shows_the_first_model_and_how_many_more() {
        let id = network();
        let shown = |models: &[&str]| {
            let models = models.iter().map(|model| model.to_string()).collect();
            let anna = machine(id, 1, "Anna", MachineState::Ready);
            let anna = Machine { models, running: 5, waiting: 4, ..anna };
            let row = other(&friends(id, vec![], vec![anna]));
            assert_eq!(row.queue, "4", "it is the machine's, not a model's");
            (row.model, row.more, row.model_tooltip)
        };
        let text = |text: &str| Some(text.to_string());
        assert_eq!(shown(&["a", "b", "c"]), ("a".into(), text("+2"), text("a\nb\nc")));
        assert_eq!(shown(&["a", "b"]), ("a".into(), text("+1"), text("a\nb")));
        assert_eq!(shown(&["a"]), ("a".into(), None, text("a")));
        let without = machine(id, 1, "Anna", MachineState::NoModel);
        let s = friends(id, ready("m"), vec![without]);
        let row = other(&s);
        assert_eq!((row.model.as_str(), row.more, row.model_tooltip), (DASH, None, None));
        let row = you(&s);
        assert_eq!((row.model.as_str(), row.more, row.model_tooltip), ("m", None, text("m")));
    }

    #[test]
    fn what_is_wrong_is_said_where_it_can_be_mended() {
        let said = |error| {
            let Refusal { name, invitation, form } = refusal(&error);
            [name, invitation, form].map(Option::unwrap_or_default)
        };
        assert_eq!(said(JoinError::Name("Too long")), ["Too long", "", ""]);
        assert_eq!(said(JoinError::Code("Too short".into())), ["", "Too short", ""]);
        let many = "This machine is in 8 networks, the most it can be in. Leave one first.";
        assert_eq!(said(JoinError::TooMany), ["", "", many]);
    }

    #[test]
    fn only_a_missing_name_is_found_here() {
        for blank in ["", " \t"] {
            assert_eq!(missing_name(blank), Some("There is no name"));
        }
        for name in ["Friends".to_string(), "x".repeat(41)] {
            assert_eq!(missing_name(&name), None);
        }
    }

    #[test]
    fn an_invitation_to_a_network_that_was_left_is_not_open() {
        let id = network();
        let mut s = friends(id, vec![], vec![]).network;
        assert_eq!(leave_title(&s, id), "Leave the network Friends?");
        s.invitation = Some(Invitation {
            id,
            name: "Friends".into(),
            text: "text".into(),
            code: "code".into(),
            way: Some("way".into()),
        });
        assert_eq!(invitation(&s), s.invitation.as_ref());
        s.networks.clear();
        assert_eq!(invitation(&s), None);
    }

    #[test]
    fn what_this_machine_has_waiting_counts() {
        let mut s = example(network());
        s.activity.engine_running = 1;
        s.activity.engine_waiting = 4;
        assert_eq!(tiles(&s)[2], "8");
        assert_eq!(cells(&you(&s))[2..4], ["Answering", "4"]);
    }

    #[test]
    fn each_state_of_a_machine_has_its_word_and_dot() {
        use MachineState::*;
        let id = network();
        for (state, word, dot, online) in [
            (Ready, "Ready", StatusKind::Ok, true),
            (Answering, "Answering", StatusKind::Ok, true),
            (NoModel, "No model", StatusKind::Offline, true),
            (NotSharing, "Not sharing", StatusKind::Offline, true),
            (Connecting, "Connecting", StatusKind::Busy, true),
            (NoDirectLink, "No direct link", StatusKind::Away, false),
            (NotResponding, "Not responding", StatusKind::Away, false),
            (Offline, "Offline", StatusKind::Away, false),
            (OlderVersion, "Older version", StatusKind::Away, false),
            (NewerVersion, "Newer version", StatusKind::Away, false),
        ] {
            let s = friends(id, vec![], vec![machine(id, 1, "Anna", state)]);
            let row = other(&s);
            assert_eq!((row.state.as_str(), row.dot), (word, dot));
            let tooltip = match state {
                NoDirectLink => Some("Your routers don't let these two machines connect."),
                OlderVersion => {
                    Some("This friend's app is too old to connect with yours. Ask them to update it.")
                }
                NewerVersion => {
                    Some("This friend's app is too new to connect with yours. Update your app.")
                }
                _ => None,
            };
            assert_eq!(row.state_tooltip, tooltip, "{state:?}");
            let tone = if matches!(dot, StatusKind::Offline | StatusKind::Away) {
                Tone::Muted
            } else {
                Tone::Normal
            };
            assert_eq!(row.state_tone, tone, "{state:?}");
            assert_eq!(tiles(&s)[0], if online { "2" } else { "1" }, "{state:?}");
            // Only the first two can answer or are online.
            let has_figures = matches!(state, Ready | Answering);
            assert_eq!(row.dot == StatusKind::Away, !online, "{state:?}");
            assert_eq!(row.queue, if has_figures { "0" } else { "—" }, "{state:?}");
        }
    }

    #[test]
    fn your_row_has_what_is_loaded_here() {
        use ModelShown::Loaded;
        let id = network();
        let shown = |engines, is_busy| {
            let mut s = friends(id, engines, vec![]);
            s.activity.average_tokens_per_sec = Some(5.0);
            s.activity.engine_running = u32::from(is_busy);
            let row = you(&s);
            let more = row.more.clone().unwrap_or_default();
            assert_eq!(row.dot == StatusKind::Ok, row.queue != DASH, "{row:?}");
            [row.model, more, row.state, row.queue, row.speed]
        };
        let nothing = [DASH, "", "No model", DASH, DASH];
        assert_eq!(shown(vec![], false), nothing);
        assert_eq!(shown(vec![engine(1, &NOT_OFFERED)], false), nothing);
        assert_eq!(shown(ready("m"), false), ["m", "", "Ready", "0", "5.0"]);
        assert_eq!(shown(ready("m"), true), ["m", "", "Answering", "0", "5.0"]);
        // By name, and once if two have it.
        let two = || {
            let first = [("Qwen", Loaded), NOT_OFFERED[0], ("llama", Loaded)];
            vec![engine(1, &first), engine(2, &[("QWEN", Loaded), ("Gemma", Loaded)])]
        };
        assert_eq!(shown(two(), false), ["Gemma", "+2", "Ready", "0", "5.0"]);
        let tooltip = you(&friends(id, two(), vec![])).model_tooltip;
        assert_eq!(tooltip.as_deref(), Some("Gemma\nllama\nQwen"));
        // The switch below the row says that it does not answer for others.
        let mut s = friends(id, ready("m"), vec![]);
        s.network.sharing = false;
        assert_eq!(you(&s).state, "Ready");
    }

    /// The names come from other machines, which can have many long ones.
    #[test]
    fn a_tooltip_does_not_cover_the_page() {
        let id = network();
        let tooltip = |models: Vec<String>| {
            let anna = Machine { models, ..machine(id, 1, "Anna", MachineState::Ready) };
            other(&friends(id, vec![], vec![anna])).model_tooltip.unwrap()
        };
        let names = |count: usize| (1..=count).map(|n| format!("m{n}")).collect::<Vec<_>>();
        assert_eq!(tooltip(names(12)), names(12).join("\n"));
        assert_eq!(tooltip(names(13)), format!("{}\nand 1 more", names(12).join("\n")));
        assert_eq!(tooltip(names(32)), format!("{}\nand 20 more", names(12).join("\n")));
        assert_eq!(tooltip(vec!["é".repeat(60)]), "é".repeat(60));
        assert_eq!(tooltip(vec!["é".repeat(61)]), format!("{}…", "é".repeat(60)));
    }

    #[test]
    fn a_link_reads_how_and_how_far() {
        let id = network();
        let direct = |lan, rtt_ms| LinkShown::Direct { lan, rtt_ms };
        for (link, text) in [
            (direct(false, Some(24)), "Direct · 24 ms"),
            (direct(true, Some(3)), "Local · 3 ms"),
            (direct(true, Some(0)), "Local · <1 ms"),
            (direct(false, None), "Direct"),
            (direct(true, None), "Local"),
            (LinkShown::Relayed, "Relayed"),
            (LinkShown::Nothing, "—"),
        ] {
            let machine = Machine { link, ..machine(id, 1, "Anna", MachineState::Ready) };
            assert_eq!(other(&friends(id, vec![], vec![machine])).link, text);
        }
    }

    #[test]
    fn a_speed_is_whole_from_ten_on() {
        let id = network();
        for (speed, text) in [
            (Some(41.2), "41"),
            (Some(10.0), "10"),
            (Some(9.96), "10"), // never "10.0"
            (Some(9.94), "9.9"),
            (Some(4.52), "4.5"),
            (Some(0.0), "0.0"),
            (None, "—"),
        ] {
            let machine =
                Machine { tokens_per_sec: speed, ..machine(id, 1, "Anna", MachineState::Ready) };
            let s = friends(id, vec![], vec![machine]);
            assert_eq!(other(&s).speed, text, "{speed:?}");
        }
    }

    /// Whatever another machine says of itself has to fit its column.
    #[test]
    fn figures_beyond_all_measure_are_cut_short() {
        let id = network();
        for (waiting, speed, texts) in [
            (999, 999.4, ["999", "999"]),
            (1000, 999.5, ["999+", "999+"]),
            (u32::MAX, f32::MAX, ["999+", "999+"]),
        ] {
            let machine = Machine {
                waiting,
                tokens_per_sec: Some(speed),
                ..machine(id, 1, "Anna", MachineState::Ready)
            };
            let mut s = friends(id, ready("m"), vec![machine]);
            s.activity.engine_waiting = waiting;
            s.activity.average_tokens_per_sec = Some(speed);
            for row in [you(&s), other(&s)] {
                assert_eq!([row.queue, row.speed], texts, "{}", row.name);
            }
        }
    }

    #[test]
    fn a_model_is_counted_once_and_only_where_it_can_answer() {
        let id = network();
        let has = |number, models: &[&str], state| Machine {
            models: models.iter().map(|model| model.to_string()).collect(),
            ..machine(id, number, &format!("m{number}"), state)
        };
        use MachineState::{Answering, NotResponding, Ready};
        let machines = vec![
            has(1, &["QWEN 2b"], Ready),
            has(2, &["Qwen 2B", "Qwen 9B"], Answering),
            has(3, &["qwen 9b", "Mistral"], Ready),
            has(4, &["Llama"], NotResponding),
        ];
        let served = |engines| tiles(&friends(id, engines, machines.clone()))[1].clone();
        assert_eq!(served(ready("Qwen 2B")), "3");
        // As the endpoint compares names: from `Qwen 2B .gguf`.
        assert_eq!(served(ready("Qwen 2B ")), "3");
        assert_eq!(served(ready("Phi")), "4");
        assert_eq!(served(vec![engine(1, &NOT_OFFERED)]), "3");
        assert_eq!(served(vec![]), "3");
    }

    /// Whoever has the code can run many machines that say as much as they may. The page is made
    /// anew each time it is drawn, so comparing each name with every other would stop the window.
    #[test]
    fn thousands_of_long_names_are_counted() {
        let id = network();
        let long = "É".repeat(250);
        // Every name is there twice, in another letter case: at one machine and at the next.
        let named = |of_machine: usize, model: usize| {
            let name = format!("{long}{:03}{model:02}", of_machine / 2);
            if of_machine % 2 == 0 { name } else { name.to_lowercase() }
        };
        let machines = (0..100).map(|number| Machine {
            models: (0..32).map(|model| named(number, model)).collect(),
            ..machine(id, number as u8, &format!("m{number}"), MachineState::Ready)
        });
        let s = friends(id, ready(&named(1, 0)), machines.collect());
        assert_eq!(tiles(&s)[1], "1600");
    }

    #[test]
    fn machines_of_another_network_are_not_there() {
        let (id, other_id) = (network(), network());
        let elsewhere = Machine {
            networks: vec![other_id],
            models: vec!["Llama".into()],
            running: 1,
            waiting: 1,
            ..machine(id, 9, "Zoe", MachineState::Answering)
        };
        let both = Machine {
            networks: vec![other_id, id],
            ..machine(id, 8, "Yan", MachineState::NoModel)
        };
        let mut s = friends(id, ready("Qwen 2B"), vec![both, elsewhere]);
        s.network.networks.insert(0, NetworkName { id: other_id, name: "Work".into() });
        let names = |s: &Snapshot| {
            joined(s).rows.into_iter().map(|row| row.name).collect::<Vec<_>>()
        };
        assert_eq!(names(&s), ["You", "Yan"]);
        assert_eq!(tiles(&s), ["2", "1", "0"]);
        let choices = joined(&s).networks;
        let choices: Vec<_> =
            choices.iter().map(|one| (one.id, one.name.as_str(), one.is_chosen)).collect();
        assert_eq!(choices, [(other_id, "Work", false), (id, "Friends", true)]);

        s.network.chosen = Some(other_id);
        assert_eq!(joined(&s).title, "Work");
        assert_eq!(names(&s), ["You", "Yan", "Zoe"]);
        assert_eq!(tiles(&s), ["3", "2", "2"]);
    }

    #[test]
    fn a_row_is_known_by_its_machine() {
        let id = network();
        let named = |number, name| machine(id, number, name, MachineState::Ready);
        let ids = |machines| {
            let rows = joined(&friends(id, vec![], machines)).rows;
            rows.into_iter().map(|row| row.id).collect::<Vec<_>>()
        };
        let before = ids(vec![named(1, "Anna"), named(2, "Bea")]);
        let after = ids(vec![named(2, "Aaron"), named(1, "Anna")]);
        assert_eq!([&after[0], &after[1], &after[2]], [&before[0], &before[2], &before[1]]);
        assert_ne!(before[1], before[2]);
    }

    #[test]
    fn an_empty_network_says_what_is_going_on() {
        const LOOKING: &str = "Looking for others. This can take up to a minute.";
        let id = network();
        let hint = |node, machines| {
            let mut s = friends(id, vec![], machines);
            s.network.node = node;
            joined(&s).hint
        };
        let seen = || vec![machine(id, 1, "Anna", MachineState::Offline)];
        for (node, text) in [
            (NodeState::Online, "Nobody else is here yet. Send the code to a friend."),
            (NodeState::Looking, LOOKING),
            (NodeState::Starting, LOOKING),
        ] {
            let said = hint(node, vec![]).unwrap();
            assert_eq!((said.text, said.can_retry), (text, false), "{node:?}");
            assert_eq!(hint(node, seen()), None, "{node:?} with somebody there");
        }
        // One that is in another network only has not been seen in this one.
        let elsewhere =
            Machine { networks: vec![network()], ..machine(id, 1, "Zoe", MachineState::Ready) };
        assert!(hint(NodeState::Online, vec![elsewhere]).is_some());
    }

    #[test]
    fn what_is_wrong_is_said_whoever_is_there() {
        let id = network();
        for (node, text, can_retry) in [
            (NodeState::NoInternet, "No internet connection", false),
            (
                NodeState::Failed(NodeProblem::InUse),
                "Another copy of this app is using your networks",
                true,
            ),
            (
                NodeState::Failed(NodeProblem::Identity),
                "This machine's identity can't be used. Check identity.key in the settings folder.",
                true,
            ),
            (
                NodeState::Failed(NodeProblem::Start),
                "The connection to your networks couldn't be started",
                true,
            ),
            (
                NodeState::Failed(NodeProblem::Ended),
                "The connection to your networks has ended",
                true,
            ),
        ] {
            for machines in [vec![], vec![machine(id, 1, "Anna", MachineState::Offline)]] {
                let mut s = friends(id, vec![], machines);
                s.network.node = node;
                let page = joined(&s);
                let hint = page.hint.unwrap();
                assert_eq!((hint.text, hint.can_retry), (text, can_retry), "{node:?}");
                assert!(hint.dot.is_some(), "{node:?}");
                // Only there would the core do nothing.
                let is_locked = node == NodeState::Failed(NodeProblem::InUse);
                assert_eq!(page.locked, is_locked.then_some(text), "{node:?}");
            }
        }
    }
}
