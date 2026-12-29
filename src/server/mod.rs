//! The server's program, without a window.

mod args;
// The server's code calls the control channel from the next step.
#[allow(dead_code)]
mod control;
mod folder;
#[cfg(windows)]
mod rights;

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use crate::instance;
use crate::update::Version;
use args::What;

/// How long the server waits for another copy to close before it gives up.
const SERVER_WAIT: Duration = Duration::from_secs(10);

/// Runs the server's program.
pub fn run() -> ExitCode {
    let asked = match args::parse(std::env::args_os().skip(1)) {
        Ok(asked) => asked,
        Err(wrong) => {
            eprintln!("llm-mesh-server: {wrong}");
            return ExitCode::from(2);
        }
    };
    match asked.what {
        What::Version | What::SelfCheck => print_line(&Version::running().to_string()),
        What::Help => print(args::HELP),
        What::Run => start(asked.config_dir),
        _ => {
            eprintln!("llm-mesh-server: this command is not available yet");
            ExitCode::from(1)
        }
    }
}

/// Takes the settings folder and checks it, then waits for any other copy to close.
fn start(config_dir: Option<PathBuf>) -> ExitCode {
    let program = std::env::current_exe()
        .unwrap_or_else(|_| PathBuf::from("llm-mesh-server"));
    let dir = folder::of(config_dir, &program);
    if let Err(why) = folder::make_ready(&dir) {
        eprintln!("llm-mesh-server: {why}");
        return ExitCode::from(1);
    }
    let _instance = match instance::start_server(&dir, SERVER_WAIT) {
        Ok(instance) => instance,
        Err(holder) => {
            eprintln!("llm-mesh-server: {}", holder.sentence(&dir));
            return ExitCode::from(1);
        }
    };
    eprintln!("llm-mesh-server: this command is not available yet");
    ExitCode::from(1)
}

fn print_line(text: &str) -> ExitCode {
    print(&format!("{text}\n"))
}

fn print(text: &str) -> ExitCode {
    let mut out = std::io::stdout();
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
    ExitCode::SUCCESS
}
