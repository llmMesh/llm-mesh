//! The Unix socket a command asks the server on.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::{
    Answer, NotSent, READ_WAIT, Reply, Request, Said, parse_reply, parse_request, reply_line,
    request_line, take_line,
};

/// The socket in the settings folder.
const CONTROL_FILE: &str = "control.sock";
/// How long held connections may take to finish when the listener is dropped.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(5);
/// How long the accept thread gets to wake after the socket is asked to close.
const WAKE_WAIT: Duration = Duration::from_millis(500);
/// A pause after a passing error of `accept`.
const PAUSE: Duration = Duration::from_millis(100);

/// Connections whose request was read, and those still silent.
struct Hub {
    inner: Mutex<HubInner>,
    done: Condvar,
}

struct HubInner {
    stopped: bool,
    next_id: u64,
    connections: Vec<Connection>,
}

struct Connection {
    id: u64,
    active: bool,
    stream: Option<UnixStream>,
}

impl Hub {
    fn lock(&self) -> MutexGuard<'_, HubInner> {
        self.inner.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    fn register(hub: &Arc<Hub>, stream: &UnixStream) -> Option<Registration> {
        let clone = stream.try_clone().ok();
        let mut inner = hub.lock();
        if inner.stopped {
            return None;
        }
        let id = inner.next_id;
        inner.next_id += 1;
        inner.connections.push(Connection { id, active: false, stream: clone });
        Some(Registration { hub: Arc::clone(hub), id })
    }

    /// Marks the request read; `false` if the listener was dropped meanwhile.
    fn activate(&self, id: u64) -> bool {
        let mut inner = self.lock();
        let Some(connection) = inner.connections.iter_mut().find(|c| c.id == id) else {
            return false;
        };
        connection.active = true;
        connection.stream = None;
        true
    }

    fn finish(&self, id: u64) {
        let mut inner = self.lock();
        let before = inner.connections.len();
        inner.connections.retain(|connection| connection.id != id);
        if inner.connections.len() != before {
            self.done.notify_all();
        }
    }

    /// Closes silent connections, then waits up to `wait` for the active ones.
    fn stop(&self, wait: Duration) {
        let until = Instant::now() + wait;
        let to_close = {
            let mut inner = self.lock();
            inner.stopped = true;
            let mut active = Vec::new();
            let mut to_close = Vec::new();
            for mut connection in inner.connections.drain(..) {
                if connection.active {
                    active.push(connection);
                } else if let Some(stream) = connection.stream.take() {
                    to_close.push(stream);
                }
            }
            inner.connections = active;
            to_close
        };
        for stream in to_close {
            let _ = stream.shutdown(Shutdown::Both);
        }
        let mut inner = self.lock();
        loop {
            if inner.connections.is_empty() {
                break;
            }
            let now = Instant::now();
            if now >= until {
                break;
            }
            let (next, timed) = self
                .done
                .wait_timeout(inner, until - now)
                .unwrap_or_else(|poison| poison.into_inner());
            inner = next;
            if timed.timed_out() {
                break;
            }
        }
    }
}

/// Removes a connection from the hub when the serving thread ends.
struct Registration {
    hub: Arc<Hub>,
    id: u64,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.hub.finish(self.id);
    }
}

/// Listens until dropped; dropping closes the socket and removes it.
pub struct Listening {
    dir: PathBuf,
    folder: File,
    stop: Arc<AtomicBool>,
    hub: Arc<Hub>,
    finished: mpsc::Receiver<()>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake a blocking accept through the handle on the folder, as `app.sock` does.
        let woke = UnixStream::connect(socket_path(&self.folder)).is_ok()
            || UnixStream::connect(self.dir.join(CONTROL_FILE)).is_ok();
        if woke && self.finished.recv_timeout(WAKE_WAIT).is_ok() {
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        } else {
            // The accept thread could not be woken; leave it rather than hang here.
            let _ = self.thread.take();
        }
        self.hub.stop(SHUTDOWN_WAIT);
        let _ = fs::remove_file(self.dir.join(CONTROL_FILE));
    }
}

/// Asks the server in `dir` for a connection. `user` is for Windows only.
pub fn listen(
    dir: &Path,
    _user: Option<&str>,
    answer: Arc<dyn Answer>,
) -> io::Result<Listening> {
    let path = dir.join(CONTROL_FILE);
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let folder = File::open(dir)?;
    let listener = UnixListener::bind(socket_path(&folder))?;
    if let Err(e) = fs::set_permissions(&path, fs::Permissions::from_mode(0o600)) {
        let _ = fs::remove_file(&path);
        return Err(e);
    }
    let stop = Arc::new(AtomicBool::new(false));
    let hub = Arc::new(Hub {
        inner: Mutex::new(HubInner { stopped: false, next_id: 0, connections: Vec::new() }),
        done: Condvar::new(),
    });
    let (finished_tx, finished) = mpsc::channel();
    let thread_stop = Arc::clone(&stop);
    let thread_hub = Arc::clone(&hub);
    let spawned = thread::Builder::new().name("control".into()).spawn(move || {
        accept(listener, thread_stop, answer, thread_hub, finished_tx);
    });
    match spawned {
        Ok(thread) => Ok(Listening {
            dir: dir.to_path_buf(),
            folder,
            stop,
            hub,
            finished,
            thread: Some(thread),
        }),
        Err(e) => {
            let _ = fs::remove_file(&path);
            Err(e)
        }
    }
}

/// The address of a Unix socket has room for 107 bytes, which a settings folder can exceed;
/// through this handle the path is always short. `folder` must stay open while it is used.
fn socket_path(folder: &File) -> PathBuf {
    format!("/proc/self/fd/{}/{CONTROL_FILE}", folder.as_raw_fd()).into()
}

fn accept(
    listener: UnixListener,
    stop: Arc<AtomicBool>,
    answer: Arc<dyn Answer>,
    hub: Arc<Hub>,
    finished: mpsc::Sender<()>,
) {
    let mut said = Said::new();
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let answer = Arc::clone(&answer);
                let hub = Arc::clone(&hub);
                let spawned = thread::Builder::new()
                    .name("control-client".into())
                    .spawn(move || serve(stream, answer, hub));
                if let Err(e) = spawned {
                    said.say("cannot start a connection", &e);
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => {
                said.say("cannot accept", &e);
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                thread::sleep(PAUSE);
            }
        }
    }
    let _ = finished.send(());
}

fn serve(mut stream: UnixStream, answer: Arc<dyn Answer>, hub: Arc<Hub>) {
    let Some(registration) = Hub::register(&hub, &stream) else { return };
    let id = registration.id;
    let Some(line) = read_line(&mut stream) else { return };
    let Some(request) = parse_request(&line) else { return };
    if !hub.activate(id) {
        return;
    }
    let reply = answer.answer(request);
    let Some(line) = reply_line(&reply) else { return };
    let _ = stream.set_write_timeout(Some(READ_WAIT));
    let _ = stream.write_all(&line);
    let _ = stream.flush();
}

/// One JSON line, within [`READ_WAIT`]; `None` if it does not come.
fn read_line(stream: &mut UnixStream) -> Option<Vec<u8>> {
    let until = Instant::now() + READ_WAIT;
    let mut line = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let remaining = remaining(until)?;
        stream.set_read_timeout(Some(remaining)).ok()?;
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => match take_line(&mut line, &chunk[..n]) {
                Ok(Some(line)) => return Some(line),
                Ok(None) => {}
                Err(()) => return None,
            },
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

/// Sends a command to the server in `dir` and waits for its answer.
pub fn send(dir: &Path, request: &Request, within: Duration) -> Result<Reply, NotSent> {
    let Some(line) = request_line(request) else { return Err(NotSent::NoAnswer) };
    let folder = File::open(dir).map_err(|e| match e.kind() {
        ErrorKind::PermissionDenied => NotSent::NotAllowed,
        _ => NotSent::NobodyThere,
    })?;
    let mut stream = UnixStream::connect(socket_path(&folder)).map_err(|e| match e.kind() {
        ErrorKind::PermissionDenied => NotSent::NotAllowed,
        _ => NotSent::NobodyThere,
    })?;
    let until = Instant::now() + within;
    let write_wait = remaining(until).ok_or(NotSent::NoAnswer)?;
    stream.set_write_timeout(Some(write_wait)).map_err(|_| NotSent::NoAnswer)?;
    stream.write_all(&line).map_err(|_| NotSent::NoAnswer)?;
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let wait = remaining(until).ok_or(NotSent::NoAnswer)?;
        stream.set_read_timeout(Some(wait)).map_err(|_| NotSent::NoAnswer)?;
        match stream.read(&mut chunk) {
            Ok(0) => return Err(NotSent::NoAnswer),
            Ok(n) => match take_line(&mut buffer, &chunk[..n]) {
                Ok(Some(line)) => return parse_reply(&line).ok_or(NotSent::NoAnswer),
                Ok(None) => {}
                Err(()) => return Err(NotSent::NoAnswer),
            },
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => return Err(NotSent::NoAnswer),
        }
    }
}

fn remaining(until: Instant) -> Option<Duration> {
    let now = Instant::now();
    (now < until).then(|| until - now)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use tempfile::tempdir;

    use super::*;

    struct Fine;

    impl Answer for Fine {
        fn answer(&self, _request: Request) -> Reply {
            Reply { code: 0, out: "ok".to_owned(), err: String::new() }
        }
    }

    fn ok_answer() -> Arc<dyn Answer> {
        Arc::new(Fine)
    }

    #[test]
    fn the_socket_is_private() {
        let temp = tempdir().unwrap();
        let _listening = listen(temp.path(), None, ok_answer()).unwrap();
        let path = temp.path().join(CONTROL_FILE);
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn drop_ends_within_a_second_with_a_silent_client() {
        let temp = tempdir().unwrap();
        let listening = listen(temp.path(), None, ok_answer()).unwrap();
        assert_eq!(send(temp.path(), &Request::Status, Duration::from_secs(5)).unwrap().code, 0);
        let _silent = UnixStream::connect(temp.path().join(CONTROL_FILE)).unwrap();
        thread::sleep(Duration::from_millis(50));
        let begun = Instant::now();
        drop(listening);
        assert!(begun.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn bad_connections_do_not_stop_the_listening() {
        let temp = tempdir().unwrap();
        let _listening = listen(temp.path(), None, ok_answer()).unwrap();
        let path = temp.path().join(CONTROL_FILE);

        // One that says nothing, kept open while the next is answered.
        let silent = UnixStream::connect(&path).unwrap();
        let reply = send(temp.path(), &Request::Status, Duration::from_secs(5)).unwrap();
        assert_eq!(reply.code, 0);
        drop(silent);

        // One that sends 65 KB.
        let mut big = UnixStream::connect(&path).unwrap();
        big.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
        let _ = big.write_all(&vec![b'x'; 65 * 1024]);
        drop(big);
        let reply = send(temp.path(), &Request::Status, Duration::from_secs(5)).unwrap();
        assert_eq!(reply.code, 0);

        // One that sends no JSON.
        let mut junk = UnixStream::connect(&path).unwrap();
        junk.write_all(b"not json\n").unwrap();
        drop(junk);
        let reply = send(temp.path(), &Request::Status, Duration::from_secs(5)).unwrap();
        assert_eq!(reply.code, 0);

        // One that leaves.
        let leaving = UnixStream::connect(&path).unwrap();
        drop(leaving);
        let reply = send(temp.path(), &Request::Status, Duration::from_secs(5)).unwrap();
        assert_eq!(reply.code, 0);
    }
}
