//! The program itself, in the ways that do not start a node.

use std::process::{Command, Output};

use mesh_net::InviteCode;

fn probe(args: &[&str]) -> (Output, String) {
    let mut program = Command::new(env!("CARGO_BIN_EXE_mesh-probe"));
    let output = program.args(args).output().unwrap();
    assert_eq!(output.stderr, b"", "everything goes to stdout");
    let text = String::from_utf8(output.stdout.clone()).unwrap();
    (output, text)
}

#[test]
fn new_prints_a_code_and_nothing_else() {
    let (output, text) = probe(&["new"]);
    assert_eq!(output.status.code(), Some(0));
    let line = text.strip_suffix('\n').unwrap();
    let code = InviteCode::parse(line).unwrap();
    assert_eq!(code.to_string(), line);
    assert_ne!(probe(&["new"]).1, text);
}

#[test]
fn a_bad_code_is_refused_and_not_repeated() {
    let good = InviteCode::generate().to_string();
    // The last character is part of the check.
    let last = if good.ends_with('0') { "1" } else { "0" };
    let wrong = format!("{}{last}", &good[..good.len() - 1]);
    let folder = std::env::temp_dir().join("mesh-probe-never-made");
    let folder = folder.to_str().unwrap();
    for bad in [&wrong, &good[..good.len() - 1], &format!("{good}!")] {
        let (output, text) = probe(&["run", "--code", bad, "--dir", folder]);
        assert_eq!(output.status.code(), Some(2), "{text}");
        let error = InviteCode::parse(bad).unwrap_err().to_string();
        assert!(text.contains(&error), "{text}");
        assert!(!text.contains(&good[..9]), "{text}");
    }
    assert!(!std::path::Path::new(folder).exists());
}

#[test]
fn a_usage_error_exits_2_and_repeats_nothing() {
    let code = InviteCode::generate().to_string();
    let joined = format!("--code={code}");
    // Not a folder: should the label ever be taken, no node starts.
    let file = env!("CARGO_BIN_EXE_mesh-probe");
    for args in [
        &[][..],
        &["--fast"],
        &["run", "--fast"],
        &["run", &code],
        &["run", &joined],
        &["new", &code],
        &["run", "--code", &code, "--dir", file, "--label", &code],
        &["ask", "--code", &code, "--dir", file, "--model", "x"],
        &["ask", &code],
        &["answer", "--code", &code, "--dir", file, "--model", &code],
        &[
            "answer", "--code", &code, "--dir", file, "--model", "x", &code,
        ],
    ] {
        let (output, text) = probe(args);
        assert_eq!(output.status.code(), Some(2), "{text}");
        assert!(text.starts_with("error: "), "{text}");
        assert!(!text.contains(&code), "{text}");
    }
}

/// The folder's name may be somebody's.
#[test]
fn a_folder_that_cannot_be_used_is_not_named() {
    let folder = std::env::temp_dir().join(format!("mesh-probe-{}", std::process::id()));
    std::fs::write(&folder, "a file where a folder should be").unwrap();
    let code = InviteCode::generate().to_string();
    let path = folder.to_str().unwrap();
    let (output, text) = probe(&["run", "--code", &code, "--dir", path]);
    std::fs::remove_file(&folder).unwrap();
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.starts_with("error: "), "{text}");
    let name = folder.file_name().unwrap().to_str().unwrap();
    assert!(!text.contains(name), "{text}");
}

#[test]
fn help_describes_every_line() {
    let (output, text) = probe(&["--help"]);
    assert_eq!(output.status.code(), Some(0));
    for what in [
        "START",
        "MEMORY",
        "NOT_SAVED",
        "NODE",
        "NETWORK",
        "MEMBER",
        "TICK",
        "STEP",
        "STOP",
        "SUMMARY",
        "NOT_ASKED",
        "ASKED",
        "FIRST_PIECE",
        "PIECE",
        "TEXT",
        "ANSWERED",
        "REQUEST",
        "ENDED",
        "REFUSED",
    ] {
        assert!(text.contains(what), "{what}");
    }
}
