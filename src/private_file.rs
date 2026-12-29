//! Files that hold secrets: only the user can read them, and they are never left half written.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};

use mesh_net::write_private_file;

use crate::config::{free_name, set_aside};

/// Far more than any of these files takes, in bytes.
const SIZE_LIMIT: u64 = 1024 * 1024;

/// What such a file holds.
pub trait Contents: Clone {
    /// The part of the program that it belongs to, for the log.
    const PART: &'static str;

    /// The error says why the file cannot be used, and nothing of what is in it: that can be a
    /// secret.
    fn read(bytes: &[u8]) -> Result<Self, String>;

    /// As it stands in the file.
    fn written(&self) -> io::Result<Vec<u8>>;

    /// Whether both say the same, so that nothing is lost if one is written over the other.
    fn is_same(&self, other: &Self) -> bool;

    /// An unusable file is renamed, so that the next save does not destroy it: to `<name>.bad`, or
    /// to `<name>.bad2` and so on if there is one of that name.
    fn load_from(path: &Path) -> Loaded<Self> {
        match Self::look(path) {
            None => Loaded::Missing,
            Some(Ok(contents)) => Loaded::Read(contents),
            Some(Err(why)) => {
                Loaded::SetAside { kept_as: set_aside(Self::PART, path, free_name(path), &why) }
            }
        }
    }

    /// Reads the file and leaves it as it is, closed again. `None` if there is none.
    fn look(path: &Path) -> Option<Result<Self, String>> {
        let bytes = read(path)?.map_err(|e| e.to_string());
        Some(bytes.and_then(|bytes| Self::read(&bytes)))
    }

    /// Creates missing parent folders. An interrupted save never leaves half a file.
    fn save_to(&self, path: &Path) -> io::Result<()> {
        let bytes = self.written()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        write_private_file(path, &bytes)
    }
}

/// What was found where the file should be.
#[derive(Clone, Debug)]
pub enum Loaded<T> {
    Read(T),
    /// There is no file.
    Missing,
    /// The file was unusable.
    SetAside { kept_as: PathBuf },
}

/// The file as this copy of the app knows it. Another copy may use the same one, and secrets cannot
/// be had again: what this copy has not read or written itself, it never writes over.
pub struct Store<T> {
    path: PathBuf,
    known: Known<T>,
}

/// What was in the file when this copy last read or wrote it.
pub enum Known<T> {
    Contents(T),
    /// There was no file.
    Missing,
    /// Nothing that could be read, and it could not be moved away.
    Unusable,
}

/// The file does not have it. Why is in the log.
#[derive(Debug)]
pub struct NotSaved;

impl<T: Contents> Store<T> {
    /// Reads the file at `path`, as [`Self::load`] does.
    pub fn open(path: PathBuf) -> (Self, Loaded<T>) {
        let mut store = Self { path, known: Known::Missing };
        let loaded = store.load();
        (store, loaded)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn known(&self) -> &Known<T> {
        &self.known
    }

    /// Reads the file, whoever wrote it.
    pub fn load(&mut self) -> Loaded<T> {
        let loaded = T::load_from(&self.path);
        self.known = match &loaded {
            Loaded::Read(contents) => Known::Contents(contents.clone()),
            Loaded::SetAside { kept_as } if *kept_as == self.path => Known::Unusable,
            Loaded::Missing | Loaded::SetAside { .. } => Known::Missing,
        };
        loaded
    }

    /// Writes the file, if it is still as this copy knows it, or gone.
    pub fn save(&mut self, contents: T) -> Result<(), NotSaved> {
        let (part, path) = (T::PART, self.path.display());
        if !self.is_as_known() {
            eprintln!("{part}: {path} is not as this copy of the app left it, and stays so");
            return Err(NotSaved);
        }
        contents.save_to(&self.path).map_err(|e| {
            eprintln!("{part}: cannot save {path}: {e}");
            NotSaved
        })?;
        self.known = Known::Contents(contents);
        Ok(())
    }

    /// Whether the file says something that this copy has not read or written itself. One that cannot be
    /// read at this moment says nothing.
    pub fn was_changed(&self) -> bool {
        T::look(&self.path).is_some_and(|found| found.is_ok()) && !self.is_as_known()
    }

    fn is_as_known(&self) -> bool {
        match (&self.known, T::look(&self.path)) {
            // Whatever was in it, nothing is lost by writing it again.
            (_, None) => true,
            (Known::Contents(known), Some(Ok(found))) => known.is_same(&found),
            _ => false,
        }
    }
}

/// All that is in the file, which is closed again. `None` if there is none, nor a folder that could
/// have it: where a file is in the place of that folder, Windows says that nothing was found, and
/// Linux that this is no folder.
fn read(path: &Path) -> Option<io::Result<Vec<u8>>> {
    match File::open(path) {
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => None,
        file => Some(file.and_then(read_all)),
    }
}

fn read_all(file: File) -> io::Result<Vec<u8>> {
    if file.metadata()?.len() > SIZE_LIMIT {
        let message = format!("it is larger than {SIZE_LIMIT} bytes");
        return Err(io::Error::new(ErrorKind::FileTooLarge, message));
    }
    let mut bytes = Vec::new();
    file.take(SIZE_LIMIT).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Contents for String {
        const PART: &'static str = "a test";

        fn read(bytes: &[u8]) -> Result<Self, String> {
            let text = String::from_utf8(bytes.into()).unwrap();
            if text.starts_with("bad") { Err("it is bad".into()) } else { Ok(text) }
        }

        fn written(&self) -> io::Result<Vec<u8>> {
            Ok(self.clone().into())
        }

        fn is_same(&self, other: &Self) -> bool {
            self == other
        }
    }

    #[test]
    fn a_file_in_the_place_of_the_folder_holds_nothing_to_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let in_the_way = dir.path().join("folder");
        fs::write(&in_the_way, "mine").unwrap();
        let loaded = String::load_from(&in_the_way.join("a.json"));
        assert!(matches!(loaded, Loaded::Missing), "{loaded:?}");
        assert_eq!(fs::read_to_string(&in_the_way).unwrap(), "mine");
    }

    /// Whatever is there by now, for it was not this copy that read or wrote it.
    #[test]
    fn where_an_unusable_file_could_not_be_moved_nothing_is_written_before_it_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.json");
        let mut store = Store { path: path.clone(), known: Known::Unusable };
        for there in ["bad", "good"] {
            fs::write(&path, there).unwrap();
            store.save("new".to_string()).unwrap_err();
            assert_eq!(fs::read_to_string(&path).unwrap(), there);
        }
        fs::remove_file(&path).unwrap();
        store.save("new".to_string()).unwrap();
        store.save("newer".to_string()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "newer");
    }
}
