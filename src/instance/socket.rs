//! The Unix socket a second copy asks the first one on, and the window request it sends.

use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

use super::Instance;

/// Brings the window of the copy that runs with the settings folder `dir` to the front, and says
/// whether it has one. Linux uses the socket in `dir`; `id` is not needed.
pub fn show_window(dir: &Path, _id: u32) -> bool {
    // No token and one that is not UTF-8 both count as empty.
    let token = std::env::var("XDG_ACTIVATION_TOKEN").unwrap_or_default();
    ask(dir, &token)
}

/// Another copy's request to show the window.
pub struct Request {
    token: Option<String>,
    from: UnixStream,
}

impl Request {
    /// The desktop's activation token, if the other copy had one.
    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// Says yes, the window is shown. Dropping it instead closes the connection unanswered.
    pub fn answer(mut self) {
        let _ = self.from.write_all(&[1]);
    }
}

impl Instance {
    /// Listens for another copy in the settings folder. The socket file stays after the app ends,
    /// like the lock file.
    pub fn listen(&self) -> UnboundedReceiver<Request> {
        let (sender, receiver) = unbounded();
        let path = self.dir.join(SOCKET_FILE);
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => {
                eprintln!("instance: cannot remove {}: {e}", path.display());
                return receiver;
            }
        }
        let folder = match File::open(&self.dir) {
            Ok(folder) => folder,
            Err(e) => {
                eprintln!("instance: cannot open {}: {e}", self.dir.display());
                return receiver;
            }
        };
        let listener = match UnixListener::bind(socket_path(&folder)) {
            Ok(listener) => listener,
            Err(e) => {
                eprintln!("instance: cannot bind {}: {e}", path.display());
                return receiver;
            }
        };
        if let Err(e) = fs::set_permissions(&path, fs::Permissions::from_mode(0o600)) {
            eprintln!("instance: cannot set the mode of {}: {e}", path.display());
            return receiver;
        }
        let spawned = thread::Builder::new()
            .name("instance".into())
            .spawn(move || serve(listener, sender));
        if let Err(e) = spawned {
            eprintln!("instance: cannot start the listener thread: {e}");
        }
        receiver
    }
}

/// The socket a second copy asks the first one on. It stays there, like the lock file.
const SOCKET_FILE: &str = "app.sock";
/// How long the two ends of the socket wait for each other.
const SOCKET_WAIT: Duration = Duration::from_secs(1);
/// Longer than any activation token. A connection that sends more is dropped.
const MAX_TOKEN: usize = 4096;

/// Asks the copy in `dir` to show its window, handing over `token`.
fn ask(dir: &Path, token: &str) -> bool {
    let Ok(folder) = File::open(dir) else { return false };
    let Ok(mut stream) = UnixStream::connect(socket_path(&folder)) else { return false };
    if stream.set_write_timeout(Some(SOCKET_WAIT)).is_err()
        || stream.set_read_timeout(Some(SOCKET_WAIT)).is_err()
    {
        return false;
    }
    if stream.write_all(token.as_bytes()).is_err() || stream.shutdown(Shutdown::Write).is_err() {
        return false;
    }
    let mut answer = [0; 1];
    stream.read_exact(&mut answer).is_ok()
}

/// The address of a Unix socket has room for 107 bytes, which a settings folder can exceed;
/// through this handle the path is always short. `folder` must stay open while it is used.
fn socket_path(folder: &File) -> PathBuf {
    format!("/proc/self/fd/{}/{SOCKET_FILE}", folder.as_raw_fd()).into()
}

fn serve(listener: UnixListener, sender: UnboundedSender<Request>) {
    for accepted in listener.incoming() {
        let stream = match accepted {
            Ok(stream) => stream,
            Err(e) => {
                eprintln!("instance: cannot accept: {e}");
                return;
            }
        };
        if stream.set_read_timeout(Some(SOCKET_WAIT)).is_err()
            || stream.set_write_timeout(Some(SOCKET_WAIT)).is_err()
        {
            continue;
        }
        let mut bytes = Vec::new();
        if (&stream).take(MAX_TOKEN as u64 + 1).read_to_end(&mut bytes).is_err() {
            continue;
        }
        if bytes.len() > MAX_TOKEN || bytes.contains(&0) {
            continue;
        }
        let Ok(token) = String::from_utf8(bytes) else { continue };
        let token = (!token.is_empty()).then_some(token);
        if sender.unbounded_send(Request { token, from: stream }).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use futures::channel::mpsc::TryRecvError;
    use tempfile::tempdir;

    use crate::instance::tests::{PATIENCE, first};
    use crate::instance::{Start, start};

    use super::*;

    /// The first copy with `dir`, listening for another one.
    fn listening(dir: &Path) -> (Instance, UnboundedReceiver<Request>) {
        let instance = first(dir);
        let requests = instance.listen();
        (instance, requests)
    }

    /// The next request that arrives within `PATIENCE`.
    fn wants(requests: &mut UnboundedReceiver<Request>) -> Option<Request> {
        let until = Instant::now() + PATIENCE;
        loop {
            match requests.try_recv() {
                Ok(request) => return Some(request),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Closed) => return None,
            }
            if Instant::now() >= until {
                return None;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Asks from another thread, which blocks until the first copy answers or time runs out.
    fn asking(dir: &Path, token: &str) -> thread::JoinHandle<bool> {
        let dir = dir.to_path_buf();
        let token = token.to_owned();
        thread::spawn(move || ask(&dir, &token))
    }

    #[test]
    fn a_second_start_shows_the_first() {
        let dir = tempdir().unwrap();
        let (_first, mut requests) = listening(dir.path());
        let path = dir.path().to_path_buf();
        let asking = thread::spawn(move || start(&path, |id| show_window(&path, id), PATIENCE));
        let request = wants(&mut requests).expect("the second copy asks");
        let token = request.token().map(str::to_owned);
        request.answer();
        assert!(matches!(asking.join().unwrap(), Start::Shown));
        let expected = std::env::var("XDG_ACTIVATION_TOKEN").ok().filter(|t| !t.is_empty());
        assert_eq!(token, expected);
    }

    #[test]
    fn a_second_start_hands_over_the_token() {
        let dir = tempdir().unwrap();
        let (_first, mut requests) = listening(dir.path());
        let path = dir.path().to_path_buf();
        let asking = thread::spawn(move || {
            start(&path, |_| ask(&path, "activation token"), PATIENCE)
        });
        let request = wants(&mut requests).expect("the second copy asks");
        assert_eq!(request.token(), Some("activation token"));
        request.answer();
        assert!(matches!(asking.join().unwrap(), Start::Shown));
    }

    #[test]
    fn a_request_without_a_token_has_none() {
        let dir = tempdir().unwrap();
        let (_first, mut requests) = listening(dir.path());
        let client = asking(dir.path(), "");
        let request = wants(&mut requests).expect("the second copy asks");
        assert_eq!(request.token(), None);
        request.answer();
        assert!(client.join().unwrap());
    }

    #[test]
    fn a_request_dropped_unanswered_is_false() {
        let dir = tempdir().unwrap();
        let (_first, mut requests) = listening(dir.path());
        let client = asking(dir.path(), "token");
        let request = wants(&mut requests).expect("the second copy asks");
        assert_eq!(request.token(), Some("token"));
        drop(request);
        assert!(!client.join().unwrap());
    }

    #[test]
    fn a_request_nobody_takes_up_is_false() {
        let dir = tempdir().unwrap();
        let (_first, _requests) = listening(dir.path());
        let begun = Instant::now();
        assert!(!ask(dir.path(), "token"));
        assert!(begun.elapsed() >= Duration::from_millis(900));
        assert!(begun.elapsed() < PATIENCE);
    }

    #[test]
    fn the_socket_is_private() {
        let dir = tempdir().unwrap();
        let (_first, _requests) = listening(dir.path());
        let path = dir.path().join(SOCKET_FILE);
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn a_socket_left_by_a_killed_copy_means_nothing() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(SOCKET_FILE);
        let stale = UnixListener::bind(&path).unwrap();
        drop(stale);
        assert!(path.exists());
        assert!(!ask(dir.path(), "token"));
        let (_first, mut requests) = listening(dir.path());
        let client = asking(dir.path(), "token");
        let request = wants(&mut requests).expect("the second copy asks");
        assert_eq!(request.token(), Some("token"));
        request.answer();
        assert!(client.join().unwrap());
    }

    #[test]
    fn bad_connections_do_not_stop_the_listening() {
        let dir = tempdir().unwrap();
        let (_first, mut requests) = listening(dir.path());
        let path = dir.path().join(SOCKET_FILE);

        let mut stream = UnixStream::connect(&path).unwrap();
        stream.write_all(&vec![b'x'; MAX_TOKEN + 1]).unwrap();
        drop(stream);

        let mut stream = UnixStream::connect(&path).unwrap();
        stream.write_all(b"token\0tail").unwrap();
        drop(stream);

        let stream = UnixStream::connect(&path).unwrap();
        drop(stream);
        let empty = wants(&mut requests).expect("an empty connection is a request");
        assert_eq!(empty.token(), None);
        drop(empty);

        let client = asking(dir.path(), "after");
        let request = wants(&mut requests).expect("the next request arrives");
        assert_eq!(request.token(), Some("after"));
        request.answer();
        assert!(client.join().unwrap());
    }

    #[test]
    fn a_long_settings_folder_works() {
        let temp = tempdir().unwrap();
        let mut dir = temp.path().to_path_buf();
        for i in 0..8 {
            dir = dir.join(format!("a-long-settings-folder-{i}"));
        }
        assert!(dir.to_string_lossy().len() > 107);
        let (_first, mut requests) = listening(&dir);
        let client = asking(&dir, "long");
        let request = wants(&mut requests).expect("the second copy asks");
        assert_eq!(request.token(), Some("long"));
        request.answer();
        assert!(client.join().unwrap());
    }

    #[test]
    fn another_folder_does_not_hear_this_one() {
        let (one, other) = (tempdir().unwrap(), tempdir().unwrap());
        let (_first_one, mut one_requests) = listening(one.path());
        let (_first_other, mut other_requests) = listening(other.path());
        let client = asking(one.path(), "one");
        let request = wants(&mut one_requests).expect("the second copy asks");
        assert_eq!(request.token(), Some("one"));
        request.answer();
        assert!(client.join().unwrap());
        assert!(matches!(other_requests.try_recv(), Err(TryRecvError::Empty)));
    }
}
