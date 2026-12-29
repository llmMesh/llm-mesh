//! What the server's program is asked to do, read from the command line.

use std::ffi::OsString;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// A `&'static str`, so that a refusal can repeat nothing of what was given.
pub type Wrong = &'static str;

/// What the command line asks the server's program to do.
#[derive(Debug, PartialEq, Eq)]
pub struct Asked {
    pub config_dir: Option<PathBuf>,
    pub what: What,
}

#[derive(Debug, PartialEq, Eq)]
pub enum What {
    Run,
    ServiceRun { user: Option<String> },
    Install,
    Remove,
    Version,
    SelfCheck,
    Help,
    Tell(Order),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Order {
    Status,
    Stop,
    Networks,
    Create { name: String },
    Join { name: Option<String>, file: Option<PathBuf> },
    Leave { name: String },
    Invite { name: String },
    Engines,
    AddEngine { address: String, key: KeyFrom },
    RemoveEngine { address: String },
    EngineKey { address: String, key: KeyFrom },
    SetName(String),
    SetPort(u16),
    SetSwitch(Switch, bool),
    Lan(bool),
    LanKey,
    NewLanKey,
}

#[derive(Debug, PartialEq, Eq)]
pub enum KeyFrom {
    None,
    Asked,
    File(PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Switch {
    Sharing,
    RouterPort,
    Overflow,
    Updates,
}

/// The commands, as `help` prints them.
pub const HELP: &str = "\
llm-mesh-server [run]                     runs in the foreground; Ctrl+C stops it
llm-mesh-server status                    endpoint, networks, machines, engines, requests in progress, version
llm-mesh-server stop                      lets the answers in progress finish
llm-mesh-server network list
llm-mesh-server network create NAME       and prints its invitation
llm-mesh-server network join [--name NAME] [--file PATH]
llm-mesh-server network leave NAME
llm-mesh-server network invite NAME       prints the invitation
llm-mesh-server engine list               those used, and those found on this computer
llm-mesh-server engine add ADDRESS [--key | --key-file PATH]
llm-mesh-server engine remove ADDRESS
llm-mesh-server engine key ADDRESS [--key-file PATH]
llm-mesh-server set name NAME
llm-mesh-server set port NUMBER
llm-mesh-server set sharing|router-port|overflow|updates on|off
llm-mesh-server lan on|off|key|new-key
llm-mesh-server service install|remove    Windows only
llm-mesh-server version | help
";

/// The sentence for an invitation given as an argument to `join`.
pub const JOIN_ARGUMENT: &str =
    "Don't put the invitation on the command line: it stays in the history. Run `network join` and paste it.";

/// The sentence for an invitation anywhere else on the command line.
pub const INVITATION_ELSEWHERE: &str =
    "An invitation does not belong on the command line. Run `network join` and paste it.";

const MISSING_COMMAND: &str = "Missing a command. Run `llm-mesh-server help` for the commands.";
const UNKNOWN_COMMAND: &str = "Unknown command. Run `llm-mesh-server help` for the commands.";
const MISSING_ARGUMENT: &str = "Missing an argument. Run `llm-mesh-server help` for the commands.";
const SURPLUS_ARGUMENT: &str =
    "Too many arguments. Run `llm-mesh-server help` for the commands.";
const UNKNOWN_ARGUMENT: &str = "Unknown argument. Run `llm-mesh-server help` for the commands.";
const NOT_TEXT: &str = "An argument is not text that can be shown.";
const BAD_PORT: &str = "The port must be between 1024 and 65535.";
const BAD_SWITCH: &str = "A switch is set to on or off.";
const CONFIG_DIR_TWICE: &str = "--config-dir is given more than once.";
const CONFIG_DIR_MISSING: &str = "--config-dir needs a folder.";

pub fn parse(args: impl Iterator<Item = OsString>) -> Result<Asked, Wrong> {
    let args: Vec<OsString> = args.collect();
    if args.iter().any(|arg| {
        crate::network::invitation::holds_code(arg.to_string_lossy().as_ref())
    }) {
        return Err(if is_join(&args) { JOIN_ARGUMENT } else { INVITATION_ELSEWHERE });
    }
    let (config_dir, args) = with_config_dir(args.into_iter())?;
    let what = parse_what(&args)?;
    Ok(Asked { config_dir, what })
}

/// Whether the command is `network join`, apart from `--config-dir` and its folder.
fn is_join(args: &[OsString]) -> bool {
    let mut args = args.iter();
    let mut first = None;
    let mut second = None;
    while let Some(arg) = args.next() {
        if arg.to_str() == Some("--config-dir") {
            let _ = args.next();
            continue;
        }
        if first.is_none() {
            first = Some(arg);
        } else {
            second = Some(arg);
            break;
        }
    }
    matches!(
        (first.and_then(|arg| arg.to_str()), second.and_then(|arg| arg.to_str())),
        (Some("network"), Some("join"))
    )
}

/// Takes `--config-dir PATH` out of the arguments, wherever it stands.
fn with_config_dir(
    args: impl Iterator<Item = OsString>,
) -> Result<(Option<PathBuf>, Vec<OsString>), Wrong> {
    let mut config_dir = None;
    let mut rest = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg.to_str() == Some("--config-dir") {
            let path = args.next().ok_or(CONFIG_DIR_MISSING)?;
            if config_dir.replace(PathBuf::from(path)).is_some() {
                return Err(CONFIG_DIR_TWICE);
            }
        } else {
            rest.push(arg);
        }
    }
    Ok((config_dir, rest))
}

fn parse_what(args: &[OsString]) -> Result<What, Wrong> {
    let Some(first) = args.first() else {
        return Ok(What::Run);
    };
    let command = text(first)?;
    let rest = &args[1..];
    match command {
        "run" => none(rest).map(|()| What::Run),
        "--self-check" => none(rest).map(|()| What::SelfCheck),
        "version" => none(rest).map(|()| What::Version),
        "help" => none(rest).map(|()| What::Help),
        "status" => none(rest).map(|()| What::Tell(Order::Status)),
        "stop" => none(rest).map(|()| What::Tell(Order::Stop)),
        "service-run" => service_run(rest),
        "service" => one_of(rest, [("install", What::Install), ("remove", What::Remove)]),
        "network" => network(rest),
        "engine" => engine(rest),
        "set" => set(rest),
        "lan" => lan(rest),
        _ => Err(UNKNOWN_COMMAND),
    }
}

fn text(arg: &OsString) -> Result<&str, Wrong> {
    arg.to_str().ok_or(NOT_TEXT)
}

fn none(rest: &[OsString]) -> Result<(), Wrong> {
    let Some(arg) = rest.first() else { return Ok(()) };
    match arg.to_str() {
        Some(arg) if arg.starts_with("--") => Err(UNKNOWN_ARGUMENT),
        _ => Err(SURPLUS_ARGUMENT),
    }
}

fn one_value(rest: &[OsString]) -> Result<&OsString, Wrong> {
    let [value] = rest else {
        return Err(if rest.is_empty() { MISSING_ARGUMENT } else { SURPLUS_ARGUMENT });
    };
    Ok(value)
}

fn one_of<const N: usize>(rest: &[OsString], choices: [(&str, What); N]) -> Result<What, Wrong> {
    let [subcommand] = rest else {
        return Err(if rest.is_empty() { MISSING_COMMAND } else { SURPLUS_ARGUMENT });
    };
    let subcommand = text(subcommand)?;
    choices
        .into_iter()
        .find_map(|(name, what)| (name == subcommand).then_some(what))
        .ok_or(UNKNOWN_COMMAND)
}

fn network(rest: &[OsString]) -> Result<What, Wrong> {
    let Some(subcommand) = rest.first() else {
        return Err(MISSING_COMMAND);
    };
    let subcommand = text(subcommand)?;
    let rest = &rest[1..];
    match subcommand {
        "list" => none(rest).map(|()| What::Tell(Order::Networks)),
        "create" => {
            let name = text(one_value(rest)?)?;
            let name = crate::network::invitation::network_name(name)?;
            Ok(What::Tell(Order::Create { name }))
        }
        "join" => join(rest),
        "leave" => {
            let name = text(one_value(rest)?)?;
            let name = crate::network::invitation::network_name(name)?;
            Ok(What::Tell(Order::Leave { name }))
        }
        "invite" => {
            let name = text(one_value(rest)?)?;
            let name = crate::network::invitation::network_name(name)?;
            Ok(What::Tell(Order::Invite { name }))
        }
        _ => Err(UNKNOWN_COMMAND),
    }
}

fn join(rest: &[OsString]) -> Result<What, Wrong> {
    let (mut name, mut file) = (None, None);
    let mut args = rest.iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--name") => {
                if name.is_some() {
                    return Err(SURPLUS_ARGUMENT);
                }
                let value = args.next().ok_or(MISSING_ARGUMENT)?;
                let value = text(value)?;
                name = Some(crate::network::invitation::network_name(value)?);
            }
            Some("--file") => {
                if file.is_some() {
                    return Err(SURPLUS_ARGUMENT);
                }
                let value = args.next().ok_or(MISSING_ARGUMENT)?;
                file = Some(PathBuf::from(value));
            }
            Some(option) if option.starts_with("--") => return Err(UNKNOWN_ARGUMENT),
            _ => return Err(JOIN_ARGUMENT),
        }
    }
    Ok(What::Tell(Order::Join { name, file }))
}

fn engine(rest: &[OsString]) -> Result<What, Wrong> {
    let Some(subcommand) = rest.first() else {
        return Err(MISSING_COMMAND);
    };
    let subcommand = text(subcommand)?;
    let rest = &rest[1..];
    match subcommand {
        "list" => none(rest).map(|()| What::Tell(Order::Engines)),
        "add" => {
            let (address, rest) = address(rest)?;
            let key = key_option(rest, KeyFrom::None)?;
            Ok(What::Tell(Order::AddEngine { address, key }))
        }
        "remove" => {
            let (address, rest) = address(rest)?;
            none(rest)?;
            Ok(What::Tell(Order::RemoveEngine { address }))
        }
        "key" => {
            let (address, rest) = address(rest)?;
            let key = key_option(rest, KeyFrom::Asked)?;
            Ok(What::Tell(Order::EngineKey { address, key }))
        }
        _ => Err(UNKNOWN_COMMAND),
    }
}

fn address(rest: &[OsString]) -> Result<(String, &[OsString]), Wrong> {
    let Some((first, rest)) = rest.split_first() else {
        return Err(MISSING_ARGUMENT);
    };
    let address = text(first)?;
    if address.starts_with("--") {
        return Err(MISSING_ARGUMENT);
    }
    Ok((address.to_owned(), rest))
}

fn key_option(rest: &[OsString], default: KeyFrom) -> Result<KeyFrom, Wrong> {
    let mut key = default;
    let mut chosen = false;
    let mut args = rest.iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--key") => {
                if chosen {
                    return Err(SURPLUS_ARGUMENT);
                }
                chosen = true;
                key = KeyFrom::Asked;
            }
            Some("--key-file") => {
                if chosen {
                    return Err(SURPLUS_ARGUMENT);
                }
                chosen = true;
                let value = args.next().ok_or(MISSING_ARGUMENT)?;
                key = KeyFrom::File(PathBuf::from(value));
            }
            Some(option) if option.starts_with("--") => return Err(UNKNOWN_ARGUMENT),
            _ => return Err(SURPLUS_ARGUMENT),
        }
    }
    Ok(key)
}

fn set(rest: &[OsString]) -> Result<What, Wrong> {
    let Some(field) = rest.first() else {
        return Err(MISSING_COMMAND);
    };
    let field = text(field)?;
    let rest = &rest[1..];
    match field {
        "name" => {
            let name = text(one_value(rest)?)?.to_owned();
            Ok(What::Tell(Order::SetName(name)))
        }
        "port" => {
            let port = text(one_value(rest)?)?;
            let port: u16 = port.parse().map_err(|_| BAD_PORT)?;
            if port < 1024 {
                return Err(BAD_PORT);
            }
            Ok(What::Tell(Order::SetPort(port)))
        }
        "sharing" | "router-port" | "overflow" | "updates" => {
            let switch = match field {
                "sharing" => Switch::Sharing,
                "router-port" => Switch::RouterPort,
                "overflow" => Switch::Overflow,
                _ => Switch::Updates,
            };
            let value = text(one_value(rest)?)?;
            let on = match value {
                "on" => true,
                "off" => false,
                _ => return Err(BAD_SWITCH),
            };
            Ok(What::Tell(Order::SetSwitch(switch, on)))
        }
        _ => Err(UNKNOWN_COMMAND),
    }
}

fn lan(rest: &[OsString]) -> Result<What, Wrong> {
    let what = one_of(
        rest,
        [
            ("on", What::Tell(Order::Lan(true))),
            ("off", What::Tell(Order::Lan(false))),
            ("key", What::Tell(Order::LanKey)),
            ("new-key", What::Tell(Order::NewLanKey)),
        ],
    )?;
    Ok(what)
}

fn service_run(rest: &[OsString]) -> Result<What, Wrong> {
    let mut user = None;
    let mut args = rest.iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--user") => {
                if user.is_some() {
                    return Err(SURPLUS_ARGUMENT);
                }
                let value = args.next().ok_or(MISSING_ARGUMENT)?;
                user = Some(text(value)?.to_owned());
            }
            Some(option) if option.starts_with("--") => return Err(UNKNOWN_ARGUMENT),
            _ => return Err(SURPLUS_ARGUMENT),
        }
    }
    Ok(What::ServiceRun { user })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(args: &[&str]) -> Result<Asked, Wrong> {
        parse(args.iter().map(OsString::from))
    }

    fn what(args: &[&str]) -> What {
        match asked(args) {
            Ok(asked) => asked.what,
            Err(wrong) => panic!("refused: {wrong}"),
        }
    }

    #[test]
    fn the_table_parses_as_written() {
        let cases: &[(&[&str], What)] = &[
            (&[], What::Run),
            (&["run"], What::Run),
            (&["status"], What::Tell(Order::Status)),
            (&["stop"], What::Tell(Order::Stop)),
            (&["network", "list"], What::Tell(Order::Networks)),
            (
                &["network", "create", "Friends"],
                What::Tell(Order::Create { name: "Friends".into() }),
            ),
            (
                &["network", "join"],
                What::Tell(Order::Join { name: None, file: None }),
            ),
            (
                &["network", "join", "--name", "Friends"],
                What::Tell(Order::Join { name: Some("Friends".into()), file: None }),
            ),
            (
                &["network", "join", "--file", "C:/invite.txt"],
                What::Tell(Order::Join {
                    name: None,
                    file: Some(PathBuf::from("C:/invite.txt")),
                }),
            ),
            (
                &["network", "join", "--name", "Friends", "--file", "C:/invite.txt"],
                What::Tell(Order::Join {
                    name: Some("Friends".into()),
                    file: Some(PathBuf::from("C:/invite.txt")),
                }),
            ),
            (
                &["network", "join", "--file", "C:/invite.txt", "--name", "Friends"],
                What::Tell(Order::Join {
                    name: Some("Friends".into()),
                    file: Some(PathBuf::from("C:/invite.txt")),
                }),
            ),
            (
                &["network", "leave", "Friends"],
                What::Tell(Order::Leave { name: "Friends".into() }),
            ),
            (
                &["network", "invite", "#2"],
                What::Tell(Order::Invite { name: "#2".into() }),
            ),
            (&["engine", "list"], What::Tell(Order::Engines)),
            (
                &["engine", "add", "http://127.0.0.1:11434"],
                What::Tell(Order::AddEngine {
                    address: "http://127.0.0.1:11434".into(),
                    key: KeyFrom::None,
                }),
            ),
            (
                &["engine", "add", "http://127.0.0.1:11434", "--key"],
                What::Tell(Order::AddEngine {
                    address: "http://127.0.0.1:11434".into(),
                    key: KeyFrom::Asked,
                }),
            ),
            (
                &["engine", "add", "http://127.0.0.1:11434", "--key-file", "C:/key.txt"],
                What::Tell(Order::AddEngine {
                    address: "http://127.0.0.1:11434".into(),
                    key: KeyFrom::File(PathBuf::from("C:/key.txt")),
                }),
            ),
            (
                &["engine", "remove", "http://127.0.0.1:11434"],
                What::Tell(Order::RemoveEngine { address: "http://127.0.0.1:11434".into() }),
            ),
            (
                &["engine", "key", "http://127.0.0.1:11434"],
                What::Tell(Order::EngineKey {
                    address: "http://127.0.0.1:11434".into(),
                    key: KeyFrom::Asked,
                }),
            ),
            (
                &["engine", "key", "http://127.0.0.1:11434", "--key-file", "C:/key.txt"],
                What::Tell(Order::EngineKey {
                    address: "http://127.0.0.1:11434".into(),
                    key: KeyFrom::File(PathBuf::from("C:/key.txt")),
                }),
            ),
            (&["set", "name", "Ada"], What::Tell(Order::SetName("Ada".into()))),
            (&["set", "port", "1024"], What::Tell(Order::SetPort(1024))),
            (&["set", "port", "65535"], What::Tell(Order::SetPort(65535))),
            (
                &["set", "sharing", "on"],
                What::Tell(Order::SetSwitch(Switch::Sharing, true)),
            ),
            (
                &["set", "router-port", "off"],
                What::Tell(Order::SetSwitch(Switch::RouterPort, false)),
            ),
            (
                &["set", "overflow", "on"],
                What::Tell(Order::SetSwitch(Switch::Overflow, true)),
            ),
            (
                &["set", "updates", "off"],
                What::Tell(Order::SetSwitch(Switch::Updates, false)),
            ),
            (&["lan", "on"], What::Tell(Order::Lan(true))),
            (&["lan", "off"], What::Tell(Order::Lan(false))),
            (&["lan", "key"], What::Tell(Order::LanKey)),
            (&["lan", "new-key"], What::Tell(Order::NewLanKey)),
            (&["service", "install"], What::Install),
            (&["service", "remove"], What::Remove),
            (&["service-run"], What::ServiceRun { user: None }),
            (
                &["service-run", "--user", "S-1-5-21-1"],
                What::ServiceRun { user: Some("S-1-5-21-1".into()) },
            ),
            (&["version"], What::Version),
            (&["--self-check"], What::SelfCheck),
            (&["help"], What::Help),
        ];
        for (args, expected) in cases {
            assert_eq!(&what(args), expected, "{args:?}");
        }
    }

    #[test]
    fn the_config_dir_goes_before_after_or_between() {
        for args in [
            vec!["--config-dir", "D:/cfg", "status"],
            vec!["status", "--config-dir", "D:/cfg"],
            vec!["network", "--config-dir", "D:/cfg", "list"],
            vec!["network", "join", "--name", "Friends", "--config-dir", "D:/cfg"],
        ] {
            let asked = asked(&args).unwrap();
            assert_eq!(asked.config_dir, Some(PathBuf::from("D:/cfg")), "{args:?}");
        }
        assert!(asked(&["status", "--config-dir"]).is_err());
        assert!(asked(&["status", "--config-dir", "a", "--config-dir", "b"]).is_err());
    }

    #[test]
    fn a_missing_argument_is_refused() {
        for args in [
            &["network"][..],
            &["network", "create"],
            &["network", "join", "--name"],
            &["network", "join", "--file"],
            &["network", "leave"],
            &["network", "invite"],
            &["engine"],
            &["engine", "add"],
            &["engine", "add", "a", "--key-file"],
            &["engine", "remove"],
            &["engine", "key"],
            &["engine", "key", "a", "--key-file"],
            &["set"],
            &["set", "name"],
            &["set", "port"],
            &["set", "sharing"],
            &["set", "sharing", "on", "--config-dir"],
            &["lan"],
            &["service"],
            &["service-run", "--user"],
        ] {
            assert!(asked(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn a_surplus_argument_is_refused() {
        for args in [
            &["run", "extra"][..],
            &["status", "extra"],
            &["stop", "x"],
            &["network", "list", "x"],
            &["network", "create", "N", "x"],
            &["network", "join", "--name", "N", "x"],
            &["network", "leave", "N", "x"],
            &["network", "invite", "N", "x"],
            &["engine", "list", "x"],
            &["engine", "add", "a", "--key", "--key-file", "f"],
            &["engine", "remove", "a", "x"],
            &["engine", "key", "a", "x"],
            &["set", "name", "N", "x"],
            &["set", "port", "5000", "x"],
            &["set", "sharing", "on", "x"],
            &["lan", "on", "x"],
            &["service", "install", "x"],
            &["service-run", "--user", "u", "x"],
            &["version", "x"],
            &["help", "x"],
            &["--self-check", "x"],
        ] {
            assert!(asked(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn an_unknown_argument_is_refused() {
        for args in [
            &["statsu"][..],
            &["run", "--bogus"],
            &["status", "--bogus"],
            &["stop", "--bogus"],
            &["network", "--bogus"],
            &["network", "bogus"],
            &["network", "list", "--bogus"],
            &["network", "create", "N", "--bogus"],
            &["network", "join", "--bogus"],
            &["network", "leave", "N", "--bogus"],
            &["network", "invite", "N", "--bogus"],
            &["engine", "--bogus"],
            &["engine", "bogus"],
            &["engine", "list", "--bogus"],
            &["engine", "add", "a", "--bogus"],
            &["engine", "remove", "a", "--bogus"],
            &["engine", "key", "a", "--bogus"],
            &["set", "--bogus"],
            &["set", "bogus"],
            &["set", "name", "N", "--bogus"],
            &["set", "port", "5000", "--bogus"],
            &["set", "sharing", "on", "--bogus"],
            &["lan", "--bogus"],
            &["lan", "bogus"],
            &["lan", "on", "--bogus"],
            &["service", "--bogus"],
            &["service", "bogus"],
            &["service", "install", "--bogus"],
            &["service-run", "--bogus"],
            &["version", "--bogus"],
            &["help", "--bogus"],
            &["--self-check", "--bogus"],
        ] {
            assert!(asked(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn ports_outside_1024_to_65535_are_refused() {
        for bad in ["0", "1", "1023", "65536", "-1", "abc"] {
            assert!(asked(&["set", "port", bad]).is_err(), "{bad}");
        }
        for good in ["1024", "4010", "65535"] {
            assert_eq!(
                what(&["set", "port", good]),
                What::Tell(Order::SetPort(good.parse().unwrap()))
            );
        }
    }

    #[test]
    fn an_invitation_in_the_wrong_place_leaves_no_trace() {
        let code = mesh_net::InviteCode::generate().to_string();
        let invitation = format!("Friends: {code}");
        let elsewhere = "An invitation does not belong on the command line. Run `network join` and paste it.";
        let cases: Vec<(Vec<&str>, Wrong)> = vec![
            (vec![&invitation], elsewhere),
            (vec!["network", &invitation], elsewhere),
            (vec!["network", "create", &invitation], elsewhere),
            (vec!["network", "leave", &invitation], elsewhere),
            (vec!["network", "invite", &invitation], elsewhere),
            (vec!["set", "name", &invitation], elsewhere),
            (vec!["engine", "add", &invitation], elsewhere),
            (vec!["engine", "remove", &invitation], elsewhere),
            (vec!["engine", "key", &invitation], elsewhere),
            (
                vec!["engine", "add", "http://127.0.0.1:11434", "--key-file", &invitation],
                elsewhere,
            ),
            (
                vec!["engine", "key", "http://127.0.0.1:11434", "--key-file", &invitation],
                elsewhere,
            ),
            (vec!["service-run", "--user", &invitation], elsewhere),
            (vec!["--config-dir", &invitation], elsewhere),
            (vec!["status", "--config-dir", &invitation], elsewhere),
            (vec!["network", "join", &invitation], JOIN_ARGUMENT),
            (vec!["network", "join", "--name", &invitation], JOIN_ARGUMENT),
            (vec!["network", "join", "--file", &invitation], JOIN_ARGUMENT),
            (
                vec!["network", "join", "--name", "Friends", "--file", &invitation],
                JOIN_ARGUMENT,
            ),
            (
                vec!["network", "join", "--name", &invitation, "--file", "invite.txt"],
                JOIN_ARGUMENT,
            ),
            (vec!["network", "join", "--config-dir", &invitation], JOIN_ARGUMENT),
            (vec!["--config-dir", &invitation, "network", "join"], JOIN_ARGUMENT),
        ];
        for (args, expected) in cases {
            let wrong = match asked(&args) {
                Err(wrong) => wrong,
                Ok(_) => panic!("an invitation was accepted: {args:?}"),
            };
            assert_eq!(wrong, expected, "{args:?}");
            assert!(!wrong.contains(&invitation));
            assert!(!wrong.contains(&code));
        }
    }

    #[test]
    fn an_invitation_in_an_argument_that_is_not_unicode_is_refused() {
        let code = mesh_net::InviteCode::generate().to_string();
        let arg = not_unicode(&format!("Friends: {code}"));
        let wrong = parse(std::iter::once(arg)).unwrap_err();
        assert_eq!(
            wrong,
            "An invitation does not belong on the command line. Run `network join` and paste it."
        );
        assert!(!wrong.contains(&code));
    }

    #[cfg(unix)]
    fn not_unicode(text: &str) -> OsString {
        use std::os::unix::ffi::OsStringExt;
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(0xff);
        OsString::from_vec(bytes)
    }

    #[cfg(windows)]
    fn not_unicode(text: &str) -> OsString {
        use std::os::windows::ffi::OsStringExt;
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        wide.push(0xd800);
        OsString::from_wide(&wide)
    }

    #[test]
    fn an_argument_to_join_gets_the_sentence() {
        let wrong = asked(&["network", "join", "not an option"]).unwrap_err();
        assert_eq!(wrong, JOIN_ARGUMENT);
    }
}
