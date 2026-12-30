//! The server's program, without a window.

mod answer;
mod args;
mod ask;
mod control;
mod folder;
mod hand_over;
#[cfg(windows)]
mod rights;
mod run;
mod service;
#[cfg(all(windows, test))]
pub(crate) use service::is_allowed_name;
mod stop;
mod texts;
mod update;
#[cfg(test)]
mod tests;

use std::io::Write;
use std::process::ExitCode;
use std::time::Duration;

use args::What;
use run::Ended;
use stop::StopSignal;

use crate::update::Version;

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
    let args::Asked { config_dir, what } = asked;
    match what {
        What::Version | What::SelfCheck => print_line(&Version::running().to_string()),
        What::Help => print(args::HELP),
        What::Run => {
            let place = crate::update::replace::Place::of(hand_over::program_path());
            let stop = StopSignal::new();
            stop::watch(stop.clone());
            match run::run(config_dir, &place, stop.clone()) {
                Ended::Well => ExitCode::SUCCESS,
                Ended::Failed => ExitCode::from(1),
                Ended::HandOver if stop.is_asked() => ExitCode::SUCCESS,
                Ended::HandOver => hand_over::hand_over(&place, how()),
            }
        }
        What::Tell(order) => ask::tell(config_dir, order),
        What::Install => service::install(config_dir),
        What::Remove => service::remove(config_dir),
        What::ServiceRun { user } => {
            service::service_run(args::Asked { config_dir, what: What::ServiceRun { user } })
        }
    }
}

#[cfg(unix)]
fn how() -> hand_over::How {
    hand_over::How::Exec
}

#[cfg(windows)]
fn how() -> hand_over::How {
    hand_over::How::Child
}

pub(crate) fn log(message: std::fmt::Arguments<'_>) {
    #[cfg(test)]
    {
        let text = message.to_string();
        tests::record(&text);
        crate::update::log(format_args!("{text}"));
    }
    #[cfg(not(test))]
    crate::update::log(message);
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
