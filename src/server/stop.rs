//! The stop signal: one is asked for, a second signal ends the wait for answers in progress.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Asked by a stop command or a signal. A second signal ends the wait for answers in progress.
#[derive(Clone, Default)]
pub struct StopSignal {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    asked: bool,
    again: bool,
    /// How many operating-system signals have been seen.
    signals: u32,
    /// Things that wait for a stop or a snapshot to change.
    wakes: Vec<Arc<Wake>>,
}

impl State {
    fn wakes(&self) -> Vec<Arc<Wake>> {
        self.wakes.clone()
    }
}

/// A generation counter with a condition variable, so that a loop that serves the server can be
/// woken by a stop or by a new snapshot.
pub(crate) struct Wake {
    generation: Mutex<u64>,
    changed: Condvar,
}

impl Wake {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self { generation: Mutex::new(0), changed: Condvar::new() })
    }

    pub(crate) fn notify(&self) {
        let mut generation = self.generation.lock().unwrap_or_else(PoisonError::into_inner);
        *generation = generation.wrapping_add(1);
        self.changed.notify_all();
    }

    pub(crate) fn generation(&self) -> u64 {
        *self.generation.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until the generation changes, the given time passes, or forever if `within` is `None`.
    pub(crate) fn wait(&self, since: u64, within: Option<Duration>) -> u64 {
        let mut generation = self.generation.lock().unwrap_or_else(PoisonError::into_inner);
        let until = within.map(|within| Instant::now() + within);
        loop {
            if *generation != since {
                return *generation;
            }
            match until {
                Some(until) => {
                    let now = Instant::now();
                    if now >= until {
                        return *generation;
                    }
                    let (next, _) = self
                        .changed
                        .wait_timeout(generation, until - now)
                        .unwrap_or_else(|poison| poison.into_inner());
                    generation = next;
                }
                None => {
                    generation =
                        self.changed.wait(generation).unwrap_or_else(|poison| poison.into_inner());
                }
            }
        }
    }
}

impl StopSignal {
    pub fn new() -> Self {
        Self::default()
    }

    /// SIGHUP: asks for a stop only if none was asked, and never counts as a signal.
    #[cfg(unix)]
    pub fn hang_up(&self) {
        let wakes = {
            let mut state = self.lock();
            if state.asked {
                return;
            }
            state.asked = true;
            state.wakes()
        };
        self.inner.changed.notify_all();
        for wake in wakes {
            wake.notify();
        }
    }

    /// The first stop, from a command. Later calls change nothing; a stop command does not count
    /// as a signal.
    pub fn ask(&self) {
        let wakes = {
            let mut state = self.lock();
            state.asked = true;
            state.wakes()
        };
        self.inner.changed.notify_all();
        for wake in wakes {
            wake.notify();
        }
    }

    /// A second signal: the wait for answers in progress ends.
    pub fn ask_again(&self) {
        let wakes = {
            let mut state = self.lock();
            state.asked = true;
            state.again = true;
            state.wakes()
        };
        self.inner.changed.notify_all();
        for wake in wakes {
            wake.notify();
        }
    }

    /// Wakes `wake` whenever a stop is asked for or a signal comes.
    pub(crate) fn register_wake(&self, wake: Arc<Wake>) {
        self.lock().wakes.push(wake);
    }

    pub fn is_asked(&self) -> bool {
        self.lock().asked
    }

    /// Whether a second signal was given.
    pub fn is_asked_again(&self) -> bool {
        self.lock().again
    }

    /// Waits until a stop is asked for, or `within` passes. Says whether it was asked for.
    pub fn wait(&self, within: Duration) -> bool {
        self.wait_for(within, |state| state.asked)
    }

    /// Waits until a second signal is given, or `within` passes. Says whether it was given.
    pub fn wait_again(&self, within: Duration) -> bool {
        self.wait_for(within, |state| state.again)
    }

    fn wait_for(&self, within: Duration, is_so: impl Fn(&State) -> bool) -> bool {
        let until = Instant::now() + within;
        let mut state = self.lock();
        loop {
            if is_so(&state) {
                return true;
            }
            let now = Instant::now();
            if now >= until {
                return false;
            }
            let (next, _) = self
                .inner
                .changed
                .wait_timeout(state, until - now)
                .unwrap_or_else(|poison| poison.into_inner());
            state = next;
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// One more signal from the system. The first asks for a stop; only the second ends the wait
    /// for answers in progress. A stop command before it does not count as the first signal.
    pub fn signal(&self) {
        let second = {
            let mut state = self.lock();
            state.asked = true;
            state.signals = state.signals.saturating_add(1);
            state.signals >= 2
        };
        if second {
            self.ask_again();
        } else {
            let wakes = self.lock().wakes();
            self.inner.changed.notify_all();
            for wake in wakes {
                wake.notify();
            }
        }
    }
}

/// Watches for the signals that stop the server. Returns at once; the watcher is a thread of its
/// own for as long as the program runs.
pub fn watch(stop: StopSignal) {
    let spawned = std::thread::Builder::new()
        .name("signals".into())
        .spawn(move || run(stop));
    if let Err(e) = spawned {
        super::log(format_args!("server: cannot watch for signals: {e}"));
    }
}

fn run(stop: StopSignal) {
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => {
            super::log(format_args!("server: cannot watch for signals: {e}"));
            return;
        }
    };
    runtime.block_on(async move {
        #[cfg(unix)]
        unix(stop).await;
        #[cfg(windows)]
        windows(stop).await;
    });
}

/// Whether SIGHUP was already ignored when this started, as `nohup` makes it.
#[cfg(unix)]
fn hangup_ignored() -> bool {
    // SAFETY: `sigaction` is plain data whose all-zero value is a valid action with no handler.
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    // SAFETY: a null new action only reads the present one into `action`.
    let got = unsafe { libc::sigaction(libc::SIGHUP, std::ptr::null(), &mut action) };
    got == 0 && action.sa_sigaction == libc::SIG_IGN
}

/// Points a terminal descriptor at `/dev/null`; a file or a pipe is left as it is.
#[cfg(unix)]
fn detach_terminal_fd(fd: libc::c_int) {
    // SAFETY: `isatty` only reads the state of `fd`.
    if unsafe { libc::isatty(fd) } != 1 {
        return;
    }
    // SAFETY: the path is NUL-terminated and `open` returns a new descriptor or -1.
    let null = unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC) };
    if null < 0 {
        return;
    }
    // SAFETY: both descriptors are open; `dup2` makes `fd` refer to `/dev/null`.
    let _ = unsafe { libc::dup2(null, fd) };
    if null != fd {
        // SAFETY: `null` was opened above and is not `fd`.
        unsafe { libc::close(null) };
    }
}

#[cfg(unix)]
fn detach_terminals() {
    for fd in [libc::STDOUT_FILENO, libc::STDERR_FILENO] {
        detach_terminal_fd(fd);
    }
}

#[cfg(unix)]
async fn unix(stop: StopSignal) {
    use tokio::signal::unix::{SignalKind, signal};

    let mut term = match signal(SignalKind::terminate()) {
        Ok(signal) => Some(signal),
        Err(e) => {
            super::log(format_args!("server: cannot watch for SIGTERM: {e}"));
            None
        }
    };
    let mut int = match signal(SignalKind::interrupt()) {
        Ok(signal) => Some(signal),
        Err(e) => {
            super::log(format_args!("server: cannot watch for SIGINT: {e}"));
            None
        }
    };
    let mut hup = if hangup_ignored() {
        None
    } else {
        match signal(SignalKind::hangup()) {
            Ok(signal) => Some(signal),
            Err(e) => {
                super::log(format_args!("server: cannot watch for SIGHUP: {e}"));
                None
            }
        }
    };
    if term.is_none() && int.is_none() && hup.is_none() {
        return;
    }
    loop {
        tokio::select! {
            _ = async {
                match term.as_mut() {
                    Some(signal) => { signal.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => stop.signal(),
            _ = async {
                match int.as_mut() {
                    Some(signal) => { signal.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => stop.signal(),
            _ = async {
                match hup.as_mut() {
                    Some(signal) => { signal.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => {
                detach_terminals();
                stop.hang_up();
            }
        }
    }
}

#[cfg(windows)]
async fn windows(stop: StopSignal) {
    use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close, ctrl_logoff, ctrl_shutdown};

    let mut c = match ctrl_c() {
        Ok(signal) => Some(signal),
        Err(e) => {
            super::log(format_args!("server: cannot watch for Ctrl+C: {e}"));
            None
        }
    };
    let mut br = match ctrl_break() {
        Ok(signal) => Some(signal),
        Err(e) => {
            super::log(format_args!("server: cannot watch for Ctrl+Break: {e}"));
            None
        }
    };
    let mut cl = match ctrl_close() {
        Ok(signal) => Some(signal),
        Err(e) => {
            super::log(format_args!("server: cannot watch for a closed console: {e}"));
            None
        }
    };
    let mut lo = match ctrl_logoff() {
        Ok(signal) => Some(signal),
        Err(e) => {
            super::log(format_args!("server: cannot watch for logoff: {e}"));
            None
        }
    };
    let mut sh = match ctrl_shutdown() {
        Ok(signal) => Some(signal),
        Err(e) => {
            super::log(format_args!("server: cannot watch for shutdown: {e}"));
            None
        }
    };
    if c.is_none() && br.is_none() && cl.is_none() && lo.is_none() && sh.is_none() {
        return;
    }
    loop {
        tokio::select! {
            _ = async {
                match c.as_mut() {
                    Some(signal) => { signal.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => stop.signal(),
            _ = async {
                match br.as_mut() {
                    Some(signal) => { signal.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => stop.signal(),
            _ = async {
                match cl.as_mut() {
                    Some(signal) => { signal.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => stop.signal(),
            _ = async {
                match lo.as_mut() {
                    Some(signal) => { signal.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => stop.signal(),
            _ = async {
                match sh.as_mut() {
                    Some(signal) => { signal.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => stop.signal(),
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::StopSignal;

    #[cfg(unix)]
    #[test]
    fn sighup_asks_for_a_stop_without_counting_as_a_signal() {
        let stop = StopSignal::new();
        stop.hang_up();
        assert!(stop.is_asked());
        assert!(!stop.is_asked_again());
        stop.signal();
        assert!(!stop.is_asked_again(), "SIGHUP counted as the first signal");
        stop.signal();
        assert!(stop.is_asked_again(), "the second signal ends the wait");

        let commanded = StopSignal::new();
        commanded.signal();
        commanded.hang_up();
        assert!(!commanded.is_asked_again(), "SIGHUP counted as the second signal");
        commanded.hang_up();
        assert!(!commanded.is_asked_again());
        commanded.signal();
        assert!(commanded.is_asked_again());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_terminal_is_detached_but_a_file_and_a_pipe_are_left_alone() {
        use std::io::Write;
        use std::os::fd::AsRawFd;

        use super::detach_terminal_fd;

        let mut pipe = [0 as libc::c_int; 2];
        // SAFETY: `pipe` is writable and has room for two descriptors.
        assert_eq!(unsafe { libc::pipe(pipe.as_mut_ptr()) }, 0);
        detach_terminal_fd(pipe[0]);
        let byte = b'p';
        // SAFETY: the descriptors are open and the buffers are valid for one byte.
        assert_eq!(unsafe { libc::write(pipe[1], (&byte as *const u8).cast(), 1) }, 1);
        let mut got = 0u8;
        // SAFETY: the descriptors are open and the buffers are valid for one byte.
        assert_eq!(unsafe { libc::read(pipe[0], (&mut got as *mut u8).cast(), 1) }, 1);
        assert_eq!(got, b'p');
        // SAFETY: the descriptors came from `pipe` and are closed once.
        unsafe {
            libc::close(pipe[0]);
            libc::close(pipe[1]);
        }

        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("out");
        let mut file = std::fs::File::create(&path).unwrap();
        detach_terminal_fd(file.as_raw_fd());
        file.write_all(b"kept").unwrap();
        drop(file);
        assert_eq!(std::fs::read(&path).unwrap(), b"kept");

        // SAFETY: `posix_openpt` returns a descriptor or -1.
        let master = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY) };
        assert!(master >= 0, "no pty: {}", std::io::Error::last_os_error());
        // SAFETY: `master` is an open pty master.
        assert_eq!(unsafe { libc::grantpt(master) }, 0);
        // SAFETY: `master` is an open pty master.
        assert_eq!(unsafe { libc::unlockpt(master) }, 0);
        let mut name = [0 as libc::c_char; 128];
        // SAFETY: `name` is writable and `master` is an open pty master.
        assert_eq!(unsafe { libc::ptsname_r(master, name.as_mut_ptr(), name.len()) }, 0);
        // SAFETY: `name` is NUL-terminated from `ptsname_r`.
        let slave = unsafe { libc::open(name.as_ptr(), libc::O_RDWR | libc::O_NOCTTY) };
        assert!(slave >= 0, "no pty slave: {}", std::io::Error::last_os_error());
        // SAFETY: `slave` is an open terminal descriptor.
        assert_eq!(unsafe { libc::isatty(slave) }, 1);
        detach_terminal_fd(slave);
        // SAFETY: `slave` is still an open descriptor after `dup2`.
        assert_eq!(unsafe { libc::isatty(slave) }, 0);
        let byte = b't';
        // SAFETY: `slave` is open and points at `/dev/null`; the buffer is valid for one byte.
        assert_eq!(unsafe { libc::write(slave, (&byte as *const u8).cast(), 1) }, 1);
        // SAFETY: both descriptors are open and are closed once.
        unsafe {
            libc::close(slave);
            libc::close(master);
        }
    }
}
