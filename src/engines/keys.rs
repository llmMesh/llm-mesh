//! `engine-keys.json`: the keys that engines want to see, by address. It is a file of its own so
//! that the settings can be shown to somebody without the keys.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::PathBuf;

use super::Key;
use crate::private_file::{Contents, Known, Loaded, NotSaved, Store};

/// Keys by the addresses of their engines.
#[derive(Clone, Default, PartialEq)]
pub struct Keys(pub HashMap<String, Key>);

impl Contents for Keys {
    const PART: &'static str = "engines";

    /// What cannot be a key is left out.
    fn read(bytes: &[u8]) -> Result<Self, String> {
        let found: HashMap<String, String> = serde_json::from_slice(bytes).map_err(|e| {
            format!("it is no list of keys, as line {}, column {} shows", e.line(), e.column())
        })?;
        let keys = found.into_iter().filter_map(|(address, key)| Some((address, Key::new(&key)?)));
        Ok(Self(keys.collect()))
    }

    fn written(&self) -> io::Result<Vec<u8>> {
        let keys: BTreeMap<_, _> =
            self.0.iter().map(|(address, key)| (address, key.reveal())).collect();
        Ok(serde_json::to_vec_pretty(&keys)?)
    }

    fn is_same(&self, other: &Self) -> bool {
        self == other
    }
}

pub struct KeysFile(Store<Keys>);

impl KeysFile {
    /// Gives the keys that are in the file at `path`, and where it is now if it was unusable.
    pub fn open(path: PathBuf) -> (Self, Keys, Option<PathBuf>) {
        let (store, loaded) = Store::open(path);
        let (keys, kept_as) = match loaded {
            Loaded::Read(keys) => (keys, None),
            Loaded::Missing => (Keys::default(), None),
            Loaded::SetAside { kept_as } => (Keys::default(), Some(kept_as)),
        };
        (Self(store), keys, kept_as)
    }

    /// Writes these into the file, in place of all that it has. Not if they are what this copy of
    /// the app left there, whatever another one did since, as long as there is a file. Without any
    /// there need not be one.
    pub fn keep(&mut self, keys: Keys) -> Result<(), NotSaved> {
        let is_known = match self.0.known() {
            Known::Contents(known) => *known == keys,
            Known::Missing => keys.0.is_empty(),
            Known::Unusable => false,
        };
        match Keys::look(self.0.path()) {
            None if keys.0.is_empty() => Ok(()),
            Some(_) if is_known => Ok(()),
            _ => self.0.save(keys),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;
    use tempfile::{TempDir, tempdir};

    use super::*;

    const KEY: &str = "filler-key-3141";

    fn folder_with(content: impl AsRef<[u8]>) -> (TempDir, PathBuf) {
        let dir = tempdir().unwrap();
        let path = dir.path().join("engine-keys.json");
        fs::write(&path, content).unwrap();
        (dir, path)
    }

    /// Compared with `assert!`: a failure must not print a key.
    fn keys(keys: &[(&str, &str)]) -> Keys {
        let of = |(address, key): &(&str, &str)| (address.to_string(), Key::new(key).unwrap());
        Keys(keys.iter().map(of).collect())
    }

    #[test]
    fn a_round_trip_keeps_the_keys_and_nothing_else() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nested").join("engine-keys.json");
        let (mut file, found, kept_as) = KeysFile::open(path.clone());
        assert!(found.0.is_empty());
        assert_eq!(kept_as, None);
        file.keep(Keys::default()).unwrap();
        assert!(!path.exists(), "there was nothing to write");
        let two = keys(&[("nas:80", KEY), ("[::1]:80", "\"\\")]);
        file.keep(two.clone()).unwrap();
        let (mut file, found, _) = KeysFile::open(path.clone());
        assert!(found == two);
        file.keep(keys(&[("[::1]:80", "b")])).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains(KEY));
        file.keep(Keys::default()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}");
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn an_unusable_file_is_set_aside_and_no_key_is_told() {
        for content in [
            json!({ "nas:80": [KEY] }).to_string(),
            json!([KEY]).to_string(),
            json!(KEY).to_string(),
            format!(r#"{{ "nas:80": {KEY} }}"#),
            format!(r#"{{ "nas:80": "{KEY}""#),
            String::new(),
            " ".repeat(1024 * 1024 + 1),
        ] {
            let (dir, path) = folder_with(&content);
            let why = Keys::look(&path).expect("a file").map(drop).unwrap_err();
            assert!(!why.contains("3141"));
            let (mut file, _, kept_as) = KeysFile::open(path.clone());
            assert_eq!(kept_as, Some(dir.path().join("engine-keys.json.bad")));
            assert!(fs::read_to_string(kept_as.unwrap()).unwrap() == content);
            let one = keys(&[("nas:80", KEY)]);
            file.keep(one.clone()).unwrap();
            assert!(KeysFile::open(path).1 == one);
        }
    }

    #[test]
    fn what_cannot_be_a_key_costs_nobody_the_others() {
        let content = json!({ "nas:80": "a b", "nas:81": "", "nas:82": KEY }).to_string();
        let (_dir, path) = folder_with(content);
        let (_, found, kept_as) = KeysFile::open(path);
        assert_eq!(kept_as, None);
        assert!(found == keys(&[("nas:82", KEY)]));
    }

    #[test]
    fn two_copies_of_the_app_never_write_over_each_other() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("engine-keys.json");
        let open = || KeysFile::open(path.clone()).0;
        let (one, other) = (keys(&[("nas:80", KEY)]), keys(&[("nas:81", KEY)]));
        let (mut first, mut second) = (open(), open());
        first.keep(one.clone()).unwrap();
        second.keep(other).unwrap_err();
        second.keep(Keys::default()).expect("it never had any there");
        assert!(KeysFile::open(path.clone()).1 == one);
        // One that is gone can be written again.
        fs::remove_file(&path).unwrap();
        second.keep(one).unwrap();
    }

    #[test]
    fn keys_that_the_file_is_known_to_have_are_written_only_if_it_is_gone() {
        let one = keys(&[("nas:80", KEY)]);
        let (_dir, path) = folder_with(json!({ "nas:80": KEY }).to_string());
        let (mut file, ..) = KeysFile::open(path.clone());
        let others = json!({ "nas:81": "another" }).to_string();
        fs::write(&path, &others).unwrap();
        file.keep(one.clone()).expect("nothing changed");
        assert_eq!(fs::read_to_string(&path).unwrap(), others);
        file.keep(Keys::default()).unwrap_err();
        fs::remove_file(&path).unwrap();
        file.keep(one.clone()).unwrap();
        assert!(KeysFile::open(path).1 == one);
    }
}
