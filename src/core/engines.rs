//! The engines that the user uses, as the core keeps them: which they are, their keys, and what
//! each has last said. Asking them is left to what it is given.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::state::{
    EngineEntry, EngineError, EngineRunning, FoundEngine, MOST_ENGINES, ModelShown, Notice,
};
use crate::config::SavedEngine;
use crate::engines::{
    Address, AddressProblem, EngineControl, EngineId, Found, Key, Keys, KeysFile, Kind, Leads,
    Listed, Listing, Loaded, LookupId, News, Silent,
};
use crate::names::{is_blank, is_unfit};
use crate::proxy::{ServedEngine, ServingCell};

/// Where a name leads is told within 3 s. If nothing is told for so long, nothing will be.
const TOLD_WITHIN: Duration = Duration::from_secs(10);

/// The engines that a request is with, or waits for. The core writes it, and who follows the
/// engines reads it without the core's thread; clones share it.
#[derive(Clone, Default)]
pub struct AtWork(Arc<Mutex<HashSet<EngineId>>>);

impl AtWork {
    pub fn has(&self, engine: EngineId) -> bool {
        self.lock().contains(&engine)
    }

    fn set(&self, engines: HashSet<EngineId>) {
        *self.lock() = engines;
    }

    /// The value is replaced whole, so it is sound even if a holder of the lock panicked.
    fn lock(&self) -> MutexGuard<'_, HashSet<EngineId>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct Engines {
    control: Arc<dyn EngineControl>,
    serving: ServingCell,
    at_work: AtWork,
    /// That of the app's endpoint, or that it would have.
    own_port: u16,
    keys: KeysFile,
    keys_not_saved: bool,
    /// Where an unusable file with keys was moved to.
    keys_set_aside: Option<PathBuf>,
    /// In the order of the list.
    used: Vec<Used>,
    /// Every place that an engine was used at since the launch. Its number, counted from 1, is the
    /// engine's id: one that is removed and used again has the queue that it had.
    places: Vec<Address>,
    /// As it was last told. One that is used by now can be among them.
    found: Found,
    waiting: Option<Waiting>,
    /// How many names were looked up since the launch.
    lookups: u32,
    error: Option<EngineError>,
    /// The page with the engines is on the screen.
    is_shown: bool,
}

struct Used {
    id: EngineId,
    address: Address,
    name: String,
    key: Option<Key>,
    /// It has refused `key`, and has not taken it since.
    is_refused: bool,
    /// How many keys it has refused.
    refused_keys: u32,
    /// `None` before the first answer since it is used.
    said: Option<Listing>,
}

/// An engine that is added once it is known where its name leads.
struct Waiting {
    lookup: LookupId,
    address: Address,
    key: Option<Key>,
    since: Instant,
}

impl Engines {
    /// Takes over what the settings have, but for what cannot be used, and reads the file with the
    /// keys. Nobody is asked before [`Self::begin`].
    pub fn new(
        saved: &[SavedEngine],
        keys_path: PathBuf,
        own_port: u16,
        control: Arc<dyn EngineControl>,
        serving: ServingCell,
        at_work: AtWork,
    ) -> Self {
        let (file, Keys(mut keys), keys_set_aside) = KeysFile::open(keys_path);
        let mut engines = Self {
            control,
            serving,
            at_work,
            own_port,
            keys: file,
            keys_not_saved: false,
            keys_set_aside,
            used: Vec::new(),
            places: Vec::new(),
            found: Found::new(),
            waiting: None,
            lookups: 0,
            error: None,
            is_shown: false,
        };
        for SavedEngine { address, name } in saved {
            let Ok(address) = Address::read(address) else { continue };
            if engines.used.len() < MOST_ENGINES && !engines.is_used(&address) {
                let is_fit = !is_blank(name.chars()) && !name.chars().any(is_unfit);
                let key = keys.remove(&address.to_string());
                engines.push(address, is_fit.then(|| name.clone()), key);
            }
        }
        engines
    }

    /// Has the engines followed, and looks for others once.
    pub fn begin(&self) {
        self.control.set_own_port(self.own_port);
        self.follow();
        self.control.look(false);
    }

    /// The app's endpoint has another port, or is to have it.
    pub fn set_own_port(&mut self, own_port: u16) {
        if self.own_port != own_port {
            self.own_port = own_port;
            self.control.set_own_port(own_port);
        }
    }

    /// What the settings are to have.
    pub fn saved(&self) -> Vec<SavedEngine> {
        let saved = |engine: &Used| SavedEngine {
            address: engine.address.to_string(),
            name: engine.name.clone(),
        };
        self.used.iter().map(saved).collect()
    }

    /// Uses the engine at this address, or says why not. A name is looked up before that. It takes
    /// the place of one that is being looked up.
    pub fn add(&mut self, typed: &str, key: &str) {
        self.waiting = None;
        self.error = self.try_to_add(typed, key).err();
    }

    /// Uses one that was found. Any other address is one to add.
    pub fn use_found(&mut self, address: &str) {
        let mut places = self.found.iter().map(|(place, ..)| place);
        let Some(place) = places.find(|place| place.to_string() == address).cloned() else {
            return self.add(address, "");
        };
        let checked = self.check(&place);
        self.error = checked.map(|()| self.put_to_use(place, None)).err();
    }

    fn try_to_add(&mut self, typed: &str, key: &str) -> Result<(), EngineError> {
        let address = Address::read(typed).map_err(|problem| match problem {
            AddressProblem::NotAnAddress => EngineError::NotAnAddress,
            AddressProblem::NotAtHome => EngineError::NotAtHome,
        })?;
        let key = read_key(key)?;
        self.check(&address)?;
        if address.has_to_be_looked_up() {
            self.lookups += 1;
            let lookup = LookupId(self.lookups);
            self.control.trace(lookup, address.clone());
            self.waiting = Some(Waiting { lookup, address, key, since: Instant::now() });
        } else {
            self.put_to_use(address, key);
        }
        Ok(())
    }

    fn check(&self, address: &Address) -> Result<(), EngineError> {
        if self.is_own(address) {
            return Err(EngineError::OwnAddress);
        }
        if self.is_used(address) {
            return Err(EngineError::AlreadyUsed);
        }
        if self.used.len() >= MOST_ENGINES {
            return Err(EngineError::TooMany);
        }
        Ok(())
    }

    /// Adds the one that waits, now that it is known where its name leads. One that leads nowhere
    /// may be of a computer that is off.
    fn traced(&mut self, waiting: Waiting, leads: Leads) -> Result<(), EngineError> {
        let Waiting { address, key, .. } = waiting;
        match leads {
            Leads::Elsewhere => return Err(EngineError::NotAtHome),
            Leads::Here if address.port() == self.own_port => return Err(EngineError::OwnAddress),
            Leads::Here | Leads::Home | Leads::Nowhere => {}
        }
        self.check(&address)?; // much can have happened since it began
        self.put_to_use(address, key);
        Ok(())
    }

    fn put_to_use(&mut self, address: Address, key: Option<Key>) {
        let found = self.found.iter().find(|(place, ..)| place.is_same_place(&address));
        let name = found.map(|(_, kind, _)| name_of(*kind, &address));
        self.push(address, name, key);
        self.changed();
    }

    fn push(&mut self, address: Address, name: Option<String>, key: Option<Key>) {
        let id = self.id_at(&address);
        let name = name.unwrap_or_else(|| name_of(Kind::Other, &address));
        self.used.push(Used {
            id,
            address,
            name,
            key,
            is_refused: false,
            refused_keys: 0,
            said: None,
        });
    }

    fn id_at(&mut self, address: &Address) -> EngineId {
        let known = self.places.iter().position(|place| place.is_same_place(address));
        let at = known.unwrap_or_else(|| {
            self.places.push(address.clone());
            self.places.len() - 1
        });
        EngineId(1 + at as u32)
    }

    /// Forgets the engine, which goes on.
    pub fn remove(&mut self, id: EngineId) {
        let Some(at) = self.used.iter().position(|engine| engine.id == id) else { return };
        self.used.remove(at);
        // There is room again, or it was this one that is in the list already.
        self.error.take_if(|error| {
            matches!(error, EngineError::TooMany | EngineError::AlreadyUsed)
        });
        self.changed();
        if self.is_shown {
            self.control.look(true); // it is one of the others now
        }
    }

    /// An empty key takes away the one that there is.
    pub fn set_key(&mut self, id: EngineId, key: &str) {
        self.error = None;
        let Some(engine) = self.used.iter_mut().find(|engine| engine.id == id) else { return };
        match read_key(key) {
            // Nobody would ask it again about the same one.
            Ok(key) if engine.is_refused && engine.key == key => engine.refused_keys += 1,
            Ok(key) => {
                engine.key = key;
                engine.is_refused = false;
                self.changed();
            }
            Err(error) => self.error = Some(error),
        }
    }

    /// Whether the page with the engines is on the screen. Others are looked for while it is.
    pub fn show(&mut self, is_shown: bool) {
        if self.is_shown == is_shown {
            return;
        }
        self.is_shown = is_shown;
        if is_shown {
            self.control.look(true);
        } else {
            self.control.stop_looking();
        }
    }

    pub fn clear_error(&mut self) {
        self.error = None;
    }

    /// Adds nothing that is still being looked up, whatever is told of it later.
    pub fn cancel_adding(&mut self) {
        self.waiting = None;
        self.error = None;
    }

    /// Takes in what who follows the engines says.
    pub fn hear(&mut self, news: News) {
        match news {
            News::Heard { id, result } => {
                // Of one that was removed it can still be on its way.
                let Some(engine) = self.used.iter_mut().find(|engine| engine.id == id) else {
                    return;
                };
                match &result {
                    Ok((kind, _)) => {
                        engine.name = name_of(*kind, &engine.address);
                        engine.is_refused = false;
                    }
                    Err(Silent::KeyRefused) if !engine.is_refused => {
                        engine.is_refused = true;
                        engine.refused_keys += 1;
                    }
                    Err(_) => {}
                }
                engine.said = Some(result);
                self.serve();
            }
            News::Found(found) => self.found = found,
            News::Traced { lookup, leads } => {
                if let Some(waiting) = self.waiting.take_if(|waiting| waiting.lookup == lookup) {
                    self.error = self.traced(waiting, leads).err();
                }
            }
        }
    }

    /// Adds the one that waits also if nobody ever says where its name leads.
    pub fn wait_no_longer(&mut self, now: Instant) {
        let is_over = |waiting: &mut Waiting| now >= waiting.since + TOLD_WITHIN;
        if let Some(waiting) = self.waiting.take_if(is_over) {
            self.error = self.traced(waiting, Leads::Nowhere).err();
        }
    }

    /// Notes which of them have something to do.
    pub fn set_at_work(&self, is_at_work: impl Fn(EngineId) -> bool) {
        let engines = self.used.iter().map(|engine| engine.id);
        self.at_work.set(engines.filter(|id| is_at_work(*id)).collect());
    }

    pub fn entries(&self) -> Vec<EngineEntry> {
        let entry = |engine: &Used| {
            let (running, models) = match &engine.said {
                Some(Ok((_, models))) => (EngineRunning::Running, &models[..]),
                Some(Err(Silent::NeedsKey | Silent::KeyRefused)) => {
                    (EngineRunning::NeedsKey { refused_keys: engine.refused_keys }, &[][..])
                }
                Some(Err(_)) | None => (EngineRunning::NotRunning, &[][..]),
            };
            EngineEntry {
                id: engine.id,
                name: engine.name.clone(),
                address: engine.address.to_string(),
                running,
                models: models.iter().map(|model| (model.name.clone(), shown(model))).collect(),
            }
        };
        self.used.iter().map(entry).collect()
    }

    /// Those that are not used. What is told of the own port is from before it was that.
    pub fn found(&self) -> Vec<FoundEngine> {
        let is_other = |address: &Address| !self.is_used(address) && !self.is_own(address);
        let others = self.found.iter().filter(|(address, ..)| is_other(address));
        let found = others.map(|(address, kind, models)| FoundEngine {
            address: address.to_string(),
            name: name_of(*kind, address),
            models: *models,
        });
        found.collect()
    }

    pub fn error(&self) -> Option<EngineError> {
        self.error
    }

    pub fn is_adding(&self) -> bool {
        self.waiting.is_some()
    }

    pub fn notices(&self) -> impl Iterator<Item = Notice> + use<> {
        let not_saved = self.keys_not_saved.then_some(Notice::EngineKeysNotSaved);
        let set_aside = self.keys_set_aside.clone();
        let set_aside = set_aside.map(|path| Notice::EngineKeysSetAside { path });
        not_saved.into_iter().chain(set_aside)
    }

    /// Whether it is certain to be the app's own, whatever a name leads to.
    fn is_own(&self, address: &Address) -> bool {
        address.is_here() && address.port() == self.own_port
    }

    fn is_used(&self, address: &Address) -> bool {
        self.used.iter().any(|engine| engine.address.is_same_place(address))
    }

    /// After every change of which engines are used, and with which keys. These stay as they are
    /// here if they cannot be written.
    fn changed(&mut self) {
        self.serve();
        self.follow();
        let keys = self.used.iter().filter_map(|engine| {
            Some((engine.address.to_string(), engine.key.clone()?))
        });
        self.keys_not_saved = self.keys.keep(Keys(keys.collect())).is_err();
    }

    fn follow(&self) {
        let engine = |used: &Used| (used.id, used.address.clone(), used.key.clone());
        self.control.follow(self.used.iter().map(engine).collect());
    }

    /// Writes the proxy's table: those that answered last.
    fn serve(&self) {
        let served = self.used.iter().filter_map(|engine| {
            let Some(Ok((kind, models))) = &engine.said else { return None };
            Some(ServedEngine {
                id: engine.id,
                address: engine.address.clone(),
                key: engine.key.clone(),
                kind: *kind,
                models: models.clone(),
            })
        });
        self.serving.set(served.collect());
    }
}

/// `None`: there is none.
fn read_key(typed: &str) -> Result<Option<Key>, EngineError> {
    match typed.trim() {
        "" => Ok(None),
        typed => Key::new(typed).map(Some).ok_or(EngineError::NotAKey),
    }
}

fn name_of(kind: Kind, address: &Address) -> String {
    match kind {
        Kind::LlamaCpp => "llama.cpp".into(),
        Kind::Ollama => "Ollama".into(),
        Kind::LmStudio => "LM Studio".into(),
        Kind::Vllm => "vLLM".into(),
        Kind::Other => format!("Engine on port {}", address.port()),
    }
}

fn shown(model: &Listed) -> ModelShown {
    match model.loaded {
        _ if model.is_embedding => ModelShown::Embeddings,
        Loaded::Yes => ModelShown::Loaded,
        Loaded::No => ModelShown::NotLoaded,
        Loaded::Unknown => ModelShown::OnlyForYou,
    }
}
