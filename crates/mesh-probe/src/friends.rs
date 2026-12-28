//! `friends.json` in the folder of `--dir`: what the node is to begin with in the next run, as the app
//! keeps it. No error names the folder.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use mesh_net::{Friend, Kept, Memory, NetworkId, News, write_private_file};

const FILE: &str = "friends.json";
/// In bytes. More than there can be in one that is of any use.
const READ_AT_MOST: u64 = 2 * 1024 * 1024;
/// A new friend is saved at once, and what else changes so often at most.
const SAVE_EVERY: Duration = Duration::from_secs(60);

pub struct Friends {
    dir: PathBuf,
    /// The one of this run. What the file has of others stays.
    network: NetworkId,
    kept: Kept,
    /// The file is of no use and could not be moved away, so nothing is written over it.
    is_unusable: bool,
    /// `kept` is not in the file.
    is_behind: bool,
    last_save: Instant,
}

impl Friends {
    /// Also says what became of the file: `loaded`, `missing`, `set_aside` for one that is of no use and
    /// has another name now, or `unusable` for one that could not be given another.
    pub fn load(dir: &Path, network: NetworkId, now: Instant) -> (Self, &'static str) {
        let read = File::open(dir.join(FILE)).and_then(|file| {
            let mut bytes = Vec::new();
            file.take(READ_AT_MOST).read_to_end(&mut bytes)?;
            Ok(bytes)
        });
        let (kept, what) = match read.map(|bytes| Memory::read(&bytes)) {
            Ok(Ok(memory)) => (memory, "loaded"),
            Err(error) if error.kind() == ErrorKind::NotFound => (Memory::default(), "missing"),
            Ok(Err(_)) | Err(_) => {
                let moved = fs::rename(dir.join(FILE), dir.join(format!("{FILE}.bad")));
                let what = moved.map_or("unusable", |()| "set_aside");
                (Memory::default(), what)
            }
        };
        let mut kept = Kept::from(kept);
        kept.tidy(SystemTime::now());
        let friends = Self {
            dir: dir.into(),
            network,
            kept,
            is_unusable: what == "unusable",
            is_behind: false,
            last_save: now,
        };
        (friends, what)
    }

    /// Its ports and its relay are what the node is to be started with.
    pub fn kept(&self) -> &Memory {
        self.kept.memory()
    }

    /// Those of the network of this run.
    pub fn list(&self) -> &[Friend] {
        let friends = self.kept().networks.get(&self.network);
        friends.map_or(&[], Vec::as_slice)
    }

    /// Takes in what the running node remembers, and saves it if that is due.
    pub fn take_in(&mut self, memory: &Memory, now: Instant) -> io::Result<()> {
        let news = self.kept.take_in(memory, |id| *id == self.network);
        self.is_behind |= news != News::Nothing;
        if news == News::NewFriend || self.is_behind && now >= self.last_save + SAVE_EVERY {
            return self.save(now);
        }
        Ok(())
    }

    /// Saves what the node remembered at its end, see [`Kept::node_ended`]. If it has left the network by
    /// then, nobody of that is kept.
    pub fn end(mut self, memory: &Memory, is_clean: bool) -> io::Result<()> {
        self.kept
            .node_ended(memory, is_clean, |id| *id == self.network);
        // Each run may have a new code.
        let has_left = !memory.networks.contains_key(&self.network);
        self.kept
            .keep_only(|id, friends| !friends.is_empty() && !(has_left && *id == self.network));
        self.save(Instant::now())
    }

    fn save(&mut self, now: Instant) -> io::Result<()> {
        // One that fails is not tried again and again.
        self.last_save = now;
        if self.is_unusable {
            return Err(ErrorKind::InvalidData.into());
        }
        write_private_file(&self.dir.join(FILE), &self.kept().written())?;
        self.is_behind = false;
        Ok(())
    }
}
