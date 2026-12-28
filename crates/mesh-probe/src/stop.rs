//! Ctrl+C.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

/// Sets `flag` when the user asks the program to end: Ctrl+C or Ctrl+Break on Windows, SIGINT or
/// SIGTERM elsewhere. SIGHUP is left alone, so that `nohup` works.
pub fn on_signal(flag: &'static AtomicBool) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    // Both listen from here on.
    let (mut first, mut second) = {
        let _entered = runtime.enter();
        signals()?
    };
    thread::Builder::new()
        .name("signals".into())
        .spawn(move || {
            runtime.spawn(async move {
                second.recv().await;
                flag.store(true, Ordering::Relaxed);
            });
            runtime.block_on(async {
                first.recv().await;
                flag.store(true, Ordering::Relaxed);
            });
        })?;
    Ok(())
}

#[cfg(windows)]
fn signals() -> io::Result<(
    tokio::signal::windows::CtrlC,
    tokio::signal::windows::CtrlBreak,
)> {
    use tokio::signal::windows::{ctrl_break, ctrl_c};
    Ok((ctrl_c()?, ctrl_break()?))
}

#[cfg(unix)]
fn signals() -> io::Result<(tokio::signal::unix::Signal, tokio::signal::unix::Signal)> {
    use tokio::signal::unix::{SignalKind, signal};
    Ok((
        signal(SignalKind::interrupt())?,
        signal(SignalKind::terminate())?,
    ))
}
