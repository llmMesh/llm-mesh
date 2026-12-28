//! What the Engines page shows: every text and dot in it. And what other pages say of the engines.

use std::collections::HashSet;

use super::Tone;
use crate::core::state::{
    EngineEntry, EngineError, EngineRunning, FoundEngine, MOST_ENGINES, ModelShown, NodeState,
    Snapshot,
};
use crate::engines::EngineId;
use crate::proxy::compared;
use crate::ui::theme::StatusKind;

/// Said instead of the lists while there is nothing in them.
pub const NONE_FOUND: &str = "No engine found. Start Ollama, LM Studio, llama.cpp or another \
                              server on this computer, or add its address.";
/// Said for that until the search has had its time.
pub const LOOKING: &str = "Looking…";
/// Under the engines in use.
pub const WHAT_NETWORKS_CAN: &str =
    "Your networks can use the models that are loaded. They never change what is loaded.";
/// What the dialog says of an engine's address and key.
pub const ADDRESS_EXAMPLE: &str = "localhost:8080";
pub const KEY_HINT: &str = "Only if the engine asks for one";
pub const UNENCRYPTED: &str =
    "What goes to another computer of your home network goes there unencrypted.";

/// At the field for a key.
pub const KEY_REFUSED: &str = "That key was not accepted";

const ONLY_FOR_YOU: &str = "This engine does not say which models are loaded, so they are not \
                            offered to your networks.";
const EMBEDDINGS: &str = "Embedding models are not offered to your networks.";

#[derive(Clone, Debug, PartialEq)]
pub struct EnginesPage {
    /// Those in use, in the order of the snapshot.
    pub engines: Vec<Engine>,
    /// Those that were found and are not used.
    pub found: Vec<Found>,
}

/// An engine in use, with its models.
#[derive(Clone, Debug, PartialEq)]
pub struct Engine {
    pub id: EngineId,
    pub name: String,
    pub address: String,
    pub dot: StatusKind,
    pub state: &'static str,
    pub state_tone: Tone,
    /// If it needs one: how many it has refused.
    pub needs_key: Option<u32>,
    pub models: Vec<Model>,
    /// Said where the models would be, if it runs and has none.
    pub without_models: Option<&'static str>,
    /// What *Remove* is called where the row cannot be seen.
    pub remove: String,
    /// What the field for its key and the button beside that are called there.
    pub key: String,
    pub save_key: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub name: String,
    pub state: &'static str,
    pub state_tone: Tone,
    /// Why it is not offered, if that is not plain.
    pub state_tooltip: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub name: String,
    pub address: String,
    /// How many it has.
    pub models: String,
    /// What *Use* is called where the row cannot be seen.
    pub use_it: String,
}

/// What the sidebar says of the engines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Status {
    pub dot: StatusKind,
    pub word: &'static str,
    /// At least one runs.
    pub has_engine: bool,
}

/// What is wrong with what was typed or used, by the field that it is about.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Refusal {
    pub address: Option<String>,
    pub key: Option<String>,
    /// About neither.
    pub form: Option<String>,
}

pub fn page(s: &Snapshot) -> EnginesPage {
    let has_node = !matches!(s.network.node, NodeState::Off | NodeState::Failed(_));
    let is_offering = s.network.sharing && !s.network.networks.is_empty() && has_node;
    EnginesPage {
        engines: s.engines.iter().map(|entry| engine(entry, is_offering)).collect(),
        found: s.found.iter().map(found).collect(),
    }
}

/// `is_offering`: this machine answers for a network, whose machines can ask it.
fn engine(entry: &EngineEntry, is_offering: bool) -> Engine {
    let EngineEntry { id, name, address, running, models } = entry;
    let (dot, state, state_tone, needs_key) = match running {
        EngineRunning::Running => (StatusKind::Ok, "Running", Tone::Normal, None),
        EngineRunning::NotRunning => (StatusKind::Away, "Not running", Tone::Muted, None),
        EngineRunning::NeedsKey { refused_keys } => {
            (StatusKind::Busy, "Needs a key", Tone::Normal, Some(*refused_keys))
        }
    };
    let is_known_empty = *running == EngineRunning::Running && models.is_empty();
    Engine {
        id: *id,
        name: name.clone(),
        address: address.clone(),
        dot,
        state,
        state_tone,
        needs_key,
        models: models.iter().map(|(name, shown)| model(name, *shown, is_offering)).collect(),
        without_models: is_known_empty.then_some("No model"),
        remove: format!("Remove {name} at {address}"),
        key: format!("Key for {name} at {address}"),
        save_key: format!("Save the key for {name} at {address}"),
    }
}

fn model(name: &str, shown: ModelShown, is_offering: bool) -> Model {
    let (state, state_tone, state_tooltip) = match shown {
        ModelShown::Loaded if is_offering => ("Loaded · offered to networks", Tone::Normal, None),
        ModelShown::Loaded => ("Loaded", Tone::Normal, None),
        ModelShown::NotLoaded => ("Not loaded", Tone::Muted, None),
        ModelShown::OnlyForYou => ("Only for you", Tone::Muted, Some(ONLY_FOR_YOU)),
        ModelShown::Embeddings => ("Embeddings", Tone::Muted, Some(EMBEDDINGS)),
    };
    Model { name: name.into(), state, state_tone, state_tooltip }
}

fn found(engine: &FoundEngine) -> Found {
    let FoundEngine { address, name, models } = engine;
    let models = match models {
        0 => "no model".into(),
        1 => "1 model".into(),
        more => format!("{more} models"),
    };
    let use_it = format!("Use {name} at {address}");
    Found { name: name.clone(), address: address.clone(), models, use_it }
}

pub fn refusal(error: EngineError) -> Refusal {
    let address = |said: &str| Refusal { address: Some(said.into()), ..Default::default() };
    match error {
        EngineError::NotAnAddress => address("That isn't an address"),
        EngineError::NotAtHome => address("Only engines on this computer or your home network"),
        EngineError::OwnAddress => address("That is this app's own address"),
        EngineError::AlreadyUsed => address("This engine is already in the list"),
        EngineError::TooMany => {
            let said = format!("You can use up to {MOST_ENGINES} engines");
            Refusal { form: Some(said), ..Default::default() }
        }
        EngineError::NotAKey => {
            Refusal { key: Some("That can't be a key".into()), ..Default::default() }
        }
    }
}

pub fn status(s: &Snapshot) -> Status {
    if count_running(s) > 0 {
        Status { dot: StatusKind::Ok, word: "Ready", has_engine: true }
    } else {
        Status { dot: StatusKind::Offline, word: "No engine", has_engine: false }
    }
}

/// How many engines run.
pub fn running(s: &Snapshot) -> String {
    count_running(s).to_string()
}

fn count_running(s: &Snapshot) -> usize {
    s.engines.iter().filter(|engine| engine.running == EngineRunning::Running).count()
}

/// How many models they have. One that two of them have is one.
pub fn models(s: &Snapshot) -> String {
    let names = s.engines.iter().flat_map(|engine| &engine.models).map(|(name, _)| compared(name));
    names.collect::<HashSet<_>>().len().to_string()
}

#[cfg(test)]
mod tests {
    use mesh_net::InviteCode;

    use super::*;
    use crate::core::state::{NetworkName, NodeProblem};

    const NEEDS_KEY: EngineRunning = EngineRunning::NeedsKey { refused_keys: 0 };

    fn engine(number: u32, running: EngineRunning, models: &[(&str, ModelShown)]) -> EngineEntry {
        EngineEntry {
            id: EngineId(number),
            name: "Ollama".into(),
            address: format!("127.0.0.1:{number}"),
            running,
            models: models.iter().map(|(name, shown)| (name.to_string(), *shown)).collect(),
        }
    }

    /// This machine is in a network and answers for it.
    fn using(engines: Vec<EngineEntry>) -> Snapshot {
        let mut s = Snapshot { engines, ..Snapshot::for_tests() };
        let id = InviteCode::generate().network_id();
        s.network.networks = vec![NetworkName { id, name: "Friends".into() }];
        s.network.chosen = Some(id);
        s.network.node = NodeState::Online;
        s
    }

    #[test]
    fn each_state_of_an_engine_has_its_word_and_dot() {
        use EngineRunning::*;
        for (running, word, dot, tone, needs_key) in [
            (Running, "Running", StatusKind::Ok, Tone::Normal, None),
            (NotRunning, "Not running", StatusKind::Away, Tone::Muted, None),
            (NEEDS_KEY, "Needs a key", StatusKind::Busy, Tone::Normal, Some(0)),
            (
                NeedsKey { refused_keys: 2 },
                "Needs a key",
                StatusKind::Busy,
                Tone::Normal,
                Some(2),
            ),
        ] {
            let shown = page(&using(vec![engine(4000, running, &[])])).engines.remove(0);
            assert_eq!((shown.state, shown.dot, shown.state_tone), (word, dot, tone));
            assert_eq!(shown.needs_key, needs_key, "{word}");
            assert_eq!((shown.name.as_str(), shown.address.as_str()), ("Ollama", "127.0.0.1:4000"));
            assert_eq!(shown.remove, "Remove Ollama at 127.0.0.1:4000");
            assert_eq!(shown.key, "Key for Ollama at 127.0.0.1:4000");
            assert_eq!(shown.save_key, "Save the key for Ollama at 127.0.0.1:4000");
            // Of the others nobody knows what they have.
            let nothing = (running == Running).then_some("No model");
            assert_eq!(shown.without_models, nothing, "{word}");
        }
        let with_one = engine(1, Running, &[("a", ModelShown::Loaded)]);
        assert_eq!(page(&using(vec![with_one])).engines[0].without_models, None);
    }

    #[test]
    fn each_state_of_a_model_has_its_words() {
        const ONLY_YOU: &str = "This engine does not say which models are loaded, so they are not \
                                offered to your networks.";
        const EMBEDDINGS: &str = "Embedding models are not offered to your networks.";
        for (shown, words, tone, tooltip) in [
            (ModelShown::Loaded, "Loaded · offered to networks", Tone::Normal, None),
            (ModelShown::NotLoaded, "Not loaded", Tone::Muted, None),
            (ModelShown::OnlyForYou, "Only for you", Tone::Muted, Some(ONLY_YOU)),
            (ModelShown::Embeddings, "Embeddings", Tone::Muted, Some(EMBEDDINGS)),
        ] {
            let s = using(vec![engine(1, EngineRunning::Running, &[("qwen3:8b", shown)])]);
            let expected = Model {
                name: "qwen3:8b".into(),
                state: words,
                state_tone: tone,
                state_tooltip: tooltip,
            };
            assert_eq!(page(&s).engines[0].models, [expected]);
        }
    }

    #[test]
    fn a_loaded_model_is_offered_only_if_this_machine_answers_for_a_network() {
        let word = |s: &Snapshot| page(s).engines[0].models[0].state;
        let models = [("m", ModelShown::Loaded)];
        let mut s = using(vec![engine(1, EngineRunning::Running, &models)]);
        assert_eq!(word(&s), "Loaded · offered to networks");
        s.network.sharing = false;
        assert_eq!(word(&s), "Loaded", "it does not answer");
        s.network.sharing = true;
        for node in [NodeState::Off, NodeState::Failed(NodeProblem::InUse)] {
            s.network.node = node;
            assert_eq!(word(&s), "Loaded", "nobody can ask it: {node:?}");
        }
        for node in [NodeState::Starting, NodeState::Looking, NodeState::NoInternet] {
            s.network.node = node;
            assert_eq!(word(&s), "Loaded · offered to networks", "{node:?}");
        }
        s.network.networks.clear();
        assert_eq!(word(&s), "Loaded", "it is in no network");
    }

    #[test]
    fn engines_and_models_stay_in_their_order() {
        let models = [("b", ModelShown::NotLoaded), ("a", ModelShown::Loaded)];
        let s = using(vec![
            engine(2, EngineRunning::Running, &models),
            engine(1, EngineRunning::NotRunning, &[]),
        ]);
        let engines = page(&s).engines;
        assert_eq!([engines[0].id, engines[1].id], [EngineId(2), EngineId(1)]);
        let names: Vec<_> = engines[0].models.iter().map(|model| model.name.as_str()).collect();
        assert_eq!(names, ["b", "a"]);
    }

    #[test]
    fn what_was_found_says_how_many_models_it_has() {
        for (models, text) in [(0, "no model"), (1, "1 model"), (3, "3 models")] {
            let (name, address) = ("LM Studio".to_string(), "127.0.0.1:1234".to_string());
            let found = FoundEngine { name: name.clone(), address: address.clone(), models };
            let s = Snapshot { found: vec![found], ..using(vec![]) };
            let use_it = "Use LM Studio at 127.0.0.1:1234".into();
            assert_eq!(page(&s).found, [Found { name, address, models: text.into(), use_it }]);
        }
    }

    #[test]
    fn what_is_wrong_is_said_at_the_field_it_is_about() {
        use EngineError::*;
        for (error, said) in [
            (NotAtHome, "Only engines on this computer or your home network"),
            (NotAnAddress, "That isn't an address"),
            (OwnAddress, "That is this app's own address"),
            (AlreadyUsed, "This engine is already in the list"),
        ] {
            let expected = Refusal { address: Some(said.into()), ..Default::default() };
            assert_eq!(refusal(error), expected);
        }
        let key = Some("That can't be a key".into());
        assert_eq!(refusal(NotAKey), Refusal { key, ..Default::default() });
        let form = Some("You can use up to 16 engines".into());
        assert_eq!(refusal(TooMany), Refusal { form, ..Default::default() });
    }

    #[test]
    fn the_app_is_ready_with_one_engine_that_runs() {
        use EngineRunning::*;
        let of = |engines: &[EngineRunning]| {
            let engines = (1..).zip(engines).map(|(number, running)| engine(number, *running, &[]));
            let s = using(engines.collect());
            (status(&s), running(&s))
        };
        let no = Status { dot: StatusKind::Offline, word: "No engine", has_engine: false };
        let ready = Status { dot: StatusKind::Ok, word: "Ready", has_engine: true };
        assert_eq!(of(&[]), (no, "0".into()));
        assert_eq!(of(&[NotRunning, NEEDS_KEY]), (no, "0".into()));
        assert_eq!(of(&[NotRunning, Running]), (ready, "1".into()));
        assert_eq!(of(&[Running, Running]), (ready, "2".into()));
    }

    #[test]
    fn a_model_that_two_engines_have_is_counted_once() {
        use ModelShown::*;
        let first = [("Qwen 2B", Loaded), ("a", NotLoaded), ("b", OnlyForYou)];
        let second = [("qwen 2b", NotLoaded), ("c", Embeddings)];
        let s = using(vec![
            engine(1, EngineRunning::Running, &first),
            engine(2, EngineRunning::Running, &second),
        ]);
        assert_eq!(models(&s), "4");
        assert_eq!(models(&using(vec![])), "0");
    }
}
