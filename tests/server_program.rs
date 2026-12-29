//! What the server's program does without a server running.

use std::path::{Path, PathBuf};
use std::process::Command;

fn server() -> PathBuf {
    std::env::var_os("LLM_MESH_SERVER_PROGRAM")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_llm-mesh-server")))
}

#[test]
fn the_server_says_its_version() {
    for argument in ["--self-check", "version"] {
        let output = Command::new(server()).arg(argument).output().expect("run the server");
        assert_eq!(output.status.code(), Some(0), "{argument}");
        let printed = String::from_utf8_lossy(&output.stdout);
        assert_eq!(printed.trim(), env!("CARGO_PKG_VERSION"), "{argument}");
    }
}

#[test]
fn an_unknown_argument_is_not_repeated() {
    let output = Command::new(server()).arg("xyzzy-secret").output().expect("run the server");
    assert_eq!(output.status.code(), Some(2));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("xyzzy-secret"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("xyzzy-secret"));
}

#[test]
fn help_prints_the_table() {
    const TABLE: &str = "\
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
    let output = Command::new(server()).arg("help").output().expect("run the server");
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), TABLE);
}

fn assert_invitation_refused(
    args: &[&str],
    cwd: &Path,
    sentence: &str,
    invitation: &str,
    code: &str,
) {
    let output = Command::new(server())
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("run the server");
    assert_eq!(output.status.code(), Some(2), "{args:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(sentence), "{args:?}: {stderr}");
    for text in [&*stdout, &*stderr] {
        assert!(!text.contains(invitation), "{args:?}: {text}");
        assert!(!text.contains(code), "{args:?}: {text}");
    }
}

#[test]
fn an_invitation_in_the_wrong_place_is_refused_and_not_repeated() {
    let temp = tempfile::tempdir().unwrap();
    let code = mesh_net::InviteCode::generate().to_string();
    let invitation = format!("Friends: {code}");
    let join =
        "Don't put the invitation on the command line: it stays in the history. Run `network join` and paste it.";
    let elsewhere =
        "An invitation does not belong on the command line. Run `network join` and paste it.";
    let cases: Vec<(Vec<&str>, &str)> = vec![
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
        (vec!["network", "join", &invitation], join),
        (vec!["network", "join", "--name", &invitation], join),
        (vec!["network", "join", "--file", &invitation], join),
        (
            vec!["network", "join", "--name", "Friends", "--file", &invitation],
            join,
        ),
        (vec!["network", "join", "--config-dir", &invitation], join),
    ];
    for (args, sentence) in cases {
        assert_invitation_refused(&args, temp.path(), sentence, &invitation, &code);
    }

    // A `--config-dir` holding an invitation is refused before any folder is made.
    let relative = temp.path().join(&invitation);
    assert_invitation_refused(
        &["--config-dir", &invitation],
        temp.path(),
        elsewhere,
        &invitation,
        &code,
    );
    assert!(!relative.exists());

    let folder = temp.path().join(format!("config-{code}"));
    let folder_arg = folder.to_string_lossy().into_owned();
    assert_invitation_refused(
        &["--config-dir", &folder_arg],
        temp.path(),
        elsewhere,
        &invitation,
        &code,
    );
    assert!(!folder.exists());
}
