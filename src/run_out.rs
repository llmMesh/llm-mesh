//! How a thread of the app that has a runtime of its own ends.

use tokio::runtime::Runtime;

/// Runs `work` to its end and drops what still runs beside it. Does not wait for what cannot be
/// broken off: looking a name up can take long after nobody wants to know any more.
pub fn run_out(runtime: Runtime, work: impl Future<Output = ()>) {
    runtime.block_on(work);
    runtime.shutdown_background();
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use tokio::runtime;

    use super::*;

    /// As a name that is being looked up does: tokio cannot break that off.
    #[test]
    fn what_cannot_be_broken_off_does_not_hold_up_the_end() {
        let (release, held) = mpsc::channel::<()>();
        let (sender, has_ended) = mpsc::channel();
        thread::spawn(move || {
            let runtime = runtime::Builder::new_current_thread().build().unwrap();
            run_out(runtime, async move {
                let (begun, has_begun) = tokio::sync::oneshot::channel();
                tokio::task::spawn_blocking(move || {
                    begun.send(()).ok();
                    held.recv().ok();
                });
                has_begun.await.unwrap();
            });
            sender.send(()).unwrap();
        });
        has_ended.recv_timeout(Duration::from_secs(10)).expect("the end");
        drop(release);
    }
}
