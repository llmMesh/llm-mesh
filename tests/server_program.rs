//! What the server's program does without a server running.

use std::process::Command;

const SERVER: &str = env!("CARGO_BIN_EXE_llm-mesh-server");

#[test]
fn the_server_says_its_version() {
    for argument in ["--self-check", "version"] {
        let output = Command::new(SERVER).arg(argument).output().expect("run the server");
        assert_eq!(output.status.code(), Some(0), "{argument}");
        let printed = String::from_utf8_lossy(&output.stdout);
        assert_eq!(printed.trim(), env!("CARGO_PKG_VERSION"), "{argument}");
    }
}

#[test]
fn an_unknown_argument_is_not_repeated() {
    let output = Command::new(SERVER).arg("xyzzy-secret").output().expect("run the server");
    assert_eq!(output.status.code(), Some(2));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("xyzzy-secret"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("xyzzy-secret"));
}
