//! Who answers a request: an engine of this machine, or, if it is this machine's own, a member that
//! has the model. This is the one place that picks; it knows nothing of streams, clocks or counts.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::time::Duration;

use mesh_net::PeerId;

use super::contract::ServedEngine;
use super::conversation::Fingerprint;
use super::model_name::{self, Closeness};
use super::queue::Standing;
use crate::engines::{EngineId, Listed, Loaded};
use crate::names::is_unfit;

pub use super::model_name::{compared, is_same};

/// How this request's name is compared: the three levels, or today's strict comparison.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Wide,
    Exact,
    Untrimmed,
}

/// The most members that one request is tried with, whether they could be reached or not.
pub const MOST_TRIED: usize = 3;
/// How much more load than the least busy one a member has when a conversation leaves it.
const CROWDED: u32 = 2;

/// A model of a member that could answer now. A member with several makes an offer for each.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub peer: PeerId,
    /// The name of the model, as the member gave it.
    pub model: String,
    /// Requests that a new one for this model comes after: those that run, those that wait, and
    /// those that the member has yet to say it has.
    pub load: u32,
    pub rtt: Option<Duration>,
    /// It has failed a request a short while ago.
    pub failed: bool,
}

impl Offer {
    fn is_free(&self) -> bool {
        self.load == 0 && !self.failed
    }
}

/// What is asked for, and what is known of it.
#[derive(Default)]
pub struct Wish<'a> {
    /// The model that the request names, if it names one.
    pub model: Option<&'a str>,
    pub conversation: Option<&'a Fingerprint>,
    /// The member that has the conversation.
    pub remembered: Option<PeerId>,
    /// Those that this request has been tried with.
    pub tried: &'a [PeerId],
    /// Space around the name matters, and no wider match is used.
    pub is_untrimmed: bool,
    /// The request may leave this machine for a member that is free, if every engine here that has
    /// the model is busy. One that is too long for members may not.
    pub may_leave: bool,
}

/// A model at an engine of this machine. A request that is for it stays with it, whatever becomes
/// of the engine and its models meanwhile.
#[derive(Clone, Debug, PartialEq)]
pub struct Own {
    pub engine: EngineId,
    /// What the engine calls it, and is asked by.
    pub id: String,
    /// What everybody else calls it.
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    Here(Own),
    /// `model`: its name as the member gave it.
    Member { peer: PeerId, model: String },
}

/// Why nobody answers. `served`: everything that somebody would answer with.
#[derive(Clone, Debug, PartialEq)]
pub enum NoChoice {
    NotFound { served: Vec<String> },
    /// None was named, and there is more than one.
    SeveralModels { served: Vec<String> },
    Nothing,
}

/// `standing`: how each engine stands for this request.
pub fn choose(
    here: &[ServedEngine],
    standing: &dyn Fn(EngineId) -> Standing,
    offers: &[Offer],
    wish: &Wish,
) -> Result<Choice, NoChoice> {
    let asked = match (wish.model, &names(here, |_| true)[..]) {
        // If none was named, it is the model here that is asked for.
        (None, [one]) => Some(*one),
        (None, [_, _, ..]) => return Err(NoChoice::SeveralModels { served: served(here, offers) }),
        (asked, _) => asked,
    };
    let mode = if wish.is_untrimmed {
        Mode::Untrimmed
    } else if wish.model.is_some() {
        Mode::Wide
    } else {
        Mode::Exact
    };
    let own = asked.and_then(|asked| match mode {
        Mode::Wide => {
            find_near(here, standing, asked).or_else(|| find_wide_loaded(here, standing, asked))
        }
        Mode::Exact => find(here, standing, |model| is_same(asked, &model.name)),
        Mode::Untrimmed => {
            let asked = asked.to_lowercase();
            find(here, standing, |model| model.name.to_lowercase() == asked)
        }
    });
    if let Some(own) = own {
        if !wish.may_leave || standing(own.engine) != Standing::Busy {
            return Ok(Choice::Here(own));
        }
        let mut free = able(offers, asked, wish.tried, mode);
        free.retain(|offer| offer.is_free());
        return Ok(first(&free, wish, asked, mode).unwrap_or(Choice::Here(own)));
    }
    let served = served(here, offers);
    if asked.is_none() && served.len() > 1 {
        return Err(NoChoice::SeveralModels { served });
    }
    if let Some(member) = first(&able(offers, asked, wish.tried, mode), wish, asked, mode) {
        return Ok(member);
    }
    // Only now one that has to be loaded first: a member may have it ready.
    if mode == Mode::Wide
        && let Some(own) = asked.and_then(|asked| find_wide_any(here, standing, asked))
    {
        return Ok(Choice::Here(own));
    }
    Err(if served.is_empty() { NoChoice::Nothing } else { NoChoice::NotFound { served } })
}

/// The engine here that would answer with the model of this name, however busy it is.
pub fn at_home(
    here: &[ServedEngine],
    standing: &dyn Fn(EngineId) -> Standing,
    name: &str,
) -> Option<Own> {
    find_near(here, standing, name)
        .or_else(|| find_wide_loaded(here, standing, name))
        .or_else(|| find_wide_any(here, standing, name))
}

/// The same for a member's request, which can have only what is offered. The closest offered
/// model answers, exact before near before wide, and then the least busy engine.
pub fn for_member(
    here: &[ServedEngine],
    standing: &dyn Fn(EngineId) -> Standing,
    name: &str,
) -> Option<Own> {
    let engines = here.iter().map(|engine| (standing(engine.id), engine));
    let models = engines.flat_map(|(standing, engine)| {
        engine.models.iter().map(move |model| (standing, engine, model))
    });
    let fit = models.filter_map(|(standing, engine, model)| {
        if !model.is_offered() {
            return None;
        }
        let closeness = model_name::closeness(name, &model.name)?;
        Some((closeness.rank(), standing, engine, model))
    });
    let best = fit.min_by_key(|(closeness, standing, _, _)| (*closeness, *standing));
    best.map(|(_, _, engine, model)| own(engine, model))
}

/// Every model that members are offered, once, at the engine that would answer.
pub fn offered(here: &[ServedEngine], standing: &dyn Fn(EngineId) -> Standing) -> Vec<Own> {
    let mut known = HashSet::new();
    let engines = in_turn(here, standing).into_iter();
    let models = engines.flat_map(|engine| engine.models.iter().map(move |model| (engine, model)));
    let offered = models.filter(|(_, model)| model.is_offered());
    let once = offered.filter(|(_, model)| known.insert(compared(&model.name)));
    once.map(|(engine, model)| own(engine, model)).collect()
}

/// The first model that will do, at one of the engines that have the least to do. Of several there,
/// one that is loaded: another one would have to be loaded first, for nothing. An exact name comes
/// before a near one only after that.
fn find(
    here: &[ServedEngine],
    standing: &dyn Fn(EngineId) -> Standing,
    will_do: impl Fn(&Listed) -> bool,
) -> Option<Own> {
    find_ranked(here, standing, |model| will_do(model).then_some(0))
}

/// `find`, with a number that breaks a tie after load; lower comes first.
fn find_ranked(
    here: &[ServedEngine],
    standing: &dyn Fn(EngineId) -> Standing,
    rank: impl Fn(&Listed) -> Option<u8>,
) -> Option<Own> {
    let engines = here.iter().map(|engine| (standing(engine.id), engine));
    let models = engines.flat_map(|(standing, engine)| {
        engine.models.iter().map(move |model| (standing, engine, model))
    });
    let fit = models.filter_map(|(standing, engine, model)| {
        rank(model).map(|rank| (standing, engine, model, rank))
    });
    let best = fit.min_by_key(|(standing, _, model, rank)| {
        (*standing, model.loaded != Loaded::Yes, *rank)
    });
    best.map(|(_, engine, model, _)| own(engine, model))
}

/// An exact or near name here, any state. An exact one comes before a near one after load.
fn find_near(
    here: &[ServedEngine],
    standing: &dyn Fn(EngineId) -> Standing,
    asked: &str,
) -> Option<Own> {
    find_ranked(here, standing, |model| {
        model_name::closeness(asked, &model.name).and_then(|close| {
            matches!(close, Closeness::Exact | Closeness::Near).then(|| close.rank())
        })
    })
}

/// A wide name here that the engine says is loaded: it can answer without loading another.
fn find_wide_loaded(
    here: &[ServedEngine],
    standing: &dyn Fn(EngineId) -> Standing,
    asked: &str,
) -> Option<Own> {
    find_ranked(here, standing, |model| {
        if model.loaded != Loaded::Yes {
            return None;
        }
        model_name::closeness(asked, &model.name).map(Closeness::rank)
    })
}

/// A wide name here, whatever the engine says of its load.
fn find_wide_any(
    here: &[ServedEngine],
    standing: &dyn Fn(EngineId) -> Standing,
    asked: &str,
) -> Option<Own> {
    find_ranked(here, standing, |model| {
        model_name::closeness(asked, &model.name).map(Closeness::rank)
    })
}

/// The engines in the order in which they are asked: one that has nothing to do comes first, and
/// among equals the order is that of the list.
fn in_turn<'a>(
    here: &'a [ServedEngine],
    standing: &dyn Fn(EngineId) -> Standing,
) -> Vec<&'a ServedEngine> {
    let mut engines: Vec<_> = here.iter().collect();
    engines.sort_by_cached_key(|engine| standing(engine.id));
    engines
}

fn own(engine: &ServedEngine, model: &Listed) -> Own {
    Own { engine: engine.id, id: model.id.clone(), name: model.name.clone() }
}

/// The members that may be tried now: those with the model, or with any if it is `None`.
fn able<'a>(
    offers: &'a [Offer],
    model: Option<&str>,
    tried: &[PeerId],
    mode: Mode,
) -> Vec<&'a Offer> {
    if tried.len() >= MOST_TRIED {
        return Vec::new();
    }
    let has_it = |offer: &Offer| would_do(model, &offer.model, mode);
    offers.iter().filter(|offer| has_it(offer) && !tried.contains(&offer.peer)).collect()
}

/// The one of `able` that comes first.
fn first(
    able: &[&Offer],
    wish: &Wish,
    asked: Option<&str>,
    mode: Mode,
) -> Option<Choice> {
    // A conversation stays with its member, unless that one is much busier than another that works.
    // One request more is not enough: the other would have to read all of the conversation.
    let least = able.iter().filter(|offer| !offer.failed).map(|offer| offer.load).min();
    let is_far_above = |load: u32| least.is_some_and(|least| load.saturating_sub(least) >= CROWDED);
    let is_crowded = |peer| able.iter().any(|offer| offer.peer == peer && is_far_above(offer.load));
    let kept = wish.remembered.filter(|peer| !is_crowded(*peer));
    let closeness = |offer: &Offer| match (asked, mode) {
        (Some(asked), Mode::Wide) => model_name::closeness(asked, &offer.model)
            .map_or(Closeness::Wide.rank() + 1, Closeness::rank),
        _ => 0,
    };
    // The least comes first, then a closer name.
    let order = |offer: &&&Offer| {
        (
            offer.failed,
            Some(offer.peer) != kept,
            offer.load,
            closeness(offer),
            // It settles all that follows, if there is a conversation.
            wish.conversation.map(|conversation| Reverse(conversation.rank(&offer.peer))),
            // One that has yet to be measured comes after those that have been.
            offer.rtt.is_none(),
            offer.rtt,
            offer.peer,
        )
    };
    let best = able.iter().min_by_key(order)?;
    Some(Choice::Member { peer: best.peer, model: best.model.clone() })
}

fn would_do(asked: Option<&str>, model: &str, mode: Mode) -> bool {
    let Some(asked) = asked else { return true };
    match mode {
        Mode::Wide => model_name::closeness(asked, model).is_some(),
        Mode::Exact => is_same(asked, model),
        Mode::Untrimmed => asked.to_lowercase() == model.to_lowercase(),
    }
}

/// The names of the models here that are `meant`, each once, in the order of the engines.
pub fn names(here: &[ServedEngine], meant: impl Fn(&Listed) -> bool) -> Vec<&str> {
    let mut known = HashSet::new();
    let models = here.iter().flat_map(|engine| &engine.models).filter(|model| meant(model));
    models.map(|model| &*model.name).filter(|name| known.insert(compared(name))).collect()
}

/// The name of every model that can be asked for: this machine's first, then the members' by name.
/// Names that are the same are there once.
pub fn served(here: &[ServedEngine], offers: &[Offer]) -> Vec<String> {
    let own = names(here, |_| true);
    let known: HashSet<_> = own.iter().map(|name| compared(name)).collect();
    let mut others: Vec<_> = offers
        .iter()
        .map(|offer| (compared(&offer.model), offer.model.as_str()))
        .filter(|(compared, _)| !known.contains(compared))
        .collect();
    others.sort();
    others.dedup_by(|one, other| one.0 == other.0);
    own.into_iter().chain(others.into_iter().map(|(_, name)| name)).map(Into::into).collect()
}

/// Whether a member's model can be asked for by this name. One that cannot counts as none, in what
/// is offered and in what is shown.
pub fn can_be_asked_for(model: &str) -> bool {
    !model.trim().is_empty() && !model.chars().any(is_unfit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::{Address, Kind};

    const NOTHING: [ServedEngine; 0] = [];
    const NOT_LOADED: Loaded = Loaded::No;

    fn ready(model: &str) -> [ServedEngine; 1] {
        [engine(1, &[model])]
    }

    /// Its models are ready, and it calls each by a name that has its own number in it.
    fn engine(number: u32, models: &[&str]) -> ServedEngine {
        let models = models.iter().map(|name| Listed {
            id: format!("{number}/{name}"),
            name: name.to_string(),
            loaded: Loaded::Yes,
            is_embedding: false,
        });
        ServedEngine {
            id: EngineId(number),
            address: Address::here(1),
            key: None,
            kind: Kind::Other,
            models: models.collect(),
        }
    }

    fn own(number: u32, name: &str) -> Own {
        Own { engine: EngineId(number), id: format!("{number}/{name}"), name: name.into() }
    }

    fn at_engine(number: u32, name: &str) -> Result<Choice, NoChoice> {
        Ok(Choice::Here(own(number, name)))
    }

    /// Every engine is busy, so that a request that may leave does.
    fn choose(here: &[ServedEngine], offers: &[Offer], wish: &Wish) -> Result<Choice, NoChoice> {
        super::choose(here, &|_| Standing::Busy, offers, wish)
    }

    fn peer(number: u8) -> PeerId {
        PeerId::from_bytes(&[0, 1, number]).unwrap()
    }

    fn offer(number: u8, model: &str, load: u32) -> Offer {
        Offer { peer: peer(number), model: model.into(), load, rtt: None, failed: false }
    }

    fn at(number: u8, load: u32, rtt: Option<u64>) -> Offer {
        Offer { rtt: rtt.map(Duration::from_millis), ..offer(number, "nine", load) }
    }

    fn asks(model: Option<&str>) -> Wish<'_> {
        Wish { model, ..Default::default() }
    }

    fn conversation(number: usize) -> Fingerprint {
        let body = format!(r#"{{"messages":[{{"role":"user","content":"{number}"}}]}}"#);
        Fingerprint::of("/v1/chat/completions", body.as_bytes(), "nine").unwrap()
    }

    /// The number of the member that is chosen, whatever order they come in.
    fn chosen(here: &[ServedEngine], offers: &[Offer], wish: &Wish) -> Option<u8> {
        let choice = choose(here, offers, wish).unwrap();
        let turned: Vec<_> = offers.iter().rev().cloned().collect();
        assert_eq!(choose(here, &turned, wish).unwrap(), choice);
        match choice {
            Choice::Here(_) => None,
            Choice::Member { peer: chosen, .. } => (1..=9).find(|number| peer(*number) == chosen),
        }
    }

    fn member(number: u8, model: &str) -> Result<Choice, NoChoice> {
        Ok(Choice::Member { peer: peer(number), model: model.into() })
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    // One for each row of the design's table.

    #[test]
    fn the_model_named_is_ready_here() {
        // It may well be busy, and others not.
        let offers = [offer(1, "two", 0), offer(2, "nine", 0)];
        assert_eq!(choose(&ready("two"), &offers, &asks(Some("two"))), at_engine(1, "two"));
        assert_eq!(choose(&ready("two"), &[], &asks(Some("TWO"))), at_engine(1, "two"));
    }

    #[test]
    fn otherwise_a_member_that_has_it() {
        let offers = [offer(1, "four", 0), offer(2, "nine", 7)];
        assert_eq!(choose(&ready("two"), &offers, &asks(Some("nine"))), member(2, "nine"));
        assert_eq!(choose(&NOTHING, &offers, &asks(Some("nine"))), member(2, "nine"));
    }

    #[test]
    fn nobody_has_it() {
        let offers = [offer(1, "nine", 0), offer(2, "four", 0)];
        let not_found = |served: &[&str]| Err(NoChoice::NotFound { served: names(served) });
        let wish = asks(Some("gpt-4o"));
        assert_eq!(choose(&ready("two"), &offers, &wish), not_found(&["two", "four", "nine"]));
        assert_eq!(choose(&NOTHING, &offers, &wish), not_found(&["four", "nine"]));
        assert_eq!(choose(&ready("two"), &[], &wish), not_found(&["two"]));
    }

    #[test]
    fn nobody_serves_anything_and_one_is_named() {
        assert_eq!(choose(&NOTHING, &[], &asks(Some("nine"))), Err(NoChoice::Nothing));
    }

    #[test]
    fn none_is_named_and_one_is_ready_here() {
        let offers = [offer(1, "four", 0), offer(2, "nine", 0)];
        assert_eq!(choose(&ready("two"), &offers, &asks(None)), at_engine(1, "two"));
    }

    #[test]
    fn none_is_named_and_there_is_nothing_here() {
        assert_eq!(choose(&NOTHING, &[], &asks(None)), Err(NoChoice::Nothing));
        assert_eq!(choose(&NOTHING, &[offer(1, "nine", 3)], &asks(None)), member(1, "nine"));
        // The same model twice is one.
        let twice = [offer(1, "nine", 3), offer(2, " NINE", 1)];
        assert_eq!(choose(&NOTHING, &twice, &asks(None)), member(2, " NINE"));
        let several = [offer(1, "nine", 0), offer(2, "four", 0)];
        let several_models = Err(NoChoice::SeveralModels { served: names(&["four", "nine"]) });
        assert_eq!(choose(&NOTHING, &several, &asks(None)), several_models);
    }

    // Which engine here

    #[test]
    fn a_model_listed_here_is_answered_here_though_a_member_has_it_loaded() {
        let mut here = ready("nine");
        here[0].models[0].loaded = NOT_LOADED;
        for model in [Some("nine"), None] {
            assert_eq!(choose(&here, &[offer(1, "nine", 0)], &asks(model)), at_engine(1, "nine"));
        }
    }

    #[test]
    fn of_two_engines_with_the_model_the_free_one_answers_else_the_first() {
        use Standing::{Busy, Free, Kept};
        let here = [engine(3, &["four"]), engine(1, &["nine"]), engine(2, &["four", "NINE"])];
        for (first, second, answers) in [
            (Free, Free, own(1, "nine")),
            (Busy, Free, own(2, "NINE")),
            (Kept, Free, own(2, "NINE")),
            (Busy, Kept, own(2, "NINE")),
            (Free, Busy, own(1, "nine")),
            (Kept, Kept, own(1, "nine")),
            (Busy, Busy, own(1, "nine")),
        ] {
            let standing = |engine| match engine {
                EngineId(1) => first,
                EngineId(2) => second,
                _ => Free,
            };
            let choose = |wish| super::choose(&here, &standing, &[offer(1, "nine", 0)], &wish);
            let context = format!("{first:?}/{second:?}");
            assert_eq!(choose(asks(Some("nine"))), Ok(Choice::Here(answers.clone())), "{context}");
            assert_eq!(at_home(&here, &standing, " Nine"), Some(answers.clone()));
            // It leaves only if neither of them could begin.
            let wish = Wish { may_leave: true, ..asks(Some("nine")) };
            let is_away = (first, second) == (Busy, Busy);
            let expected = if is_away { member(1, "nine") } else { Ok(Choice::Here(answers)) };
            assert_eq!(choose(wish), expected, "{context}");
        }
    }

    /// Two files of one name in different folders are listed as two models.
    #[test]
    fn of_two_models_of_one_name_at_an_engine_the_loaded_one_answers() {
        let mut here = [engine(1, &["nine", "Nine", "NINE"])];
        for (loaded, answers) in
            [([1, 2].as_slice(), "Nine"), (&[2], "NINE"), (&[0, 2], "nine"), (&[], "nine")]
        {
            for (at, model) in here[0].models.iter_mut().enumerate() {
                model.loaded = if loaded.contains(&at) { Loaded::Yes } else { NOT_LOADED };
            }
            for model in [Some("nine"), None] {
                assert_eq!(choose(&here, &[], &asks(model)), at_engine(1, answers), "{loaded:?}");
            }
        }
    }

    /// The other one would have to load it first, and could push out what it has loaded.
    #[test]
    fn of_two_free_engines_the_one_that_has_it_loaded_answers() {
        use Standing::{Busy, Free, Kept};
        let mut here = [engine(3, &["two"]), engine(1, &["nine", "Nine"]), engine(2, &["NINE"])];
        for model in &mut here[1].models {
            model.loaded = Loaded::Unknown;
        }
        for (first, second, answers) in [
            (Free, Free, own(2, "NINE")),
            (Kept, Kept, own(2, "NINE")),
            (Busy, Busy, own(2, "NINE")),
            (Busy, Free, own(2, "NINE")),
            // One that can begin comes before one that has it.
            (Free, Kept, own(1, "nine")),
            (Free, Busy, own(1, "nine")),
            (Kept, Busy, own(1, "nine")),
        ] {
            let standing = |engine| if engine == EngineId(1) { first } else { second };
            let chosen = super::choose(&here, &standing, &[], &asks(Some("nine")));
            let context = format!("{first:?}/{second:?}");
            assert_eq!(chosen, Ok(Choice::Here(answers.clone())), "{context}");
            assert_eq!(at_home(&here, &standing, "nine"), Some(answers), "{context}");
        }
        // Nobody has it loaded: the first in the list.
        here[2].models[0].loaded = NOT_LOADED;
        assert_eq!(at_home(&here, &|_| Free, "nine"), Some(own(1, "nine")));
        // It is no reason to wait: a free engine still goes first.
        let mut here = [engine(1, &["nine"]), engine(2, &["nine"])];
        here[1].models[0].loaded = NOT_LOADED;
        let first_is_busy = |engine| match engine {
            EngineId(1) => Standing::Busy,
            _ => Standing::Free,
        };
        let chosen = super::choose(&here, &first_is_busy, &[], &asks(Some("nine")));
        assert_eq!(chosen, at_engine(2, "nine"));
    }

    #[test]
    fn without_a_name_one_model_here_answers_and_several_are_refused() {
        // At two engines it is one model still.
        let here = [engine(1, &["nine"]), engine(2, &["Nine"])];
        let offers = [offer(1, "four", 0)];
        assert_eq!(choose(&here, &offers, &asks(None)), at_engine(1, "nine"));
        let several = [engine(1, &["nine"]), engine(2, &["NINE", "two"])];
        let served = names(&["nine", "two", "four"]);
        let refused = Err(NoChoice::SeveralModels { served });
        assert_eq!(choose(&several, &offers, &asks(None)), refused);
        // An engine that has none changes nothing.
        let empty = [engine(1, &[])];
        assert_eq!(choose(&empty, &offers, &asks(None)), member(1, "four"));
    }

    #[test]
    fn members_are_offered_what_is_ready_only() {
        let mut here = [engine(1, &["nine", "two", "four"]), engine(2, &["Nine", "two"])];
        here[0].models[1].loaded = NOT_LOADED;
        here[0].models[2].is_embedding = true;
        let free = |_| Standing::Free;
        assert_eq!(offered(&here, &free), [own(1, "nine"), own(2, "two")]);
        assert_eq!(for_member(&here, &free, " TWO"), Some(own(2, "two")));
        assert_eq!(for_member(&here, &free, "four"), None);
        // Each with the engine that would answer.
        let first_is_busy = |engine| match engine {
            EngineId(1) => Standing::Busy,
            _ => Standing::Free,
        };
        assert_eq!(offered(&here, &first_is_busy), [own(2, "Nine"), own(2, "two")]);
        assert_eq!(for_member(&here, &first_is_busy, "nine"), Some(own(2, "Nine")));
    }

    // Which of several members

    #[test]
    fn each_model_of_a_member_is_an_offer_of_its_own() {
        // The first one is busy with a, and free for b.
        let offers = [offer(1, "a", 3), offer(1, "b", 0), offer(2, "a", 1), offer(2, "b", 1)];
        assert_eq!(chosen(&NOTHING, &offers, &asks(Some("a"))), Some(2));
        assert_eq!(chosen(&NOTHING, &offers, &asks(Some("b"))), Some(1));
        assert_eq!(choose(&NOTHING, &offers[..2], &asks(Some("B"))), member(1, "b"));
        // What it does for a is no reason to leave it, nor to stay here, with a request for b.
        let conversation = conversation(1);
        let wish = Wish {
            conversation: Some(&conversation),
            remembered: Some(peer(1)),
            ..asks(Some("b"))
        };
        assert_eq!(chosen(&NOTHING, &offers, &wish), Some(1));
        let wish = Wish { may_leave: true, ..asks(Some("b")) };
        assert_eq!(chosen(&ready("b"), &offers, &wish), Some(1));
        // Nor has it one model only.
        let several_models = Err(NoChoice::SeveralModels { served: names(&["a", "b"]) });
        assert_eq!(choose(&NOTHING, &offers[..2], &asks(None)), several_models);
        // One that this request has been tried with is not asked for its other model.
        let wish = Wish { tried: &[peer(1)], ..asks(Some("b")) };
        assert_eq!(chosen(&NOTHING, &offers, &wish), Some(2));
    }

    #[test]
    fn the_least_busy_then_the_nearest_then_by_id() {
        let choice =
            |offers: &[Offer]| chosen(&NOTHING, offers, &asks(Some("nine"))).unwrap();
        assert_eq!(choice(&[at(1, 1, Some(1)), at(2, 0, None), at(3, 2, Some(1))]), 2);
        assert_eq!(choice(&[at(1, 1, Some(20)), at(2, 1, None), at(3, 1, Some(3))]), 3);
        assert_eq!(choice(&[at(1, 1, None), at(2, 1, Some(9000))]), 2);
        assert_eq!(choice(&[at(3, 1, None), at(2, 1, None)]), 2);
        assert_eq!(choice(&[at(3, 1, Some(5)), at(2, 1, Some(5))]), 2);
        // One that is less busy with something else is not asked.
        assert_eq!(choice(&[at(1, 4, None), offer(2, "four", 0)]), 1);
    }

    #[test]
    fn a_conversation_stays_with_its_member() {
        let conversation = conversation(1);
        for number in [1, 2] {
            let wish = Wish {
                conversation: Some(&conversation),
                remembered: Some(peer(number)),
                ..asks(Some("nine"))
            };
            let other = 3 - number;
            for (kept, others, stays) in [
                (0, 0, true),
                (1, 0, true),
                (2, 1, true),
                (2, 0, false),
                (3, 1, false),
                (9, 8, true),
                (9, 3, false),
                (9, 0, false),
            ] {
                let offers = [at(number, kept, Some(9)), at(other, others, Some(1))];
                let expected = if stays { number } else { other };
                let choice = chosen(&NOTHING, &offers, &wish);
                assert_eq!(choice, Some(expected), "{kept}/{others}");
            }
            // One that is free with another model, or has been tried, is none to move to.
            let offers = [offer(number, "nine", 2), offer(other, "four", 0)];
            assert_eq!(chosen(&NOTHING, &offers, &wish), Some(number));
            let offers = [offer(number, "nine", 2), offer(other, "nine", 0), offer(3, "nine", 1)];
            let wish = Wish { tried: &[peer(other)], ..wish };
            assert_eq!(chosen(&NOTHING, &offers, &wish), Some(number));
            // While it cannot be asked, another is.
            assert_eq!(chosen(&NOTHING, &offers[1..], &wish), Some(3));
        }
    }

    #[test]
    fn a_new_one_goes_to_the_least_busy() {
        for number in 0..20 {
            let conversation = conversation(number);
            let wish = Wish { conversation: Some(&conversation), ..asks(Some("nine")) };
            let offers = [at(1, 2, Some(1)), at(2, 1, None), at(3, 3, Some(1))];
            assert_eq!(chosen(&NOTHING, &offers, &wish), Some(2));
        }
    }

    #[test]
    fn equals_are_ordered_by_the_conversation() {
        // The nearest is the same one each time, and does not count.
        let offers = [at(1, 1, Some(1)), at(2, 1, Some(5)), at(3, 1, None)];
        let mut first = [0; 3];
        for number in 0..60 {
            let conversation = conversation(number);
            let wish = Wish { conversation: Some(&conversation), ..asks(Some("nine")) };
            let highest = (1..=3).max_by_key(|number| conversation.rank(&peer(*number))).unwrap();
            assert_eq!(chosen(&NOTHING, &offers, &wish), Some(highest));
            first[usize::from(highest) - 1] += 1;
        }
        assert!(first.iter().all(|count| *count > 0), "{first:?}");
        assert_eq!(chosen(&NOTHING, &offers, &asks(Some("nine"))), Some(1));
    }

    #[test]
    fn one_that_mark_failed_comes_last() {
        let failed = |number, load| Offer { failed: true, ..offer(number, "nine", load) };
        let conversation = conversation(1);
        for remembered in [None, Some(peer(1))] {
            let wish = Wish {
                conversation: Some(&conversation),
                remembered,
                ..asks(Some("nine"))
            };
            let choice = |offers: &[Offer]| chosen(&NOTHING, offers, &wish);
            assert_eq!(choice(&[failed(1, 0), offer(2, "nine", 7)]), Some(2));
            assert_eq!(choice(&[failed(1, 0)]), Some(1), "the only one");
            assert_eq!(choice(&[failed(1, 0), offer(2, "four", 0)]), Some(1));
        }
        // Nobody leaves a member that works for one that has failed.
        let wish = Wish { remembered: Some(peer(1)), ..asks(Some("nine")) };
        let offers = [offer(1, "nine", 2), failed(2, 0), offer(3, "nine", 1)];
        assert_eq!(chosen(&NOTHING, &offers, &wish), Some(1));
        // Among those that have failed the order is the same as among the others.
        assert_eq!(chosen(&NOTHING, &[failed(1, 1), failed(2, 0)], &wish), Some(1));
        let offers = [failed(1, 1), failed(2, 0)];
        assert_eq!(chosen(&NOTHING, &offers, &asks(Some("nine"))), Some(2));
    }

    #[test]
    fn nobody_is_tried_twice_nor_a_fourth() {
        let offers: Vec<_> = (1..=4).map(|number| offer(number, "nine", number.into())).collect();
        let all = [1, 2, 3, 4].map(peer);
        for (tried, next) in [(0, 1), (1, 2), (2, 3)] {
            let wish = Wish {
                tried: &all[..tried],
                remembered: Some(peer(1)),
                ..asks(Some("nine"))
            };
            assert_eq!(chosen(&NOTHING, &offers, &wish), Some(next));
        }
        // What is served does not depend on who has been tried.
        let served = names(&["nine"]);
        let not_found = Err(NoChoice::NotFound { served });
        for model in [Some("nine"), None] {
            let wish = Wish { tried: &all[..MOST_TRIED], ..asks(model) };
            assert_eq!(choose(&NOTHING, &offers, &wish), not_found);
            let wish = Wish { tried: &all[..1], ..asks(model) };
            assert_eq!(choose(&NOTHING, &offers[..1], &wish), not_found);
            // This machine may have become ready meanwhile.
            assert_eq!(choose(&ready("nine"), &offers, &wish), at_engine(1, "nine"));
        }
        let wish = Wish { tried: &all[..1], ..asks(None) };
        let two = [offer(1, "nine", 0), offer(2, "four", 0)];
        let several_models = Err(NoChoice::SeveralModels { served: names(&["four", "nine"]) });
        assert_eq!(choose(&NOTHING, &two, &wish), several_models);
    }

    #[test]
    fn what_may_leave_goes_only_to_a_free_member() {
        let here = ready("nine");
        let conversation = conversation(1);
        let wish = Wish {
            conversation: Some(&conversation),
            remembered: Some(peer(2)),
            may_leave: true,
            ..asks(Some("nine"))
        };
        let failed = Offer { failed: true, ..offer(1, "nine", 0) };
        assert_eq!(chosen(&here, &[offer(1, " NINE", 0)], &wish), Some(1));
        for offers in [vec![], vec![offer(1, "nine", 1)], vec![failed], vec![offer(1, "four", 0)]] {
            assert_eq!(chosen(&here, &offers, &wish), None, "{offers:?}");
        }
        // The one remembered is no exception.
        assert_eq!(chosen(&here, &[offer(2, "nine", 1)], &wish), None);
        assert_eq!(chosen(&here, &[offer(2, "nine", 1), offer(3, "nine", 0)], &wish), Some(3));
        for number in 1..=3 {
            let wish = Wish { remembered: Some(peer(number)), ..wish };
            let offers = [1, 2, 3].map(|number| offer(number, "nine", 0));
            assert_eq!(chosen(&here, &offers, &wish), Some(number));
            let wish = Wish { tried: &[peer(1), peer(2), peer(3)], ..wish };
            assert_eq!(chosen(&here, &offers, &wish), None);
            assert_eq!(chosen(&here, &[offer(4, "nine", 0)], &wish), None, "a fourth");
        }
        // It is about a model that is here only.
        assert_eq!(chosen(&ready("two"), &[offer(1, "nine", 7)], &wish), Some(1));
        assert_eq!(chosen(&NOTHING, &[offer(1, "nine", 7)], &wish), Some(1));
    }

    #[test]
    fn without_leave_a_model_that_is_here_is_here() {
        let conversation = conversation(1);
        for model in [Some("nine"), None] {
            let wish = Wish {
                conversation: Some(&conversation),
                remembered: Some(peer(1)),
                ..asks(model)
            };
            assert_eq!(chosen(&ready("nine"), &[offer(1, "nine", 0)], &wish), None);
        }
    }

    #[test]
    fn a_request_without_a_name_may_leave_to_the_same_model_only() {
        let wish = Wish { may_leave: true, ..asks(None) };
        let four = offer(1, "four", 0);
        assert_eq!(chosen(&ready("nine"), &[four.clone()], &wish), None);
        assert_eq!(chosen(&ready("nine"), &[four, offer(2, "Nine ", 0)], &wish), Some(2));
    }

    #[test]
    fn neither_letter_case_nor_space_around_a_name_matters() {
        let offers = [offer(1, " Modèle-É ", 0)];
        for asked in ["modèle-é", " MODÈLE-é\n"] {
            let choice = choose(&ready("two"), &offers, &asks(Some(asked)));
            assert_eq!(choice, member(1, " Modèle-É "));
        }
        assert_eq!(choose(&ready(" Two"), &offers, &asks(Some("two "))), at_engine(1, " Two"));
        let not_found = Err(NoChoice::NotFound { served: names(&["two", " Modèle-É "]) });
        // It does if the request comes from a program here, and there is no link.
        let wish = Wish { is_untrimmed: true, ..asks(Some("two ")) };
        let only_two = Err(NoChoice::NotFound { served: names(&["Two"]) });
        assert_eq!(choose(&ready("Two"), &[], &wish), only_two);
        // Only space is no name that anything has.
        assert_eq!(choose(&ready("two"), &offers, &asks(Some(" "))), not_found);
    }

    #[test]
    fn everything_served_is_listed_once() {
        let offers =
            [offer(1, "nine", 0), offer(2, "Four", 0), offer(3, "TWO", 0), offer(4, "Nine", 0)];
        assert_eq!(served(&ready("two"), &offers), names(&["two", "Four", "Nine"]));
        assert_eq!(served(&NOTHING, &offers), names(&["Four", "Nine", "TWO"]));
        assert_eq!(served(&NOTHING, &[]), names(&[]));
        // Those of several engines come in the order of these.
        let here = [engine(1, &["two", "one"]), engine(2, &["Nine", " TWO"])];
        assert_eq!(served(&here, &offers), names(&["two", "one", "Nine", "Four"]));
        // It does not depend on the order of the members.
        let turned: Vec<_> = offers.iter().rev().cloned().collect();
        assert_eq!(served(&ready("two"), &turned), served(&ready("two"), &offers));
    }

    // Near and wide names

    #[test]
    fn wide_matches_never_load_while_a_member_has_it_ready() {
        let mut here = ready("gemma3:27b");
        here[0].models[0].loaded = NOT_LOADED;
        let offers = [offer(1, "gemma-3-27b-Q4_K_M", 0)];
        let asked = asks(Some("gemma-3-27b"));
        assert_eq!(
            choose(&here, &offers, &asked),
            member(1, "gemma-3-27b-Q4_K_M"),
            "a member that has it ready answers"
        );
        assert_eq!(
            choose(&here, &[], &asked),
            at_engine(1, "gemma3:27b"),
            "with no member it still answers here, whatever its load"
        );
        here[0].models[0].loaded = Loaded::Yes;
        assert_eq!(
            choose(&here, &offers, &asked),
            at_engine(1, "gemma3:27b"),
            "a loaded wide model here answers before a member"
        );
        here[0].models[0].loaded = NOT_LOADED;
        let tried = Wish { tried: &[peer(1)], ..asked };
        assert_eq!(
            choose(&here, &offers, &tried),
            at_engine(1, "gemma3:27b"),
            "a tried member leaves the wide model here"
        );
    }

    #[test]
    fn an_lm_studio_copy_that_is_loaded_answers_over_an_unloaded_key() {
        let mut here = [engine(1, &["gemma-3-27b", "gemma-3-27b:2"])];
        here[0].models[0].loaded = NOT_LOADED;
        assert_eq!(
            choose(&here, &[], &asks(Some("gemma-3-27b"))),
            at_engine(1, "gemma-3-27b:2")
        );
        here[0].models[0].loaded = Loaded::Yes;
        assert_eq!(
            choose(&here, &[], &asks(Some("gemma-3-27b"))),
            at_engine(1, "gemma-3-27b"),
            "both loaded: the exact one before the copy"
        );
        let here = [engine(1, &["gemma-3-27b:2", "gemma-3-27b"])];
        assert_eq!(
            choose(&here, &[], &asks(Some("gemma-3-27b"))),
            at_engine(1, "gemma-3-27b"),
            "the exact one wherever it is listed"
        );
    }

    #[test]
    fn of_two_quantizations_the_exact_name_asked_for_answers() {
        let here = [engine(1, &["gemma-3-27b-Q8_0", "gemma-3-27b-Q4_K_M"])];
        assert_eq!(
            choose(&here, &[], &asks(Some("gemma-3-27b-Q4_K_M"))),
            at_engine(1, "gemma-3-27b-Q4_K_M")
        );
        let mut here = here;
        here[0].models[0].loaded = NOT_LOADED;
        assert_eq!(
            choose(&here, &[], &asks(Some("gemma-3-27b"))),
            at_engine(1, "gemma-3-27b-Q4_K_M"),
            "the loaded quantization"
        );
        here[0].models[0].loaded = Loaded::Yes;
        assert_eq!(
            choose(&here, &[], &asks(Some("gemma-3-27b"))),
            at_engine(1, "gemma-3-27b-Q8_0"),
            "both loaded: the first in the list"
        );
    }

    #[test]
    fn a_busy_near_model_may_leave_to_a_free_member_with_a_wide_match() {
        let here = ready("gemma-3-27b");
        let wish = Wish { may_leave: true, ..asks(Some("gemma-3-27b")) };
        assert_eq!(
            choose(&here, &[offer(1, "gemma3:27b", 0)], &wish),
            member(1, "gemma3:27b")
        );
        assert_eq!(
            choose(&here, &[offer(2, "gemma-3-27b", 1)], &wish),
            at_engine(1, "gemma-3-27b"),
            "a busy member does not take its place"
        );
    }

    #[test]
    fn among_members_the_closer_name_comes_after_failure_remembered_and_load() {
        let asked = "gemma-3-27b";
        let offers = [
            offer(1, "gemma3:27b", 0),
            offer(2, "gemma-3-27b", 0),
            offer(3, "gemma-3-27b:2", 0),
        ];
        assert_eq!(choose(&NOTHING, &offers, &asks(Some(asked))), member(2, asked));
        let offers = [
            offer(1, "gemma3:27b", 0),
            offer(2, "gemma-3-27b", 1),
            offer(3, "gemma-3-27b:2", 1),
        ];
        assert_eq!(
            choose(&NOTHING, &offers, &asks(Some(asked))),
            member(1, "gemma3:27b"),
            "load decides before closeness"
        );
        let offers = [offer(1, "gemma3:27b", 0), offer(3, "gemma-3-27b:2", 0)];
        assert_eq!(
            choose(&NOTHING, &offers, &asks(Some(asked))),
            member(3, "gemma-3-27b:2"),
            "near before wide"
        );
        let failed = Offer { failed: true, ..offer(2, "gemma-3-27b", 0) };
        assert_eq!(
            choose(&NOTHING, &[failed, offer(1, "gemma3:27b", 0)], &asks(Some(asked))),
            member(1, "gemma3:27b"),
            "failure decides before closeness"
        );
        let conversation = conversation(1);
        let wish = Wish {
            conversation: Some(&conversation),
            remembered: Some(peer(1)),
            ..asks(Some(asked))
        };
        let offers = [offer(1, "gemma3:27b", 1), offer(2, "gemma-3-27b", 1)];
        assert_eq!(
            choose(&NOTHING, &offers, &wish),
            member(1, "gemma3:27b"),
            "the conversation's member before closeness"
        );
        // One member with several matching models makes an offer for each.
        let offers = [offer(1, "gemma3:27b", 0), offer(1, "gemma-3-27b", 0)];
        assert_eq!(choose(&NOTHING, &offers, &asks(Some(asked))), member(1, asked));
    }

    #[test]
    fn for_member_takes_the_closest_offered_model() {
        let here = [
            engine(1, &["gemma3:27b"]),
            engine(2, &["gemma-3-27b:2"]),
            engine(3, &["gemma-3-27b"]),
        ];
        let first_is_busy = |engine| match engine {
            EngineId(3) => Standing::Busy,
            _ => Standing::Free,
        };
        assert_eq!(
            for_member(&here, &first_is_busy, "gemma-3-27b"),
            Some(own(3, "gemma-3-27b")),
            "exact before near before wide"
        );
        let here = [engine(1, &["gemma3:27b"]), engine(2, &["gemma-3-27b:2"])];
        assert_eq!(
            for_member(&here, &|_| Standing::Free, "gemma-3-27b"),
            Some(own(2, "gemma-3-27b:2")),
            "near before wide"
        );
        let mut here = [engine(4, &["gemma-3-27b-Q4_K_M"]), engine(5, &["gemma-3-27b-Q8_0"])];
        here[0].models[0].loaded = NOT_LOADED;
        assert_eq!(
            for_member(&here, &|_| Standing::Free, "gemma-3-27b"),
            Some(own(5, "gemma-3-27b-Q8_0")),
            "wide only, and offered only"
        );
    }

    #[test]
    fn at_home_picks_what_choose_would_pick_here() {
        let mut here = [engine(1, &["gemma3:27b", "gemma-3-27b"])];
        here[0].models[0].loaded = Loaded::Yes;
        here[0].models[1].loaded = NOT_LOADED;
        assert_eq!(
            at_home(&here, &|_| Standing::Free, "gemma-3-27b"),
            Some(own(1, "gemma-3-27b")),
            "near, whatever its load"
        );
        let here = [engine(1, &["gemma3:27b"])];
        assert_eq!(
            at_home(&here, &|_| Standing::Free, "gemma-3-27b"),
            Some(own(1, "gemma3:27b")),
            "wide and loaded"
        );
        let mut here = here;
        here[0].models[0].loaded = NOT_LOADED;
        assert_eq!(
            at_home(&here, &|_| Standing::Free, "gemma-3-27b"),
            Some(own(1, "gemma3:27b")),
            "wide, whatever its load"
        );
        assert_eq!(
            at_home(&ready("gemma-3-27b-it"), &|_| Standing::Free, "gemma-3-27b"),
            None
        );
    }

    #[test]
    fn untrimmed_names_take_no_wider_match() {
        let not_found = Err(NoChoice::NotFound { served: names(&["gemma-3-27b"]) });
        for asked in ["gemma3:27b", "gemma-3-27b:2", "gemma-3-27b-Q4_K_M"] {
            let wish = Wish { is_untrimmed: true, ..asks(Some(asked)) };
            assert_eq!(choose(&ready("gemma-3-27b"), &[], &wish), not_found, "{asked}");
        }
        let wish = Wish { is_untrimmed: true, ..asks(Some("GEMMA-3-27B")) };
        assert_eq!(
            choose(&ready("gemma-3-27b"), &[], &wish),
            at_engine(1, "gemma-3-27b")
        );
    }

    #[test]
    fn lists_keep_exact_names_apart() {
        let here = [engine(1, &["gemma:2", "gemma"])];
        let free = |_| Standing::Free;
        assert_eq!(super::names(&here, |_| true), vec!["gemma:2", "gemma"]);
        assert_eq!(served(&here, &[]), names(&["gemma:2", "gemma"]));
        assert_eq!(offered(&here, &free), [own(1, "gemma:2"), own(1, "gemma")]);
    }
}
