//! The way a command reaches the server: one JSON line each way over a socket or a named pipe.

use std::fmt;
use std::io;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::args::Switch;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
#[allow(unused_imports)]
pub use unix::{Listening, listen, send};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
#[allow(unused_imports)]
pub use windows::{Listening, listen, send};

/// The longest line either way, without its newline, in bytes.
const LIMIT: usize = 64 * 1024;
/// How long a client has to send its line.
const READ_WAIT: Duration = Duration::from_secs(10);

/// A text that may hold a secret: `Debug` writes `…`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("…")
    }
}

/// A command, as `Order` says it, with files read and secrets typed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    Status,
    Stop,
    Networks,
    Create { name: Secret },
    Join { name: Option<Secret>, text: Secret },
    Leave { name: Secret },
    Invite { name: Secret },
    Engines,
    AddEngine { address: Secret, key: Option<Secret> },
    RemoveEngine { address: Secret },
    EngineKey { address: Secret, key: Option<Secret> },
    SetName(Secret),
    SetPort(u16),
    SetSwitch(Switch, bool),
    Lan(bool),
    LanKey,
    NewLanKey,
}

/// What the server gives a client to print and return.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    pub code: u8,
    pub out: String,
    pub err: String,
}

impl fmt::Debug for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reply").field("code", &self.code).finish()
    }
}

/// What the server does with a command.
pub trait Answer: Send + Sync + 'static {
    fn answer(&self, request: Request) -> Reply;
}

/// Why a client got no reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotSent {
    NobodyThere,
    NotAllowed,
    NoAnswer,
}

/// Adds `chunk` to `line`: the line once its newline is seen, `None` while more is needed, and
/// `Err(())` when it is longer than `LIMIT`.
fn take_line(line: &mut Vec<u8>, chunk: &[u8]) -> Result<Option<Vec<u8>>, ()> {
    for &byte in chunk {
        if byte == b'\n' {
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(Some(std::mem::take(line)));
        }
        line.push(byte);
        if line.len() > LIMIT {
            return Err(());
        }
    }
    Ok(None)
}

/// The line of a request, with its newline. `None` if it is longer than `LIMIT`.
fn request_line(request: &Request) -> Option<Vec<u8>> {
    line_of(request)
}

/// The line of a reply, with its newline. A reply longer than `LIMIT` becomes a short refusal.
fn reply_line(reply: &Reply) -> Option<Vec<u8>> {
    if let Some(line) = line_of(reply) {
        return Some(line);
    }
    let refused = Reply {
        code: 1,
        out: String::new(),
        err: "The answer is too long to send.".to_owned(),
    };
    line_of(&refused)
}

fn line_of<T: Serialize>(value: &T) -> Option<Vec<u8>> {
    let mut bytes = serde_json::to_vec(value).ok()?;
    if bytes.len() > LIMIT {
        return None;
    }
    bytes.push(b'\n');
    Some(bytes)
}

fn parse_request(line: &[u8]) -> Option<Request> {
    serde_json::from_slice(line).ok()
}

fn parse_reply(line: &[u8]) -> Option<Reply> {
    serde_json::from_slice(line).ok()
}

/// Says each kind of trouble once on standard error.
struct Said {
    seen: Vec<(io::ErrorKind, Option<i32>)>,
}

impl Said {
    fn new() -> Self {
        Self { seen: Vec::new() }
    }

    fn say(&mut self, what: &str, error: &io::Error) {
        let key = (error.kind(), error.raw_os_error());
        if !self.seen.contains(&key) {
            self.seen.push(key);
            eprintln!("control: {what}: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::{Arc, Condvar, Mutex};
    use std::thread;
    use std::time::Instant;

    use tempfile::tempdir;

    use super::*;

    #[derive(Default)]
    struct Echo {
        seen: Mutex<Vec<Request>>,
    }

    impl Answer for Echo {
        fn answer(&self, request: Request) -> Reply {
            self.seen.lock().unwrap().push(request);
            Reply { code: 0, out: "done".to_owned(), err: String::new() }
        }
    }

    struct Slow {
        started: Mutex<Option<std::sync::mpsc::Sender<()>>>,
        release: (Mutex<bool>, Condvar),
    }

    impl Answer for Slow {
        fn answer(&self, request: Request) -> Reply {
            if request == Request::Status {
                if let Some(started) = self.started.lock().unwrap().take() {
                    let _ = started.send(());
                }
                let (lock, ready) = &self.release;
                let mut done = lock.lock().unwrap();
                while !*done {
                    done = ready.wait(done).unwrap();
                }
            }
            Reply { code: 0, out: "ok".to_owned(), err: String::new() }
        }
    }

    struct After {
        started: Mutex<Option<std::sync::mpsc::Sender<()>>>,
        wait: Duration,
    }

    impl Answer for After {
        fn answer(&self, _request: Request) -> Reply {
            if let Some(started) = self.started.lock().unwrap().take() {
                let _ = started.send(());
            }
            thread::sleep(self.wait);
            Reply { code: 0, out: "ok".to_owned(), err: String::new() }
        }
    }

    struct Forever {
        started: Mutex<Option<std::sync::mpsc::Sender<()>>>,
        never: (Mutex<()>, Condvar),
    }

    impl Answer for Forever {
        fn answer(&self, _request: Request) -> Reply {
            if let Some(started) = self.started.lock().unwrap().take() {
                let _ = started.send(());
            }
            let (lock, never) = &self.never;
            let mut held = lock.lock().unwrap();
            loop {
                held = never.wait(held).unwrap();
            }
        }
    }

    struct Big;

    impl Answer for Big {
        fn answer(&self, _request: Request) -> Reply {
            Reply { code: 0, out: "a".repeat(60 * 1024), err: String::new() }
        }
    }

    struct TooLong;

    impl Answer for TooLong {
        fn answer(&self, _request: Request) -> Reply {
            Reply { code: 0, out: "a".repeat(70 * 1024), err: String::new() }
        }
    }

    fn ok_answer() -> Arc<dyn Answer> {
        Arc::new(Echo::default())
    }

    #[test]
    fn there_and_back() {
        let temp = tempdir().unwrap();
        let echo = Arc::new(Echo::default());
        let listening = listen(temp.path(), None, echo.clone()).unwrap();
        let request = Request::Join {
            name: Some(Secret::new("Friends")),
            text: Secret::new("Friends: code"),
        };
        let reply = send(temp.path(), &request, Duration::from_secs(5)).unwrap();
        assert_eq!(reply, Reply { code: 0, out: "done".to_owned(), err: String::new() });
        assert_eq!(echo.seen.lock().unwrap().as_slice(), &[request]);
        drop(listening);
        assert_eq!(
            send(temp.path(), &Request::Status, Duration::from_secs(1)).unwrap_err(),
            NotSent::NobodyThere
        );
        #[cfg(unix)]
        assert!(!temp.path().join("control.sock").exists());
        #[cfg(windows)]
        assert!(!temp.path().join("control.json").exists());
    }

    #[test]
    fn a_second_client_is_answered_during_a_slow_first() {
        let temp = tempdir().unwrap();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let slow = Arc::new(Slow {
            started: Mutex::new(Some(started_tx)),
            release: (Mutex::new(false), Condvar::new()),
        });
        let listening = listen(temp.path(), None, slow.clone()).unwrap();
        let dir = temp.path().to_path_buf();
        let first = thread::spawn(move || {
            send(&dir, &Request::Status, Duration::from_secs(10))
        });
        started_rx.recv_timeout(Duration::from_secs(5)).expect("the first answer has begun");
        let begun = Instant::now();
        let second = send(temp.path(), &Request::Networks, Duration::from_secs(5)).unwrap();
        assert_eq!(second.code, 0);
        assert!(begun.elapsed() < Duration::from_secs(3));
        *slow.release.0.lock().unwrap() = true;
        slow.release.1.notify_all();
        assert_eq!(first.join().unwrap().unwrap().code, 0);
        drop(listening);
    }

    #[test]
    fn a_left_over_file_says_nobody_there_and_is_replaced() {
        let temp = tempdir().unwrap();
        let dir = temp.path();
        #[cfg(unix)]
        {
            let socket = dir.join("control.sock");
            let stale = std::os::unix::net::UnixListener::bind(&socket).unwrap();
            drop(stale);
            assert!(socket.exists());
        }
        #[cfg(windows)]
        {
            let bytes = br#"{"pipe":"llm-mesh-00000000000000000000000000000000"}"#;
            fs::write(dir.join("control.json"), bytes).unwrap();
        }
        let begun = Instant::now();
        assert_eq!(
            send(dir, &Request::Status, Duration::from_secs(5)).unwrap_err(),
            NotSent::NobodyThere
        );
        assert!(begun.elapsed() < Duration::from_secs(2));
        let listening = listen(dir, None, ok_answer()).unwrap();
        assert_eq!(send(dir, &Request::Status, Duration::from_secs(5)).unwrap().code, 0);
        drop(listening);
    }

    #[test]
    fn a_folder_with_a_path_of_200_characters_works() {
        let temp = tempdir().unwrap();
        let mut dir = temp.path().to_path_buf();
        let mut i = 0;
        while dir.to_string_lossy().len() < 200 {
            dir = dir.join(format!("a-long-settings-folder-{i:02}"));
            i += 1;
        }
        fs::create_dir_all(&dir).unwrap();
        let listening = listen(&dir, None, ok_answer()).unwrap();
        assert_eq!(send(&dir, &Request::Status, Duration::from_secs(5)).unwrap().code, 0);
        drop(listening);
    }

    #[test]
    fn debug_hides_every_text() {
        let secret = || Secret::new("sekret");
        let requests = [
            Request::Status,
            Request::Stop,
            Request::Networks,
            Request::Create { name: secret() },
            Request::Join { name: Some(secret()), text: secret() },
            Request::Leave { name: secret() },
            Request::Invite { name: secret() },
            Request::Engines,
            Request::AddEngine { address: secret(), key: Some(secret()) },
            Request::RemoveEngine { address: secret() },
            Request::EngineKey { address: secret(), key: Some(secret()) },
            Request::SetName(secret()),
            Request::SetPort(4010),
            Request::SetSwitch(Switch::Sharing, true),
            Request::Lan(true),
            Request::LanKey,
            Request::NewLanKey,
        ];
        for request in &requests {
            for text in [format!("{request:?}"), format!("{request:#?}")] {
                assert!(!text.contains("sekret"), "{text}");
            }
        }
        let reply = Reply { code: 7, out: "sekret".to_owned(), err: "sekret".to_owned() };
        for text in [format!("{reply:?}"), format!("{reply:#?}")] {
            assert!(!text.contains("sekret"), "{text}");
            assert!(text.contains('7'), "{text}");
            assert!(!text.contains("out"), "{text}");
            assert!(!text.contains("err"), "{text}");
        }
        let secret = Secret::new("sekret");
        assert!(!format!("{secret:?}").contains("sekret"));
        assert_eq!(secret.reveal(), "sekret");
    }

    #[test]
    fn drop_lets_a_running_answer_finish() {
        let temp = tempdir().unwrap();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let answer = Arc::new(After {
            started: Mutex::new(Some(started_tx)),
            wait: Duration::from_millis(300),
        });
        let listening = listen(temp.path(), None, answer).unwrap();
        let dir = temp.path().to_path_buf();
        let client = thread::spawn(move || {
            send(&dir, &Request::Status, Duration::from_secs(5))
        });
        started_rx.recv_timeout(Duration::from_secs(5)).expect("the answer has begun");
        let begun = Instant::now();
        drop(listening);
        assert!(begun.elapsed() < Duration::from_secs(3));
        assert_eq!(client.join().unwrap().unwrap().code, 0);
    }

    #[test]
    fn a_reply_of_nearly_64_kb_arrives_whole() {
        let temp = tempdir().unwrap();
        let listening = listen(temp.path(), None, Arc::new(Big)).unwrap();
        let reply = send(temp.path(), &Request::Status, Duration::from_secs(5)).unwrap();
        assert_eq!(reply.out.len(), 60 * 1024);
        assert!(reply.out.bytes().all(|byte| byte == b'a'));
        drop(listening);
    }

    #[test]
    fn a_reply_too_long_is_reported() {
        let temp = tempdir().unwrap();
        let listening = listen(temp.path(), None, Arc::new(TooLong)).unwrap();
        let reply = send(temp.path(), &Request::Status, Duration::from_secs(5)).unwrap();
        assert_eq!(
            reply,
            Reply {
                code: 1,
                out: String::new(),
                err: "The answer is too long to send.".to_owned(),
            }
        );
        drop(listening);
    }

    /// Left out of the fast tests, for they take seconds each.
    mod slow {
        use super::*;

        #[test]
        fn drop_does_not_wait_for_a_hanging_answer() {
            let temp = tempdir().unwrap();
            let (started_tx, started_rx) = std::sync::mpsc::channel();
            let answer = Arc::new(Forever {
                started: Mutex::new(Some(started_tx)),
                never: (Mutex::new(()), Condvar::new()),
            });
            let listening = listen(temp.path(), None, answer).unwrap();
            let dir = temp.path().to_path_buf();
            let client = thread::spawn(move || {
                send(&dir, &Request::Status, Duration::from_secs(2))
            });
            started_rx.recv_timeout(Duration::from_secs(5)).expect("the answer has begun");
            let begun = Instant::now();
            drop(listening);
            assert!(begun.elapsed() < Duration::from_secs(7));
            let _ = client.join();
        }
    }
}
