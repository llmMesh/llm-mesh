//! The client's end of a command: secrets are read, the command is sent, and the reply is printed.

use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use super::args::{KeyFrom, Order};
use super::control::{self, NotSent, Request, Secret};
use crate::instance::{self, Holder};
use crate::settings_folder as folder;

/// How long a command waits for its answer.
const ANSWER_WAIT: Duration = Duration::from_secs(30);
/// How long `stop` waits for its answer.
const STOP_ANSWER_WAIT: Duration = Duration::from_secs(150);
/// The most of a secret that is read.
const MAX_SECRET: usize = 64 * 1024;

/// Runs a command that a client sends to the server.
pub fn tell(asked_dir: Option<PathBuf>, order: Order) -> ExitCode {
    let program =
        std::env::current_exe().unwrap_or_else(|_| PathBuf::from("llm-mesh-server"));
    let dir = folder::of(asked_dir, &program);
    let request = match request_of(order) {
        Ok(request) => request,
        Err(why) => {
            say_err(&format!("llm-mesh-server: {why}"));
            return ExitCode::from(1);
        }
    };
    let within =
        if matches!(request, Request::Stop) { STOP_ANSWER_WAIT } else { ANSWER_WAIT };
    match control::send(&dir, &request, within) {
        Ok(reply) => {
            say_out(&reply.out);
            say_err(&reply.err);
            ExitCode::from(reply.code)
        }
        Err(NotSent::NobodyThere) => {
            let sentence = match instance::holder(&dir) {
                Some(Holder::Window) => {
                    format!("The app with a window is using the settings in {}.", dir.display())
                }
                _ => format!(
                    "No server runs with the settings in {}. Start it with `run`.",
                    dir.display()
                ),
            };
            say_err(&format!("llm-mesh-server: {sentence}"));
            ExitCode::from(3)
        }
        Err(NotSent::NotAllowed) => {
            say_err(&format!(
                "llm-mesh-server: Cannot talk to the server with the settings in {}.",
                dir.display()
            ));
            ExitCode::from(1)
        }
        Err(NotSent::NoAnswer) => {
            say_err("llm-mesh-server: The server did not answer in time.");
            ExitCode::from(1)
        }
    }
}

fn request_of(order: Order) -> Result<Request, String> {
    match order {
        Order::Status => Ok(Request::Status),
        Order::Stop => Ok(Request::Stop),
        Order::Networks => Ok(Request::Networks),
        Order::Create { name } => Ok(Request::Create { name: Secret::new(name) }),
        Order::Join { name, file } => {
            let text = read_invitation(file.as_deref())?;
            Ok(Request::Join { name: name.map(Secret::new), text: Secret::new(text) })
        }
        Order::Leave { name } => Ok(Request::Leave { name: Secret::new(name) }),
        Order::Invite { name } => Ok(Request::Invite { name: Secret::new(name) }),
        Order::Engines => Ok(Request::Engines),
        Order::AddEngine { address, key } => {
            let key = read_key(key)?;
            Ok(Request::AddEngine { address: Secret::new(address), key })
        }
        Order::RemoveEngine { address } => {
            Ok(Request::RemoveEngine { address: Secret::new(address) })
        }
        Order::EngineKey { address, key } => {
            let key = read_key(key)?;
            Ok(Request::EngineKey { address: Secret::new(address), key })
        }
        Order::SetName(name) => Ok(Request::SetName(Secret::new(name))),
        Order::SetPort(port) => Ok(Request::SetPort(port)),
        Order::SetSwitch(switch, on) => Ok(Request::SetSwitch(switch, on)),
        Order::Lan(on) => Ok(Request::Lan(on)),
        Order::LanKey => Ok(Request::LanKey),
        Order::NewLanKey => Ok(Request::NewLanKey),
    }
}

fn read_invitation(file: Option<&Path>) -> Result<String, String> {
    match file {
        Some(path) => read_file(path),
        None => read_typed("Invitation: "),
    }
}

fn read_key(from: KeyFrom) -> Result<Option<Secret>, String> {
    match from {
        KeyFrom::None => Ok(None),
        KeyFrom::Asked => read_typed("Key: ").map(|key| Some(Secret::new(key))),
        KeyFrom::File(path) => read_file(&path).map(|key| Some(Secret::new(key))),
    }
}

fn read_typed(prompt: &str) -> Result<String, String> {
    if io::stdin().is_terminal() {
        let text = rpassword::prompt_password(prompt).map_err(|e| format!("Cannot read: {e}"))?;
        return clean_text(&text);
    }
    read_stdin()
}

fn read_stdin() -> Result<String, String> {
    let mut bytes = Vec::new();
    let mut stdin = io::stdin().take(MAX_SECRET as u64 + 1);
    stdin.read_to_end(&mut bytes).map_err(|e| format!("Cannot read standard input: {e}"))?;
    clean_secret(&bytes)
}

fn read_file(path: &Path) -> Result<String, String> {
    let file = File::open(path)
        .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    let mut limited = file.take(MAX_SECRET as u64 + 1);
    limited
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    clean_secret(&bytes)
}

/// A secret as it comes in: a byte order mark, blanks and line ends around it go; at most 64 KB.
pub(crate) fn clean_secret(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > MAX_SECRET {
        return Err("The secret is longer than 64 KB.".to_owned());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "The secret is not text.".to_owned())?;
    clean_text(text)
}

/// The same for text that was read as a line.
pub(crate) fn clean_text(text: &str) -> Result<String, String> {
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.len() > MAX_SECRET {
        return Err("The secret is longer than 64 KB.".to_owned());
    }
    Ok(text.to_owned())
}

fn say_out(text: &str) {
    let mut out = io::stdout();
    write_quiet(&mut out, text);
}

fn say_err(text: &str) {
    let mut err = io::stderr();
    write_quiet(&mut err, text);
}

/// Writes text, adding a newline if it is needed. A closed pipe is quiet: nothing is reported.
fn write_quiet(stream: &mut impl Write, text: &str) {
    if text.is_empty() {
        return;
    }
    let _ = stream.write_all(text.as_bytes());
    if !text.ends_with('\n') {
        let _ = stream.write_all(b"\n");
    }
    let _ = stream.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_with_a_bom_and_line_ends_is_cleaned() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("invite.txt");
        std::fs::write(&path, b"\xef\xbb\xbf \"Friends: CODE\"\r\n").unwrap();
        assert_eq!(read_file(&path).unwrap(), "\"Friends: CODE\"");
    }

    #[test]
    fn a_secret_of_more_than_64_kb_is_refused() {
        let big = vec![b'a'; 64 * 1024 + 1];
        assert!(clean_secret(&big).is_err());
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("big.txt");
        std::fs::write(&path, &big).unwrap();
        assert!(read_file(&path).is_err());
    }

    #[test]
    fn exactly_64_kb_is_taken() {
        let text = vec![b'a'; 64 * 1024];
        assert_eq!(clean_secret(&text).unwrap().len(), 64 * 1024);
    }
}

