//! `networks.json`: the networks this machine has joined, with their codes. It is a file of its own
//! so that the settings can be shown to somebody without the codes.

use std::collections::HashSet;
use std::fmt;
use std::io;

use mesh_net::{InviteCode, NetworkId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::invitation::mended;
use crate::private_file::{self, Contents};

/// The name of a network whose own is of no use.
const NAMELESS: &str = "Network";

/// A network, with the name that this machine's owner gave it.
#[derive(Clone, Debug)]
pub struct Saved {
    pub name: String,
    pub code: InviteCode,
}

#[derive(Clone, Debug, Default)]
pub struct NetworksFile {
    /// The one that is shown.
    pub chosen: Option<NetworkId>,
    /// In the order of the list, each once.
    pub networks: Vec<Saved>,
}

pub type Loaded = private_file::Loaded<NetworksFile>;
pub type Store = private_file::Store<NetworksFile>;

/// The file as it is written. No `Debug`: it holds the codes.
#[derive(Serialize)]
struct Written<'a> {
    chosen: Option<String>,
    networks: Vec<WrittenNetwork<'a>>,
}

#[derive(Serialize)]
struct WrittenNetwork<'a> {
    name: &'a str,
    code: String,
}

/// The file as it is read. What can be done without is taken as it comes.
#[derive(Deserialize)]
struct Found {
    #[serde(default)]
    chosen: Value,
    networks: Vec<FoundNetwork>,
}

#[derive(Deserialize)]
struct FoundNetwork {
    #[serde(default)]
    name: Value,
    code: String,
}

/// Why the file cannot be used. Says nothing of what is in it: that can be a code.
enum Unusable {
    NotNetworks { line: usize, column: usize },
    /// Counted from 1, like the next.
    BadCode(usize),
    Twice(usize),
}

impl fmt::Display for Unusable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotNetworks { line, column } => {
                write!(f, "it is no list of networks, as line {line}, column {column} shows")
            }
            Self::BadCode(number) => write!(f, "the code of network {number} is wrong"),
            Self::Twice(number) => write!(f, "network {number} is there twice"),
        }
    }
}

impl NetworksFile {
    fn from_json(bytes: &[u8]) -> Result<Self, Unusable> {
        // The error's own text would repeat what it stumbled over.
        let found: Found = serde_json::from_slice(bytes)
            .map_err(|e| Unusable::NotNetworks { line: e.line(), column: e.column() })?;

        let (mut ids, mut networks) = (HashSet::new(), Vec::new());
        for (number, FoundNetwork { name, code }) in (1..).zip(found.networks) {
            let code = InviteCode::parse(&code).map_err(|_| Unusable::BadCode(number))?;
            if !ids.insert(code.network_id()) {
                return Err(Unusable::Twice(number));
            }
            let name = Some(mended(name.as_str().unwrap_or_default()));
            let name = name.filter(|name| !name.is_empty()).unwrap_or_else(|| NAMELESS.into());
            networks.push(Saved { name, code });
        }
        let chosen = found.chosen.as_str().and_then(|id| id.parse().ok());
        Ok(Self { chosen: chosen.filter(|id| ids.contains(id)), networks })
    }
}

impl Contents for NetworksFile {
    const PART: &'static str = "networks";

    fn read(bytes: &[u8]) -> Result<Self, String> {
        Self::from_json(bytes).map_err(|why| why.to_string())
    }

    fn written(&self) -> io::Result<Vec<u8>> {
        let networks = self.networks.iter();
        let networks = networks
            .map(|Saved { name, code }| WrittenNetwork { name, code: code.to_string() })
            .collect();
        let chosen = self.chosen.map(|id| id.to_string());
        Ok(serde_json::to_vec_pretty(&Written { chosen, networks })?)
    }

    fn is_same(&self, other: &Self) -> bool {
        let of = |file: &Self| {
            let of_one = |Saved { name, code }: &Saved| (name.clone(), code.network_id());
            file.networks.iter().map(of_one).collect::<Vec<_>>()
        };
        self.chosen == other.chosen && of(self) == of(other)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use serde_json::json;
    use tempfile::{TempDir, tempdir};

    use super::*;
    use crate::network::invitation::{network_name, split};

    const CODE: &str = "0400-20G3-0G2G-C1R8-1450-P30D-1R7M-WRRP";

    fn network(name: &str) -> Saved {
        Saved { name: name.into(), code: InviteCode::generate() }
    }

    fn folder_with(content: impl AsRef<[u8]>) -> (TempDir, PathBuf) {
        let dir = tempdir().unwrap();
        let path = dir.path().join("networks.json");
        fs::write(&path, content).unwrap();
        (dir, path)
    }

    /// What is compared of a network. `assert!` with it: a failure must not print a code.
    fn all_of(file: &NetworksFile) -> (Option<NetworkId>, Vec<(String, String)>) {
        let of = |saved: &Saved| (saved.name.clone(), saved.code.to_string());
        (file.chosen, file.networks.iter().map(of).collect())
    }

    #[track_caller]
    fn read(path: &Path) -> NetworksFile {
        match NetworksFile::load_from(path) {
            Loaded::Read(file) => file,
            other => panic!("{other:?}"),
        }
    }

    #[track_caller]
    fn read_text(content: impl AsRef<[u8]>) -> NetworksFile {
        let (_dir, path) = folder_with(content);
        read(&path)
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let name = |entry: io::Result<fs::DirEntry>| entry.unwrap().file_name();
        let names = fs::read_dir(dir).unwrap().map(name);
        let mut names: Vec<_> = names.map(|name| name.into_string().unwrap()).collect();
        names.sort();
        names
    }

    #[test]
    fn a_round_trip_keeps_the_order_and_the_choice() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nested").join("networks.json");
        // Nine: how many may be joined is not the file's to say.
        let networks: Vec<_> = (1..=9).rev().map(|n| network(&format!("Net \"{n}\": é"))).collect();
        let chosen = Some(networks[3].code.network_id());
        let mut file = NetworksFile { chosen, networks };
        file.save_to(&path).unwrap();
        assert!(all_of(&read(&path)) == all_of(&file));
        // Over an existing file, and what an interrupted save has left.
        fs::write(path.with_file_name("networks.json.tmp"), "half a fi").unwrap();
        file.networks.swap(0, 5);
        file.chosen = None;
        file.save_to(&path).unwrap();
        assert!(all_of(&read(&path)) == all_of(&file));
        assert_eq!(names_in(path.parent().unwrap()), ["networks.json"]);
    }

    #[test]
    fn a_missing_file_is_no_failure() {
        let dir = tempdir().unwrap();
        let loaded = NetworksFile::load_from(&dir.path().join("none").join("networks.json"));
        assert!(matches!(loaded, Loaded::Missing), "{loaded:?}");
    }

    /// The content is still there under the other name, and the reason does not give a code away.
    #[track_caller]
    fn assert_set_aside(content: &[u8]) {
        let (dir, path) = folder_with(content);
        let why = NetworksFile::look(&path).expect("a file").map(drop).unwrap_err();
        assert_no_code(&why);
        let loaded = NetworksFile::load_from(&path);
        let Loaded::SetAside { kept_as } = loaded else { panic!("{loaded:?}") };
        assert_eq!(kept_as, dir.path().join("networks.json.bad"));
        assert_eq!(names_in(dir.path()), ["networks.json.bad"]);
        assert!(fs::read(kept_as).unwrap() == content);
    }

    #[track_caller]
    fn assert_no_code(text: &str) {
        for group in CODE.split('-') {
            assert!(!text.contains(group), "a part of a code is in it");
        }
    }

    #[test]
    fn an_unusable_file_is_set_aside() {
        let one = json!({ "name": "a", "code": CODE });
        let mistyped = CODE.replace("20G3", "20G4");
        for content in [
            json!({ "networks": [{ "name": "a", "code": mistyped }] }),
            json!({ "networks": [{ "name": "a", "code": format!("{CODE}!") }] }),
            json!({ "networks": [{ "name": "a" }] }),
            json!({ "networks": [one, { "name": "b", "code": CODE.to_lowercase() }] }),
            // Where serde's own words would quote the code.
            json!({ "networks": CODE }),
            json!({ "networks": [CODE] }),
            json!(CODE),
            json!({ "chosen": null }),
        ] {
            assert_set_aside(content.to_string().as_bytes());
        }
        assert_set_aside(b"{ not json");
        assert_set_aside(b"");
        assert_set_aside(b"\xFF\xFE\0");
        assert_set_aside(format!(r#"{{ "networks": [{{ "code": {CODE} }}] }}"#).as_bytes());
    }

    #[test]
    fn a_file_of_absurd_size_is_set_aside_unread() {
        let mut content = json!({ "networks": [] }).to_string();
        content += &" ".repeat(1024 * 1024 - content.len());
        assert!(read_text(&content).networks.is_empty());
        assert_set_aside((content + " ").as_bytes());
    }

    #[test]
    fn a_file_that_cannot_be_read_is_set_aside() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("networks.json");
        fs::create_dir(&path).unwrap();
        let loaded = NetworksFile::load_from(&path);
        assert!(matches!(loaded, Loaded::SetAside { .. }), "{loaded:?}");
        assert_eq!(names_in(dir.path()), ["networks.json.bad"]);
    }

    #[test]
    fn what_can_be_done_without_costs_nobody_the_codes() {
        let code = || InviteCode::generate().to_string();
        let long = "é".repeat(50);
        let odd = [json!(" a\u{0}b\u{202E}\n"), json!(long), json!(" \n"), json!(7), json!(null)];
        let mut networks: Vec<_> =
            odd.iter().map(|name| json!({ "name": name, "code": code(), "colour": [1] })).collect();
        networks.push(json!({ "code": code() }));
        for chosen in [json!("0123456789abcdef"), json!("x"), json!(3), json!(null)] {
            let content = json!({ "chosen": chosen, "networks": networks, "version": { "a": 2 } });
            let file = read_text(content.to_string());
            assert_eq!(file.chosen, None);
            let names: Vec<_> = file.networks.iter().map(|saved| saved.name.as_str()).collect();
            assert_eq!(names, ["ab", &long[..80], "Network", "Network", "Network", "Network"]);
        }
    }

    #[test]
    fn a_save_that_fails_leaves_no_temporary_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("networks.json");
        // A file cannot take the place of a folder with something in it.
        fs::create_dir_all(path.join("something")).unwrap();
        let file = NetworksFile { chosen: None, networks: vec![network("a")] };
        file.save_to(&path).unwrap_err();
        assert_eq!(names_in(dir.path()), ["networks.json"]);
    }

    #[test]
    fn debug_output_has_no_part_of_a_code() {
        let networks = vec![Saved { name: "a".into(), code: InviteCode::parse(CODE).unwrap() }];
        let chosen = Some(networks[0].code.network_id());
        let loaded = Loaded::Read(NetworksFile { chosen, networks });
        assert_no_code(&format!("{loaded:?} {loaded:#?}"));
    }

    #[test]
    fn a_name_that_holds_a_code_is_not_taken_from_the_file_or_printed() {
        let [a, b] = [
            "05J6-ASK7-D1MP-MTVC-DNQ6-YW3H-E9SP-NF5F",
            "074C-KJPB-SK6W-XKYG-T79D-7N6N-TVBH-FKRQ",
        ];
        InviteCode::parse(a).unwrap();
        InviteCode::parse(b).unwrap();
        for pasted in [
            format!("{a}\nWork: {b}"),
            format!("Friends: {a}\nWork: {b}"),
            format!("{a}: Friends"),
            format!("{a}:"),
            a.into(),
        ] {
            let content = json!({ "networks": [{ "name": pasted, "code": CODE }] });
            let mut file = read_text(content.to_string());
            assert!(file.networks[0].name == "Network");
            // The other two ways to a name.
            for name in [split(&pasted).0, network_name(&pasted).ok()].into_iter().flatten() {
                file.networks.push(Saved { name, code: InviteCode::parse(CODE).unwrap() });
            }
            let printed = format!("{file:?} {file:#?} {:?}", file.networks[0]);
            for group in [a, b, CODE].into_iter().flat_map(|code| code.split('-')) {
                assert!(!printed.contains(group), "a part of a code is in it");
            }
        }
    }

    #[test]
    fn a_file_that_is_set_aside_replaces_no_older_one() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("networks.json");
        let set_aside = |content: &str| {
            fs::write(&path, content).unwrap();
            match NetworksFile::load_from(&path) {
                Loaded::SetAside { kept_as } => kept_as.file_name().unwrap().to_owned(),
                other => panic!("{other:?}"),
            }
        };
        let names = ["", "2", "3", "4", "5", "6", "7", "8", "9"];
        let names = names.map(|number| format!("networks.json.bad{number}"));
        for name in &names {
            assert_eq!(set_aside(name), name.as_str());
        }
        assert_eq!(names_in(dir.path()), names);
        // There is an end to it. A gap is used first.
        assert_eq!(set_aside("a tenth"), "networks.json.bad9");
        fs::remove_file(dir.path().join("networks.json.bad4")).unwrap();
        assert_eq!(set_aside("an eleventh"), "networks.json.bad4");
        let content = |name: &str| fs::read_to_string(dir.path().join(name)).unwrap();
        assert_eq!(content("networks.json.bad9"), "a tenth");
        for name in names.iter().filter(|name| !name.ends_with(['4', '9'])) {
            assert_eq!(&content(name), name);
        }
    }

    fn of(networks: &[Saved]) -> NetworksFile {
        NetworksFile { chosen: None, networks: networks.to_vec() }
    }

    fn store(dir: &TempDir) -> Store {
        Store::open(dir.path().join("networks.json")).0
    }

    #[test]
    fn a_store_saves_over_what_it_has_read_or_written() {
        let dir = tempdir().unwrap();
        let (a, b) = (network("a"), network("b"));
        let mut first = store(&dir);
        first.save(of(&[a.clone()])).unwrap();
        first.save(of(&[a.clone(), b.clone()])).unwrap();
        drop(first);
        let mut second = store(&dir);
        second.save(of(&[b.clone()])).unwrap();
        assert!(all_of(&read(second.path())) == all_of(&of(&[b])));
        // One whose name had to be mended is still the same file.
        let content = json!({ "networks": [{ "name": " a\n", "code": CODE }] }).to_string();
        fs::write(second.path(), content).unwrap();
        let mut third = store(&dir);
        third.save(of(&[a])).unwrap();
    }

    #[test]
    fn two_stores_never_write_over_each_other() {
        let dir = tempdir().unwrap();
        let (a, b) = (network("a"), network("b"));
        // Both began without a file.
        let (mut first, mut second) = (store(&dir), store(&dir));
        first.save(of(&[a.clone()])).unwrap();
        second.save(of(&[b.clone()])).unwrap_err();
        assert!(all_of(&read(first.path())) == all_of(&of(&[a.clone()])));
        // Both know it, and then one changes it. A name alone is a change too.
        let Loaded::Read(_) = second.load() else { panic!("there is a file") };
        let renamed = Saved { name: "c".into(), ..a };
        second.save(of(&[renamed.clone()])).unwrap();
        first.save(of(&[b])).unwrap_err();
        assert!(all_of(&read(first.path())) == all_of(&of(&[renamed.clone()])));
        let chosen = Some(renamed.code.network_id());
        second.save(NetworksFile { chosen, networks: vec![renamed] }).unwrap();
    }

    #[test]
    fn a_file_that_is_gone_is_written_again() {
        let dir = tempdir().unwrap();
        let (a, b) = (network("a"), network("b"));
        let mut store = store(&dir);
        store.save(of(&[a.clone()])).unwrap();
        fs::remove_file(store.path()).unwrap();
        store.save(of(&[a.clone(), b.clone()])).unwrap();
        assert!(all_of(&read(store.path())) == all_of(&of(&[a, b])));
    }

    #[test]
    fn a_store_writes_where_an_unusable_file_was_that_was_moved_away() {
        let (dir, path) = folder_with("{ not json");
        let (mut store, loaded) = Store::open(path);
        assert!(matches!(loaded, Loaded::SetAside { .. }), "{loaded:?}");
        store.save(of(&[network("a")])).unwrap();
        assert_eq!(names_in(dir.path()), ["networks.json", "networks.json.bad"]);
    }

    #[cfg(windows)]
    #[test]
    fn an_unusable_file_that_cannot_be_moved_stays_as_it_is() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        let (dir, path) = folder_with("{ not json");
        let mut options = fs::File::options();
        let held = options.read(true).share_mode(FILE_SHARE_READ).open(&path).unwrap();
        let (mut store, loaded) = Store::open(path.clone());
        let Loaded::SetAside { kept_as } = loaded else { panic!("{loaded:?}") };
        assert_eq!(kept_as, path);
        drop(held);
        store.save(of(&[network("a")])).unwrap_err();
        assert_eq!(names_in(dir.path()), ["networks.json"]);
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ not json");
    }
}
