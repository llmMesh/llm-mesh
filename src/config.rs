//! Per-user configuration: where it lives on disk, its defaults, and loading and saving it.

use std::ffi::OsString;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::app_name;

const DEFAULT_PORT: u16 = 4010;

/// What an older version had in the file besides is not read, and is gone with the next write.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub display_name: String,
    pub port: u16,
    /// Whether this machine answers for its networks.
    #[serde(default = "on")]
    pub sharing: bool,
    /// Whether to ask the router to open a port.
    #[serde(default = "on")]
    pub port_mapping: bool,
    /// Whether to ask GitHub for a newer release once a day.
    #[serde(default = "on")]
    pub look_for_updates: bool,
    /// The version that failed to run or to start, not offered in the line again.
    #[serde(default)]
    pub failed_update: Option<String>,
    /// Whether the endpoint also listens on the LAN.
    #[serde(default)]
    pub lan: bool,
    /// In the order of the list. Their keys are in a file of their own.
    #[serde(default, deserialize_with = "usable_engines")]
    pub engines: Vec<SavedEngine>,
}

/// An engine that the user uses.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedEngine {
    pub address: String,
    /// What it was called when it last answered.
    #[serde(default)]
    pub name: String,
}

/// One that is not as it should be costs neither the others nor the rest of the settings.
fn usable_engines<'de, D: Deserializer<'de>>(json: D) -> Result<Vec<SavedEngine>, D::Error> {
    let Value::Array(engines) = Value::deserialize(json)? else { return Ok(Vec::new()) };
    Ok(engines.into_iter().filter_map(|engine| serde_json::from_value(engine).ok()).collect())
}

/// What a switch is while the file, from an older version, does not have it.
fn on() -> bool {
    true
}

/// What was found where the config file should be.
#[derive(Clone, Debug, PartialEq)]
pub enum Loaded {
    Config(Config),
    /// There is no file.
    FirstRun,
    /// The file was unusable. This is first run too.
    SetAside { kept_as: PathBuf },
}

/// `$LLM_MESH_CONFIG_DIR`, else `%APPDATA%\LLM Mesh` on Windows, else
/// `$XDG_CONFIG_HOME/llm-mesh` or `~/.config/llm-mesh`. In the working directory when the system
/// reports no per-user folder.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os(app_name::CONFIG_DIR_ENV).filter(|d| !d.is_empty()) {
        return dir.into();
    }
    let name = if cfg!(windows) { app_name::DIR_WINDOWS } else { app_name::DIR_UNIX };
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join(name)
}

/// `path` with `suffix` added after its full file name (`config.json` -> `config.json.bad`).
pub fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(suffix);
    name.into()
}

/// Where to keep an unusable file. What an older one holds cannot be had again, so that is only
/// replaced when nine are there.
pub fn free_name(path: &Path) -> PathBuf {
    let numbers = ["", "2", "3", "4", "5", "6", "7", "8", "9"];
    let mut names = numbers.map(|number| with_suffix(path, &format!(".bad{number}"))).into_iter();
    let last = names.next_back().expect("nine names");
    let is_free = |name: &PathBuf| {
        std::fs::symlink_metadata(name).is_err_and(|e| e.kind() == ErrorKind::NotFound)
    };
    names.find(is_free).unwrap_or(last)
}

/// Renames an unusable file to `bad`, in place of what is there, and logs why, for the `part` of
/// the program that it belongs to. Returns where it is now: a file that cannot be renamed is still
/// where it was.
pub fn set_aside(
    part: &str,
    path: &Path,
    bad: PathBuf,
    reason: &dyn std::fmt::Display,
) -> PathBuf {
    eprintln!("{part}: cannot use {}: {reason}", path.display());
    match std::fs::rename(path, &bad) {
        Ok(()) => bad,
        Err(e) => {
            eprintln!("{part}: cannot move it to {}: {e}", bad.display());
            path.into()
        }
    }
}

impl Config {
    pub fn defaults() -> Config {
        Config {
            display_name: std::env::var("USERNAME")
                .or_else(|_| std::env::var("USER"))
                .unwrap_or_default(),
            port: DEFAULT_PORT,
            sharing: true,
            port_mapping: true,
            look_for_updates: true,
            failed_update: None,
            engines: Vec::new(),
            lan: false,
        }
    }

    /// An unusable file (unreadable or not valid config JSON) is renamed to a [`free_name`], so
    /// the next save does not destroy it.
    pub fn load_from(path: &Path) -> Loaded {
        let unusable = |reason: &dyn std::fmt::Display| {
            Loaded::SetAside { kept_as: set_aside("config", path, free_name(path), reason) }
        };
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Loaded::FirstRun,
            Err(e) => return unusable(&e),
        };
        match serde_json::from_slice(&bytes) {
            Ok(config) => Loaded::Config(config),
            Err(e) => unusable(&e),
        }
    }

    /// Creates missing parent folders. Writes a temp file beside the target and renames it
    /// over, so an interrupted save never leaves a half-written config.
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_vec_pretty(self)?;
        let tmp = with_suffix(path, ".tmp");
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(&json)?;
        file.sync_all()?;
        drop(file); // close before renaming
        std::fs::rename(&tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_use_port_4010_and_no_engine() {
        let c = Config::defaults();
        assert_eq!((c.port, c.engines), (4010, vec![]));
        assert!(!c.lan);
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("nested").join("config.json");
        let c = Config {
            display_name: "Ada".into(),
            port: 5000,
            sharing: false,
            port_mapping: true,
            look_for_updates: false,
            failed_update: Some("0.3.0".into()),
            engines: vec![SavedEngine { address: "nas:8080".into(), name: "vLLM".into() }],
            lan: true,
        };
        c.save_to(&p).unwrap(); // creates parent folders
        assert_eq!(Config::load_from(&p), Loaded::Config(c));
    }

    fn load(json: &str) -> Loaded {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        std::fs::write(&p, json).unwrap();
        Config::load_from(&p)
    }

    #[test]
    fn an_m1_config_file_still_loads() {
        let json = r#"{
            "display_name": "Ada",
            "port": 5000,
            "model_dir": "D:/gguf",
            "engine_bin": null,
            "last_model": "D:/gguf/a.gguf"
        }"#;
        let expected = Config {
            display_name: "Ada".into(),
            port: 5000,
            sharing: true,
            port_mapping: true,
            look_for_updates: true,
            failed_update: None,
            engines: Vec::new(),
            lan: false,
        };
        assert_eq!(load(json), Loaded::Config(expected));
    }

    #[test]
    fn a_config_from_before_the_lan_switch_has_it_off() {
        let json = r#"{ "display_name": "Ada", "port": 5000, "sharing": true,
            "port_mapping": true, "overflow": false, "look_for_updates": true }"#;
        let Loaded::Config(config) = load(json) else { panic!("{json}") };
        assert!(!config.lan);
        assert!(!Config::defaults().lan);
    }

    #[test]
    fn a_file_of_0_1_0_loads_with_the_update_switch_on() {
        let json = r#"{
            "display_name": "Ada",
            "port": 5000,
            "sharing": true,
            "port_mapping": true,
            "overflow": false,
            "engines": []
        }"#;
        let Loaded::Config(config) = load(json) else { panic!("{json}") };
        assert!(config.look_for_updates);
        assert_eq!(config.failed_update, None);
    }

    #[test]
    fn what_a_config_says_about_networks_is_read() {
        let json = r#"{ "display_name": "Ada", "port": 5000, "sharing": false,
            "port_mapping": false }"#;
        let loaded = load(json);
        let Loaded::Config(c) = loaded else { panic!("{loaded:?}") };
        assert_eq!((c.sharing, c.port_mapping), (false, false));
    }

    /// Up to 0.3.0 a switch said whether members may answer for this machine when it is busy.
    #[test]
    fn a_config_with_the_overflow_switch_loads_and_loses_it_with_the_next_write() {
        for overflow in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let p = dir.path().join("config.json");
            let json = format!(
                r#"{{ "display_name": "Ada", "port": 5000, "overflow": {overflow} }}"#
            );
            std::fs::write(&p, json).unwrap();
            let loaded = Config::load_from(&p);
            let Loaded::Config(c) = loaded else { panic!("{loaded:?}") };
            assert_eq!((&*c.display_name, c.port), ("Ada", 5000));
            c.save_to(&p).unwrap();
            assert!(!std::fs::read_to_string(&p).unwrap().contains("overflow"));
        }
    }

    #[test]
    fn an_engine_of_the_wrong_shape_costs_only_itself() {
        let load_with = |engines: &str| {
            let loaded = load(&format!(
                r#"{{ "display_name": "Ada", "port": 5000, "engines": {engines} }}"#
            ));
            let Loaded::Config(c) = loaded else { panic!("{engines}: {loaded:?}") };
            assert_eq!((&*c.display_name, c.port), ("Ada", 5000));
            c.engines
        };
        let mixed = r#"[7, { "address": "nas:1", "name": "vLLM" }, { "name": "Ollama" }, null,
            { "address": 80 }, { "address": "nas:2", "name": [] }, "nas:3",
            { "address": "nas:4" }]"#;
        let engine = |address: &str, name: &str| SavedEngine {
            address: address.into(),
            name: name.into(),
        };
        assert_eq!(load_with(mixed), [engine("nas:1", "vLLM"), engine("nas:4", "")]);
        for none in ["null", "7", "{}", "\"nas:1\"", "[]"] {
            assert_eq!(load_with(none), [], "{none}");
        }
    }

    #[test]
    fn missing_file_is_first_run() {
        assert_eq!(Config::load_from(Path::new("does/not/exist.json")), Loaded::FirstRun);
    }

    #[test]
    fn corrupt_file_is_kept_aside_and_named() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        std::fs::write(&p, b"{ not json").unwrap();
        let kept_as = dir.path().join("config.json.bad");
        assert_eq!(Config::load_from(&p), Loaded::SetAside { kept_as: kept_as.clone() });
        assert!(kept_as.exists());
        assert!(!p.exists());
    }

    #[test]
    fn a_second_unusable_file_does_not_replace_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        for (content, name) in [("{ one", "config.json.bad"), ("{ two", "config.json.bad2")] {
            std::fs::write(&p, content).unwrap();
            let kept_as = dir.path().join(name);
            assert_eq!(Config::load_from(&p), Loaded::SetAside { kept_as });
        }
        let content = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
        assert_eq!([content("config.json.bad"), content("config.json.bad2")], ["{ one", "{ two"]);
    }

    #[test]
    fn unreadable_file_is_kept_aside_and_named() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        std::fs::create_dir(&p).unwrap(); // reading a directory fails, but not with NotFound
        let kept_as = dir.path().join("config.json.bad");
        assert_eq!(Config::load_from(&p), Loaded::SetAside { kept_as: kept_as.clone() });
        assert!(kept_as.exists());
        assert!(!p.exists());
    }
}
