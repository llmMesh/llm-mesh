//! Command-line runner for two-machine checks of `mesh-net`. Never shipped.

mod answer;
mod args;
mod ask;
mod friends;
mod report;
mod session;
mod stop;

use std::ffi::OsStr;
use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use args::{Command, Run};
use friends::Friends;
use mesh_net::{Identity, IdentityError, IdentityOrigin, InviteCode, Options, StartError, wire};
use report::{Lines, Outcome, Report};
use session::Session;

const HELP: &str = include_str!("help.txt");

/// What this end is called in its status without a label.
const NAMELESS: &str = "probe";

const FAILED: u8 = 1;
const USAGE: u8 = 2;

fn main() -> ExitCode {
    let code = match args::parse(std::env::args_os().skip(1)) {
        Ok(Command::Help) => {
            say(HELP.trim_end());
            0
        }
        Ok(Command::New) => {
            say(&InviteCode::generate().to_string());
            0
        }
        Ok(Command::Run(run)) => {
            let expect_none = run.expect_none;
            check(*run, |session, report| {
                let reason = session.follow(report, || false);
                session.lines.say(&format!("STOP reason={reason}"));
                let node_ended = reason == "node_ended";
                exit_code(&report.outcome(), expect_none, node_ended)
            })
        }
        Ok(Command::Ask(run, ask)) => check(*run, |session, report| {
            let is_whole = ask::run(session, report, &ask);
            if is_whole { 0 } else { FAILED }
        }),
        Ok(Command::Answer(run, answer)) => check(*run, |session, report| {
            let is_good = answer::run(session, report, answer);
            if is_good { 0 } else { FAILED }
        }),
        Err(error) => {
            say(&format!("error: {error}"));
            say("mesh-probe --help says how to use it");
            USAGE
        }
    };
    ExitCode::from(code)
}

/// Writes a line at once, so that whoever reads a pipe sees it when it happens. Returns whether
/// anyone still reads.
fn say(line: &str) -> bool {
    let mut out = io::stdout().lock();
    writeln!(out, "{line}").and_then(|()| out.flush()).is_ok()
}

/// Starts a node as asked, and has `command` use it until the end. Returns the exit code, which is
/// that of `command` if the node could be started.
fn check(run: Run, command: impl FnOnce(&Session, &mut Report) -> u8) -> u8 {
    let lines = Lines::new(Instant::now(), say);
    let (identity, origin) = match Identity::load_or_create(&run.dir) {
        Ok(loaded) => loaded,
        Err(error) => {
            say(&format!("error: {}", identity_reason(&error)));
            return FAILED;
        }
    };
    let origin = match origin {
        IdentityOrigin::Loaded => "loaded",
        IdentityOrigin::Created => "created",
        IdentityOrigin::Replaced => "replaced",
    };
    let peer = identity.peer_id();
    say(&report::start(run.label.as_deref(), &peer, origin));

    static STOP: AtomicBool = AtomicBool::new(false);
    if let Err(error) = stop::on_signal(&STOP) {
        say(&format!("error: cannot listen for Ctrl+C: {error}"));
        return FAILED;
    }

    let mut options = Options::new(identity);
    options.port_mapping = run.port_mapping;
    options.test = run.switches;
    let network = run.code.network_id();
    let (friends, file) = Friends::load(&run.dir, network, Instant::now());
    let remembered = friends.list().to_vec();
    say(&report::memory(file, remembered.len()));
    options.ports = friends.kept().ports;
    options.relay = friends.kept().relay.clone();
    let node = match mesh_net::start(options) {
        Ok(node) => node,
        Err(error) => {
            // Its own text names addresses.
            say(match error {
                StartError::Listen(_) => "error: cannot listen on any address",
                StartError::Thread(_) => "error: cannot run the network thread",
            });
            return FAILED;
        }
    };
    let mut report = Report::knowing(remembered.iter().map(|friend| friend.peer_id));
    node.join(run.code, remembered);

    let name = run.label.as_deref().unwrap_or(NAMELESS);
    let name: String = name.chars().take(wire::MAX_NAME).collect();
    let friends = Mutex::new(friends);
    let session = Session {
        node: &node,
        network,
        name: &name,
        lines: &lines,
        friends: Some(&friends),
        stop: &STOP,
        hold: run.hold,
    };
    let code = command(&session, &mut report);
    let is_clean = !node.has_ended();
    let last = node.shutdown();
    let friends = friends.into_inner().expect("nobody has panicked with it");
    if let Err(error) = friends.end(&last, is_clean) {
        lines.say(&report::not_saved(&error));
    }
    for line in report.summary() {
        say(&line);
    }
    code
}

/// 0 when the run showed what it was made to show. That nobody was there shows only on a node that
/// was online and has looked.
fn exit_code(outcome: &Outcome, expect_none: bool, node_ended: bool) -> u8 {
    let passed = if expect_none {
        outcome.online && outcome.looked_up && !outcome.found
    } else {
        outcome.verified
    };
    if passed && !node_ended { 0 } else { FAILED }
}

/// Its own text gives the whole path, which may name the user.
fn identity_reason(error: &IdentityError) -> String {
    let IdentityError::Io { path, source } = error;
    let name = path.file_name().and_then(OsStr::to_str);
    let name = name.filter(|name| name.starts_with("identity.key"));
    format!("{}: {source}", name.unwrap_or("the folder of --dir"))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn exit_codes() {
        // Every combination there is.
        for bits in 0..32 {
            let bit = |index: u8| bits & (1 << index) != 0;
            let outcome = Outcome {
                online: bit(0),
                looked_up: bit(1),
                found: bit(2),
                verified: bit(3),
            };
            let ended = bit(4);
            let code = |good: bool| if good { 0 } else { 1 };
            let member = code(outcome.verified && !ended);
            assert_eq!(exit_code(&outcome, false, ended), member, "{outcome:?}");
            // Nobody was there, and this node was in a position to see it.
            let nobody = outcome.online && outcome.looked_up && !outcome.found;
            let nobody = code(nobody && !ended);
            assert_eq!(exit_code(&outcome, true, ended), nobody, "{outcome:?}");
        }
    }

    #[test]
    fn an_identity_error_does_not_say_where_the_folder_is() {
        let folder = PathBuf::from("home").join("somebody");
        for (path, expected) in [
            (folder.join("identity.key"), "identity.key: "),
            (folder.join("identity.key.tmp"), "identity.key.tmp: "),
            (folder.join("identity.key.bad"), "identity.key.bad: "),
            (folder, "the folder of --dir: "),
        ] {
            let source = io::Error::from(io::ErrorKind::PermissionDenied);
            let reason = source.to_string();
            let text = identity_reason(&IdentityError::Io { path, source });
            assert_eq!(text, format!("{expected}{reason}"));
        }
    }
}
