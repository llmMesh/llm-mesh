//! A node that runs, what is printed of it, and what is done beside it.

use std::panic::resume_unwind;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use mesh_net::{Handle, NetworkId};
use tokio::sync::oneshot;

use crate::friends::Friends;
use crate::report::{self, Lines, Report};

/// How often it is looked whether there is a reason to stop.
const LOOK_EVERY: Duration = Duration::from_millis(200);

pub struct Session<'a> {
    pub node: &'a Handle,
    /// The one that the node has joined.
    pub network: NetworkId,
    /// What this end is called where members are shown.
    pub name: &'a str,
    pub lines: &'a Lines,
    /// Where the node's friends are kept, if they are.
    pub friends: Option<&'a Mutex<Friends>>,
    /// Set by Ctrl+C.
    pub stop: &'a AtomicBool,
    /// How long it lasts if nothing else ends it.
    pub hold: Option<Duration>,
}

impl Session<'_> {
    /// Prints what happens to the node, until there is a reason to stop or `is_over`. Returns the
    /// reason.
    pub fn follow(&self, report: &mut Report, is_over: impl Fn() -> bool) -> &'static str {
        loop {
            let now = self.lines.now();
            let status = self.node.status();
            let mut lines: Vec<_> = self.node.take_steps().iter().map(report::step).collect();
            lines.extend(report.observe(now, &status));
            if !lines.iter().all(|line| self.lines.write(line)) {
                return "output_closed";
            }
            self.keep_friends();
            if is_over() {
                // That ends the work too.
                let has_ended = self.node.has_ended();
                return if has_ended { "node_ended" } else { "done" };
            }
            if self.stop.load(Ordering::Relaxed) {
                return "signal";
            }
            if self.hold.is_some_and(|hold| hold <= now) {
                return "hold";
            }
            let left = self.hold.map_or(LOOK_EVERY, |hold| hold - now);
            let wait = LOOK_EVERY.min(left).min(report.next_tick() - now);
            if self.node.next(status.revision, wait).is_none() && self.node.has_ended() {
                return "node_ended";
            }
        }
    }

    fn keep_friends(&self) {
        if let Some(friends) = self.friends {
            let mut friends = friends.lock().expect("nobody else has it");
            if let Err(error) = friends.take_in(&self.node.memory(), Instant::now()) {
                self.lines.say(&report::not_saved(&error));
            }
        }
    }

    /// Does `work` on a thread of its own and prints what happens meanwhile, until the work is done or
    /// there is another reason to stop. Then the node leaves the network: this end was only there for
    /// the work, and the others need not list it as one that may come back. Returns the reason, and
    /// what the work came to if it was done.
    pub fn beside<F: Future<Output: Send>>(
        &self,
        report: &mut Report,
        work: impl FnOnce() -> F + Send,
    ) -> (&'static str, Option<F::Output>) {
        thread::scope(|scope| {
            let (stop, stopped) = oneshot::channel::<()>();
            let worker = scope.spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_time()
                    .build()
                    .expect("the system lets a timer run");
                runtime.block_on(async {
                    tokio::select! {
                        biased;
                        _ = stopped => None,
                        done = work() => Some(done),
                    }
                })
            });
            let reason = self.follow(report, || worker.is_finished());
            drop(stop);
            // Before the network is left: that ends the streams too, and then the work could not tell
            // who ended them.
            let done = worker.join().unwrap_or_else(|panic| resume_unwind(panic));
            self.node.leave(self.network);
            self.lines.say(&format!("STOP reason={reason}"));
            (reason, done)
        })
    }
}
