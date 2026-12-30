//! The thread that asks and downloads, and tells the core what it found.

use std::io;
use std::panic;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::UpdateProblem;
use super::Version;
use super::fetch::{self, Where};
use super::log;
use super::package;
use super::release::{Program, Release};
use super::replace::Place;
use super::restart;
pub use super::{CouldNotAsk, FetchId, UpdateControl, UpdateNews, UpdateSink};

/// How often the thread that waits for a download looks whether it was cancelled.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
const POLL: Duration = Duration::from_millis(20);
/// How long the new program has to pass its self-check.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
const SELF_CHECK: Duration = Duration::from_secs(20);

/// Starts the update thread. A `.new` left from before is removed by it.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub fn start(place: Place, news: UpdateSink, program: Program) -> io::Result<impl UpdateControl> {
    start_in(place, news, program, fetch::where_to_ask())
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn start_in(
    place: Place,
    news: UpdateSink,
    program: Program,
    where_to: Where,
) -> io::Result<Control> {
    let shared = Arc::new(Shared {
        place,
        news,
        where_to,
        program,
        state: Mutex::new(State { current: None, next_token: 0, checking: false }),
    });
    let (sender, receiver) = mpsc::channel();
    let updating = shared.clone();
    let handle = thread::Builder::new()
        .name("update".into())
        .spawn(move || run(updating, receiver))?;
    Ok(Control { shared, commands: Mutex::new(sender), _updating: handle })
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
struct Control {
    shared: Arc<Shared>,
    commands: Mutex<mpsc::Sender<Command>>,
    _updating: JoinHandle<()>,
}

impl Drop for Control {
    fn drop(&mut self) {
        // No join: the thread sees the cancellation and removes `.new` before it ends.
        self.shared.cancel_current();
        let _ = lock(&self.commands).send(Command::Cancel);
    }
}

impl UpdateControl for Control {
    fn check(&self) {
        {
            let mut state = lock(&self.shared.state);
            if state.checking {
                return;
            }
            state.checking = true;
        }
        let program = self.shared.program;
        let checking = self.shared.clone();
        let spawned = thread::Builder::new()
            .name("update-check".into())
            .spawn(move || {
                run_check(checking, |where_to| {
                    fetch::check(where_to, Version::running(), program)
                });
            });
        if let Err(error) = spawned {
            log(format_args!("update: cannot start the check: {error}"));
            self.shared.finish_check(Err(CouldNotAsk));
        }
    }

    fn fetch(&self, fetch: FetchId, release: Release) {
        // Marking the new fetch as current cancels the one before; nothing touches `.new` here.
        let token = self.shared.begin_fetch();
        let command = Command::Fetch { fetch, token, release };
        if lock(&self.commands).send(command).is_err() {
            self.shared.fail(token, fetch, UpdateProblem::NoConnection);
        }
    }

    fn cancel(&self) {
        self.shared.cancel_current();
        let _ = lock(&self.commands).send(Command::Cancel);
    }

    fn swap(&self) -> Result<(), UpdateProblem> {
        self.shared.place.swap()
    }

    fn drop_old(&self) -> bool {
        self.shared.place.drop_old()
    }

    fn place(&self) -> Place {
        self.shared.place.clone()
    }
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
enum Command {
    Cancel,
    Fetch { fetch: FetchId, token: u64, release: Release },
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
struct Shared {
    place: Place,
    news: UpdateSink,
    where_to: Where,
    program: Program,
    state: Mutex<State>,
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
struct State {
    current: Option<u64>,
    next_token: u64,
    checking: bool,
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
impl Shared {
    fn begin_fetch(&self) -> u64 {
        let mut state = lock(&self.state);
        let token = state.next_token;
        state.next_token += 1;
        state.current = Some(token);
        token
    }

    fn cancel_current(&self) {
        lock(&self.state).current = None;
    }

    fn is_current(&self, token: u64) -> bool {
        lock(&self.state).current == Some(token)
    }

    /// Sends news of `token` only while it is still the current fetch, and calls the sink while
    /// holding the same lock that cancels it: after `cancel` returns, no news of it comes.
    fn announce(&self, token: u64, news: UpdateNews) {
        let state = lock(&self.state);
        if state.current == Some(token) {
            (self.news)(news);
        }
    }

    fn progress(&self, token: u64, fetch: FetchId, percent: u8) {
        self.announce(token, UpdateNews::Progress { fetch, percent });
    }

    fn ready(&self, token: u64, fetch: FetchId) {
        self.announce(token, UpdateNews::Ready { fetch });
    }

    fn fail(&self, token: u64, fetch: FetchId, why: UpdateProblem) {
        self.announce(token, UpdateNews::Failed { fetch, why });
    }

    fn finish_check(&self, result: Result<Option<Release>, CouldNotAsk>) {
        let mut state = lock(&self.state);
        state.checking = false;
        (self.news)(UpdateNews::Checked(result));
    }
}

/// Runs a check and always ends in `finish_check`: a check that panics is `CouldNotAsk`.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn run_check(shared: Arc<Shared>, check: impl FnOnce(&Where) -> Result<Option<Release>, CouldNotAsk>) {
    let result = panic::catch_unwind(panic::AssertUnwindSafe(|| check(&shared.where_to)))
        .unwrap_or(Err(CouldNotAsk));
    shared.finish_check(result);
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn run(shared: Arc<Shared>, commands: mpsc::Receiver<Command>) {
    // Only this thread touches `.new`, and it starts by removing one left from before.
    shared.place.drop_new();
    while let Ok(command) = commands.recv() {
        match command {
            Command::Cancel => shared.place.drop_new(),
            Command::Fetch { fetch, token, release } => {
                fetch_worker(&shared, token, fetch, release);
            }
        }
    }
    shared.place.drop_new();
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn fetch_worker(shared: &Arc<Shared>, token: u64, fetch: FetchId, release: Release) {
    if !shared.is_current(token) {
        shared.place.drop_new();
        return;
    }
    // The folder is tried before any request is made.
    if let Err(why) = shared.place.can_write() {
        shared.place.drop_new();
        shared.fail(token, fetch, why);
        return;
    }
    if !shared.is_current(token) {
        shared.place.drop_new();
        return;
    }

    // A read that waits for a byte cannot be interrupted, so the download is on a thread of its
    // own. It touches no file and stops between two reads once this fetch is no longer current.
    let (sender, receiver) = mpsc::channel();
    let downloading = shared.clone();
    let where_to = shared.where_to.clone();
    let wanted = release.clone();
    let program = shared.program;
    let spawned = thread::Builder::new()
        .name("update-download".into())
        .spawn(move || {
            let go_on = || downloading.is_current(token);
            let mut progress = |percent| downloading.progress(token, fetch, percent);
            let result = fetch::download(
                &where_to,
                &wanted,
                program,
                fetch::DOWNLOAD_SILENCE,
                &go_on,
                &mut progress,
            );
            let _ = sender.send(result);
        });
    if let Err(error) = spawned {
        log(format_args!("update: cannot start the download: {error}"));
        shared.place.drop_new();
        shared.fail(token, fetch, UpdateProblem::NoConnection);
        return;
    }
    let bytes = loop {
        if !shared.is_current(token) {
            shared.place.drop_new();
            return;
        }
        match receiver.recv_timeout(POLL) {
            Ok(Ok(bytes)) => break bytes,
            Ok(Err(why)) => {
                shared.place.drop_new();
                shared.fail(token, fetch, why);
                return;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                shared.place.drop_new();
                shared.fail(token, fetch, UpdateProblem::NoConnection);
                return;
            }
        }
    };
    if !shared.is_current(token) {
        shared.place.drop_new();
        return;
    }

    let package = match package::open(&bytes, &release, shared.program) {
        Ok(package) => package,
        Err(_) => {
            shared.place.drop_new();
            shared.fail(token, fetch, UpdateProblem::BadDownload);
            return;
        }
    };
    drop(bytes);
    if !shared.is_current(token) {
        shared.place.drop_new();
        return;
    }
    if let Err(why) = shared.place.write_new(&package) {
        shared.place.drop_new();
        shared.fail(token, fetch, why);
        return;
    }
    drop(package);
    if !shared.is_current(token) {
        shared.place.drop_new();
        return;
    }
    let stop = || !shared.is_current(token);
    let checked = restart::self_check(&shared.place.new, release.version, SELF_CHECK, stop);
    if !shared.is_current(token) {
        shared.place.drop_new();
        return;
    }
    match checked {
        Ok(()) => shared.ready(token, fetch),
        Err(why) => {
            shared.place.drop_new();
            shared.fail(token, fetch, why);
        }
    }
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{Cursor, Write};
    use std::sync::PoisonError;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::sync::{Arc, Condvar, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    use sha2::{Digest, Sha256};
    use tempfile::{TempDir, tempdir};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::super::fetch::server::{self, StandIn};
    use super::*;
    use super::lock;
    use crate::whole_machines::CHILDREN;

    const PATIENCE: Duration = Duration::from_secs(10);

    fn version(major: u32, minor: u32, patch: u32) -> Version {
        Version { major, minor, patch }
    }

    fn news_of() -> (UpdateSink, mpsc::Receiver<UpdateNews>) {
        let (sender, receiver) = mpsc::channel();
        let sender = Arc::new(Mutex::new(sender));
        let sink: UpdateSink = Arc::new(move |news| {
            let sender = super::lock(&sender);
            let _ = sender.send(news);
        });
        (sink, receiver)
    }

    fn release_of(size: u64) -> Release {
        Release { version: version(0, 0, 1), size, sha256: [0u8; 32] }
    }

    fn zip_with(program: &[u8]) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer.start_file("llm_mesh.exe", options).unwrap();
        writer.write_all(program).unwrap();
        writer.finish().unwrap().into_inner()
    }

    fn release_for(zip: &[u8], version: Version) -> Release {
        Release { version, size: zip.len() as u64, sha256: Sha256::digest(zip).into() }
    }

    fn control_in(dir: &TempDir, stand_in: &StandIn) -> (Control, mpsc::Receiver<UpdateNews>, Place) {
        let place = Place::of(dir.path().join("llm_mesh.exe"));
        fs::write(&place.program, b"the running program").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            fs::set_permissions(&place.program, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let (news, heard) = news_of();
        let control =
            start_in(place.clone(), news, Program::Window, stand_in.where_at()).unwrap();
        (control, heard, place)
    }

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let until = Instant::now() + PATIENCE;
        while Instant::now() < until {
            if done() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for {what}");
    }

    fn wait_failed(heard: &mpsc::Receiver<UpdateNews>, fetch: FetchId) -> UpdateProblem {
        let until = Instant::now() + PATIENCE;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let news = heard.recv_timeout(left).expect("news before it ran out");
            match news {
                UpdateNews::Progress { fetch: id, .. } if id == fetch => {}
                UpdateNews::Failed { fetch: id, why } if id == fetch => return why,
                other => panic!("unexpected news for fetch {fetch}: {other:?}"),
            }
        }
    }

    #[test]
    fn start_deletes_a_new_left_behind() {
        let dir = tempdir().unwrap();
        let place = Place::of(dir.path().join("llm_mesh.exe"));
        fs::write(&place.new, b"left behind").unwrap();
        let (news, _heard) = news_of();
        let control = start(place.clone(), news, Program::Window).unwrap();
        wait_for("the leftover .new to be removed", || !place.new.exists());
        drop(control);
    }

    #[test]
    fn a_folder_that_cannot_be_written_is_told_before_any_request() {
        let dir = tempdir().unwrap();
        let stand_in = StandIn::start(|_, _, _| {});
        let place = Place::of(dir.path().join("absent").join("llm_mesh.exe"));
        let (news, heard) = news_of();
        let control = start_in(place, news, Program::Window, stand_in.where_at()).unwrap();
        control.fetch(1, release_of(100));
        let got = heard.recv_timeout(PATIENCE).unwrap();
        assert_eq!(
            got,
            UpdateNews::Failed { fetch: 1, why: UpdateProblem::FolderNotWritable }
        );
        assert_eq!(stand_in.count(), 0, "a request was made before the folder was tried");
    }

    #[test]
    fn cancel_ends_a_download_and_leaves_no_new_and_no_more_news() {
        const TOTAL: usize = 100_000;
        const CHUNK: usize = 4_000;
        const CHUNKS: usize = TOTAL / CHUNK;
        let write_failed = Arc::new(AtomicBool::new(false));
        let chunks_sent = Arc::new(AtomicUsize::new(0));
        let (failed, sent) = (write_failed.clone(), chunks_sent.clone());
        let stand_in = StandIn::start(move |_, stream, _| {
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {TOTAL}\r\nConnection: close\r\n\r\n");
            if stream.write_all(head.as_bytes()).is_err() {
                failed.store(true, SeqCst);
                return;
            }
            let chunk = [b'x'; CHUNK];
            for _ in 0..CHUNKS {
                if stream.write_all(&chunk).is_err() {
                    failed.store(true, SeqCst);
                    return;
                }
                let _ = stream.flush();
                sent.fetch_add(1, SeqCst);
                thread::sleep(Duration::from_millis(120));
            }
        });
        let temp = tempdir().unwrap();
        let (control, heard, place) = control_in(&temp, &stand_in);
        control.fetch(1, release_of(TOTAL as u64));
        loop {
            match heard.recv_timeout(PATIENCE).unwrap() {
                UpdateNews::Progress { fetch: 1, .. } => break,
                other => panic!("unexpected news before cancel: {other:?}"),
            }
        }
        assert!(place.new.exists(), "the folder was not tried before the download");
        let begun = Instant::now();
        control.cancel();
        let took = begun.elapsed();
        assert!(took < Duration::from_millis(200), "cancel took {took:?}");
        while let Ok(news) = heard.try_recv() {
            assert!(
                matches!(news, UpdateNews::Progress { fetch: 1, .. }),
                "news at cancel: {news:?}"
            );
        }
        let until = Instant::now() + Duration::from_secs(1);
        while place.new.exists() && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!place.new.exists(), ".new is still there a second after cancel");
        let until = Instant::now() + Duration::from_secs(5);
        while !write_failed.load(SeqCst) && Instant::now() < until {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(write_failed.load(SeqCst), "the stand-in never saw the connection close");
        let sent = chunks_sent.load(SeqCst);
        assert!(sent < CHUNKS / 2, "only {sent} of {CHUNKS} chunks were sent before the connection closed");
        // Longer than the download would have lasted had it gone on (25 * 120 ms).
        let after = heard.recv_timeout(Duration::from_millis(3300));
        assert!(matches!(after, Err(RecvTimeoutError::Timeout)), "news after cancel: {after:?}");
        assert!(!place.new.exists(), ".new came back after cancel");
    }

    #[test]
    fn check_while_a_check_runs_asks_once() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let waiting = gate.clone();
        let stand_in = StandIn::start(move |_, stream, _| {
            let (open, changed) = &*waiting;
            let mut ready = open.lock().unwrap();
            while !*ready {
                ready = changed.wait(ready).unwrap();
            }
            drop(ready);
            server::respond(stream, 200, "", b"{}");
        });
        let temp = tempdir().unwrap();
        let (control, heard, _place) = control_in(&temp, &stand_in);
        control.check();
        control.check();
        {
            let (open, changed) = &*gate;
            *open.lock().unwrap() = true;
            changed.notify_all();
        }
        let got = heard.recv_timeout(PATIENCE).unwrap();
        assert_eq!(got, UpdateNews::Checked(Ok(None)));
        assert!(heard.try_recv().is_err());
        assert_eq!(stand_in.count(), 1);
    }

    #[test]
    fn a_panicking_check_ends_in_could_not_ask_and_does_not_stay_checking() {
        let stand_in = StandIn::start(|_, stream, _| server::respond(stream, 200, "", b"{}"));
        let temp = tempdir().unwrap();
        let (control, heard, _place) = control_in(&temp, &stand_in);
        lock(&control.shared.state).checking = true;
        run_check(control.shared.clone(), |_| panic!("a check that panics"));
        let got = heard.recv_timeout(PATIENCE).unwrap();
        assert_eq!(got, UpdateNews::Checked(Err(CouldNotAsk)));
        assert!(!lock(&control.shared.state).checking, "checking stayed true");
        control.check();
        let got = heard.recv_timeout(PATIENCE).unwrap();
        assert_eq!(got, UpdateNews::Checked(Ok(None)));
    }

    #[test]
    fn a_program_that_is_not_a_program_fails_the_self_check_and_leaves_no_new() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let zip = zip_with(b"this is not a program");
        let release = release_for(&zip, version(0, 0, 1));
        let body = zip.clone();
        let stand_in = StandIn::start(move |_, stream, _| server::respond(stream, 200, "", &body));
        let temp = tempdir().unwrap();
        let (control, heard, place) = control_in(&temp, &stand_in);
        control.fetch(1, release);
        assert_eq!(wait_failed(&heard, 1), UpdateProblem::SelfCheck);
        assert!(!place.new.exists());
    }

    #[test]
    fn a_wrong_sha256_fails_the_download_check_and_leaves_no_new() {
        let zip = zip_with(b"the program that the release holds");
        let mut release = release_for(&zip, version(0, 0, 1));
        release.sha256[0] ^= 1;
        let body = zip.clone();
        let stand_in = StandIn::start(move |_, stream, _| server::respond(stream, 200, "", &body));
        let temp = tempdir().unwrap();
        let (control, heard, place) = control_in(&temp, &stand_in);
        control.fetch(1, release);
        assert_eq!(wait_failed(&heard, 1), UpdateProblem::BadDownload);
        assert!(!place.new.exists());
    }

    #[test]
    fn a_second_fetch_during_the_first_leaves_only_the_second_s_news() {
        let second = b"not a zip at all".to_vec();
        let sent = second.clone();
        let stand_in = StandIn::start(move |path, stream, _| {
            if path.contains("v0.0.1") {
                let head =
                    "HTTP/1.1 200 OK\r\nContent-Length: 100000\r\nConnection: close\r\n\r\n";
                if stream.write_all(head.as_bytes()).is_err() {
                    return;
                }
                let chunk = [b'x'; 2000];
                for _ in 0..50 {
                    if stream.write_all(&chunk).is_err() {
                        return;
                    }
                    let _ = stream.flush();
                    thread::sleep(Duration::from_millis(100));
                }
            } else {
                server::respond(stream, 200, "", &sent);
            }
        });
        let temp = tempdir().unwrap();
        let (control, heard, place) = control_in(&temp, &stand_in);
        control.fetch(1, release_of(100_000));
        loop {
            match heard.recv_timeout(PATIENCE).unwrap() {
                UpdateNews::Progress { fetch: 1, .. } => break,
                other => panic!("unexpected news before the second fetch: {other:?}"),
            }
        }
        control.fetch(2, release_for(&second, version(0, 0, 2)));
        while let Ok(news) = heard.try_recv() {
            assert!(
                matches!(news, UpdateNews::Progress { fetch: 1, .. }),
                "news before the second fetch: {news:?}"
            );
        }
        let until = Instant::now() + PATIENCE;
        let mut why = None;
        while why.is_none() {
            let left = until.saturating_duration_since(Instant::now());
            let news = heard.recv_timeout(left).expect("news before it ran out");
            match news {
                UpdateNews::Progress { fetch: 2, .. } => {}
                UpdateNews::Failed { fetch: 2, why: failed } => why = Some(failed),
                other => panic!("unexpected news after the second fetch: {other:?}"),
            }
        }
        assert_eq!(why, Some(UpdateProblem::BadDownload));
        assert!(!place.new.exists());
        assert_eq!(stand_in.count(), 2);
    }
}
