//! The server's program, without a window.

use std::io::Write;
use std::process::ExitCode;

use crate::update::Version;

/// Runs the server's program.
pub fn run() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [argument] if matches!(argument.to_str(), Some("--self-check" | "version")) => {
            let mut out = std::io::stdout();
            let _ = writeln!(out, "{}", Version::running());
            let _ = out.flush();
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("usage: llm-mesh-server [--self-check | version]");
            ExitCode::from(2)
        }
    }
}
