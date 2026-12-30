//! The LAN as the core keeps it: the key in its file, the cell that the proxy reads, and whether
//! the wide listener is open.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::state::{LanProblem, LanView};
use crate::network::invitation::Hidden;
use crate::private_file::{Contents, Loaded, Store};
use crate::proxy::{Endpoint, LanCell, LanKey, PortProblem};

/// The key as it stands in `lan-key.json`.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SavedKey(LanKey);

#[derive(Serialize)]
struct Written<'a> {
    key: &'a str,
}

#[derive(Deserialize)]
struct Found {
    key: String,
}

impl Contents for SavedKey {
    const PART: &'static str = "lan";

    fn read(bytes: &[u8]) -> Result<Self, String> {
        let found: Found = serde_json::from_slice(bytes).map_err(|e| {
            format!("it is no LAN key, as line {}, column {} shows", e.line(), e.column())
        })?;
        let key = LanKey::parse(&found.key).ok_or_else(|| "its key is wrong".to_owned())?;
        Ok(Self(key))
    }

    fn written(&self) -> io::Result<Vec<u8>> {
        Ok(serde_json::to_vec_pretty(&Written { key: self.0.reveal() })?)
    }

    fn is_same(&self, other: &Self) -> bool {
        self == other
    }
}

/// Whether 127.0.0.1 is still listening after the LAN did not open.
pub struct LanFailure {
    /// `Some` when the narrow listener could not be put back.
    pub loopback: Option<PortProblem>,
}

pub struct Lan {
    store: Store<SavedKey>,
    endpoint: Arc<dyn Endpoint>,
    cell: LanCell,
    key: Option<LanKey>,
    on: bool,
    problem: Option<LanProblem>,
}

impl Lan {
    /// Reads the key file. Nothing is opened before [`Self::open`].
    pub fn new(path: PathBuf, endpoint: Arc<dyn Endpoint>, cell: LanCell) -> Self {
        let (store, loaded) = Store::<SavedKey>::open(path);
        let key = match loaded {
            Loaded::Read(saved) => Some(saved.0),
            Loaded::Missing | Loaded::SetAside { .. } => None,
        };
        Self { store, endpoint, cell, key, on: false, problem: None }
    }

    pub fn is_on(&self) -> bool {
        self.on
    }

    pub fn view(&self, wanted: bool) -> LanView {
        LanView {
            wanted,
            on: self.on,
            key: self.key.as_ref().map(|key| Hidden::new(key.reveal())),
            problem: self.problem,
        }
    }

    /// Makes the key if there is none yet, saves it first, puts it in the cell, and opens the
    /// wide listener. On a failure the LAN stays closed and the key, if it was kept, is out of
    /// the cell.
    pub fn open(&mut self, port: u16) -> Result<(), LanFailure> {
        let key = match &self.key {
            Some(key) => key.clone(),
            None => {
                let key = match LanKey::new() {
                    Ok(key) => key,
                    Err(e) => {
                        eprintln!("lan: cannot make a key: {e}");
                        self.fail(LanProblem::KeyNotSaved);
                        return Err(LanFailure { loopback: None });
                    }
                };
                if self.store.save(SavedKey(key.clone())).is_err() {
                    self.fail(LanProblem::KeyNotSaved);
                    return Err(LanFailure { loopback: None });
                }
                self.key = Some(key.clone());
                key
            }
        };
        self.cell.set(Some(key));
        match self.endpoint.open_lan(port) {
            Ok(()) => {
                self.on = true;
                self.problem = None;
                Ok(())
            }
            Err(failure) => {
                self.fail(LanProblem::Port(failure.lan));
                Err(LanFailure { loopback: failure.loopback })
            }
        }
    }

    /// Empties the cell and closes the wide listener. The key stays. An error says that
    /// 127.0.0.1 could not be put back.
    pub fn close(&mut self) -> Result<(), PortProblem> {
        self.cell.set(None);
        let loopback = self.endpoint.close_lan();
        self.on = false;
        self.problem = None;
        loopback
    }

    /// Replaces the key in the file. The old one stays in the cell until the new one is saved.
    pub fn replace_key(&mut self) {
        let key = match LanKey::new() {
            Ok(key) => key,
            Err(e) => {
                eprintln!("lan: cannot make a key: {e}");
                self.problem = Some(LanProblem::KeyNotSaved);
                return;
            }
        };
        if self.store.save(SavedKey(key.clone())).is_err() {
            self.problem = Some(LanProblem::KeyNotSaved);
            return;
        }
        self.key = Some(key.clone());
        if self.on {
            self.cell.set(Some(key));
        }
        if self.on || self.problem == Some(LanProblem::KeyNotSaved) {
            self.problem = None;
        }
    }

    fn fail(&mut self, problem: LanProblem) {
        self.cell.set(None);
        self.on = false;
        self.problem = Some(problem);
    }
}
