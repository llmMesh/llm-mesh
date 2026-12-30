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
    if term.is_none() && int.is_none() {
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
