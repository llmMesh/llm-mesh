//! What the server's program does without a server running.

use std::path::PathBuf;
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
