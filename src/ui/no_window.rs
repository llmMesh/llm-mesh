//! Tells the user why the window did not open, or that a server has its settings folder, when the
//! app was started from the menu and has no terminal to write to.

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use notify_rust::{Notification, Urgency};

use crate::app_name;
use crate::instance::SERVER_IN_USE;

/// How long the notification may take before the app goes on.
const LIMIT: Duration = Duration::from_secs(5);

/// Shows the notification. Never keeps the app alive or panics if the notification cannot be sent.
pub(super) fn show() {
    if !in_time(LIMIT, || notification().show()) {
        eprintln!("ui: the notification that the window cannot be opened was not shown");
    }
}

/// Tells the user that a server runs with the settings that this copy was started with.
pub(crate) fn server_in_use() {
    show_problem(SERVER_IN_USE.to_owned());
}

/// Tells the user why the app cannot use its settings folder.
pub(crate) fn settings_problem(reason: String) {
    show_problem(reason);
}

fn show_problem(text: String) {
    if !in_time(LIMIT, move || problem_notification(&text).show()) {
        eprintln!("ui: the notification that the app cannot use its settings folder was not shown");
    }
}

/// The notification that says what has the settings folder.
fn problem_notification(body: &str) -> Notification {
    let mut notification = Notification::new();
    notification
        .appname(app_name::DISPLAY)
        .icon(app_name::DIR_UNIX)
        .summary(app_name::DISPLAY)
        .body(body)
        .urgency(Urgency::Critical);
    notification
}

/// The notification: the command comes first, because GNOME shows only the first line at a glance.
fn notification() -> Notification {
    let mut notification = Notification::new();
    notification
        .appname(app_name::DISPLAY)
        .icon(app_name::DIR_UNIX)
        .summary(&format!("{} can't open its window", app_name::DISPLAY))
        .body(&format!(
            "Try: sudo apt install mesa-vulkan-drivers\n\
             Most likely a graphics driver is missing. On Ubuntu that command installs one. \
             Then start {} again.",
            app_name::DISPLAY
        ))
        .urgency(Urgency::Critical);
    notification
}

/// Runs `send` in a thread of its own and waits at most `limit` for it. Whether it returned
/// without an error in time; a panic, a thread that cannot start or running out of time is false.
fn in_time<T, E>(limit: Duration, send: impl FnOnce() -> Result<T, E> + Send + 'static) -> bool {
    let (done, wait) = mpsc::channel();
    // A thread of its own: `show` blocks on D-Bus and has no limit of its own.
    let started = thread::Builder::new().spawn(move || {
        let _ = done.send(send().is_ok());
    });
    if started.is_err() {
        return false;
    }
    matches!(wait.recv_timeout(limit), Ok(true))
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use notify_rust::Hint;

    use super::*;

    #[test]
    fn the_server_notification_has_the_sentence() {
        let notification = problem_notification(SERVER_IN_USE);
        assert_eq!(notification.summary, app_name::DISPLAY);
        assert_eq!(notification.body, SERVER_IN_USE);
        assert!(notification.hints.contains(&Hint::Urgency(Urgency::Critical)));
    }

    #[test]
    fn the_first_line_of_the_body_is_the_command() {
        let notification = notification();
        assert_eq!(notification.summary, format!("{} can't open its window", app_name::DISPLAY));
        assert_eq!(
            notification.body.lines().next(),
            Some("Try: sudo apt install mesa-vulkan-drivers")
        );
        assert!(notification.hints.contains(&Hint::Urgency(Urgency::Critical)));
        assert!(!notification.hints.iter().any(|hint| matches!(hint, Hint::DesktopEntry(_))));
    }

    #[test]
    fn a_sender_that_hangs_is_given_up_after_the_limit() {
        let (held, wait) = mpsc::channel::<()>();
        let begun = Instant::now();
        let okay = in_time(Duration::from_millis(50), move || {
            let _ = wait.recv();
            Ok::<(), ()>(())
        });
        assert!(!okay);
        assert!(begun.elapsed() >= Duration::from_millis(50));
        drop(held);
    }

    #[test]
    fn a_failing_sender_is_not_a_success() {
        assert!(!in_time(Duration::from_millis(50), || Err::<(), &str>("no bus")));
    }

    #[test]
    fn a_panicking_sender_does_not_bring_the_caller_down() {
        assert!(!in_time(Duration::from_millis(50), || -> Result<(), ()> {
            panic!("no desktop")
        }));
    }

    #[test]
    fn a_sender_that_succeeds_in_time_is_a_success() {
        assert!(in_time(Duration::from_secs(5), || Ok::<(), ()>(())));
    }
}
