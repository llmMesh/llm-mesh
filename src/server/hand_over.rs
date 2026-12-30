//! Handing over from the old program to the one that took its place.

use std::path::PathBuf;
use std::process::{Command, ExitCode};

use crate::update::replace::Place;

/// How the old program hands over to the new one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// Linux: the same process, with the same arguments.
    #[cfg(unix)]
    Exec,
    /// Windows in a console: the new program runs in the same console, and its exit code is
    /// passed on.
    #[cfg(windows)]
    Child,
    /// A Windows service ends with an error, so that Windows starts the service again.
    #[cfg(windows)]
    #[allow(dead_code)] // task 9: the service
    EndForService,
}

/// The program's path before any swap. On Linux it is no longer right after one.
pub fn program_path() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("llm-mesh-server"))
}

/// Starts the program that is now under the name, or ends with a failure code for whoever starts
/// this one again.
pub fn hand_over(place: &Place, how: How) -> ExitCode {
    match how {
        #[cfg(unix)]
        How::Exec => ExitCode::from(exec(place)),
        #[cfg(windows)]
        How::Child => ExitCode::from(child_code(place)),
        #[cfg(windows)]
        How::EndForService => ExitCode::from(1), // task 9: a service error
    }
}

#[cfg(unix)]
fn exec(place: &Place) -> u8 {
    use std::os::unix::process::CommandExt;

    let mut command = Command::new(place.program());
    command.args(std::env::args_os().skip(1));
    let error = command.exec();
    super::log(format_args!("server: cannot start the new version: {error}"));
    1
}

/// Starts the new program in the same console, waits for it, and gives its exit code.
#[cfg(any(windows, test))]
fn child_code(place: &Place) -> u8 {
    #[cfg(windows)]
    hold_console_signals();
    let mut command = Command::new(place.program());
    command.args(std::env::args_os().skip(1));
    match command.spawn() {
        Ok(mut child) => match child.wait() {
            Ok(status) => status
                .code()
                .and_then(|code| u8::try_from(code).ok())
                .unwrap_or(1),
            Err(error) => {
                super::log(format_args!("server: cannot wait for the new version: {error}"));
                1
            }
        },
        Err(error) => {
            super::log(format_args!("server: cannot start the new version: {error}"));
            1
        }
    }
}

/// The parent waits for the new program and passes on its exit code. It takes Ctrl+C and closing
/// the console itself, with a handler of its own: the inherited "ignore" would reach the new
/// program too, which has to stop in its own way. For closing, logoff and shutdown Windows ends
/// the process soon after the handler returns, so the handler waits until Windows ends it.
#[cfg(windows)]
fn hold_console_signals() {
    use std::time::Duration;

    use windows_sys::Win32::System::Console::{
        CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT, SetConsoleCtrlHandler,
    };
    use windows_sys::core::BOOL;

    unsafe extern "system" fn hold(event: u32) -> BOOL {
        match event {
            CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT => loop {
                std::thread::sleep(Duration::from_secs(60));
            },
            _ => 1,
        }
    }
    // SAFETY: `hold` has the console handler signature and stays registered for the rest of this
    // process. Its waiting ends when Windows ends the process.
    if unsafe { SetConsoleCtrlHandler(Some(hold), 1) } == 0 {
        super::log(format_args!(
            "server: cannot set the console handler: {}",
            std::io::Error::last_os_error()
        ));
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::PoisonError;
    use std::time::Duration;

    use tempfile::tempdir;

    use super::*;
    use crate::config::Config;
    use crate::server::answer::Steering;
    use crate::server::control;
    use crate::server::run::{self, Ended};
    use crate::server::stop::StopSignal;
    use crate::server::update::Source;
    use crate::update::test_support::{
        echo, exit, log_args, program_name, release_server, script, script_content, server_archive,
    };
    use crate::update::Version;
    use crate::whole_machines::CHILDREN;

    const CHILD_ENV: &str = "LLM_MESH_HAND_OVER_CHILD";
    #[cfg(unix)]
    const EXEC_ENV: &str = "LLM_MESH_HAND_OVER_EXEC";
    const MARK_ENV: &str = "HAND_OVER_TEST_VAR";
    const MARK: &str = "hello";

    fn env_line() -> String {
        if cfg!(windows) {
            format!("echo %{MARK_ENV}% > \"%~dp0env.txt\"")
        } else {
            format!("printf '%s' \"${MARK_ENV}\" > \"$(dirname \"$0\")/env.txt\"")
        }
    }

    #[test]
    fn child_helper() {
        let Some(program) = std::env::var_os(CHILD_ENV) else { return };
        let place = Place::of(PathBuf::from(program));
        std::process::exit(i32::from(child_code(&place)));
    }

    #[cfg(unix)]
    #[test]
    fn exec_helper() {
        let Some(program) = std::env::var_os(EXEC_ENV) else { return };
        let place = Place::of(PathBuf::from(program));
        let _ = hand_over(&place, How::Exec);
        std::process::exit(99);
    }

    #[test]
    fn a_child_gets_the_same_arguments_and_environment_and_passes_on_its_code() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let program = temp.path().join(program_name());
        script(&program, &[log_args("args.txt"), env_line(), exit(7)]);
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["server::hand_over::tests::child_helper", "--exact", "--nocapture"])
            .env(CHILD_ENV, &program)
            .env(MARK_ENV, MARK)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(7), "{output:?}");
        let args = fs::read_to_string(temp.path().join("args.txt")).unwrap();
        assert!(args.contains("child_helper"), "{args:?}");
        assert!(args.contains("--nocapture"), "{args:?}");
        let env = fs::read_to_string(temp.path().join("env.txt")).unwrap();
        assert_eq!(env.trim(), MARK);
    }

    #[cfg(unix)]
    #[test]
    fn exec_keeps_the_same_arguments_and_environment() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let program = temp.path().join(program_name());
        script(&program, &[log_args("args.txt"), env_line(), exit(0)]);
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["server::hand_over::tests::exec_helper", "--exact", "--nocapture"])
            .env(EXEC_ENV, &program)
            .env(MARK_ENV, MARK)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let args = fs::read_to_string(temp.path().join("args.txt")).unwrap();
        assert!(args.contains("exec_helper"), "{args:?}");
        assert!(args.contains("--nocapture"), "{args:?}");
        let env = fs::read_to_string(temp.path().join("env.txt")).unwrap();
        assert_eq!(env.trim(), MARK);
    }

    #[test]
    fn after_a_hand_over_the_lock_and_the_channel_are_free_at_once() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let dir = temp.path().join("settings");
        fs::create_dir_all(&dir).unwrap();
        let config = Config {
            display_name: "attic".into(),
            port: 45678,
            look_for_updates: true,
            ..Config::defaults()
        };
        config.save_to(&dir.join("config.json")).unwrap();
        let program = temp.path().join(program_name());
        script(&program, &[echo("0.0.0")]);
        let place = Place::of(program);
        let version = Version {
            major: Version::running().major + 1,
            minor: 0,
            patch: 0,
        };
        let new_bytes = script_content(&[echo(&version.to_string())]).into_bytes();
        let archive = server_archive(version, &new_bytes);
        let stand_in = release_server(version, archive);
        let source = Source::stand_in(&stand_in.base());
        let stop = StopSignal::new();
        let ended = run::run_with(source, Some(dir.clone()), &place, stop);
        assert_eq!(ended, Ended::HandOver);

        let instance = crate::instance::start_server(&dir, Duration::ZERO)
            .expect("the lock is free after the hand-over");
        let steer = Steering::new(StopSignal::new(), crate::proxy::Gate::default());
        let listening = control::listen(&dir, None, steer)
            .expect("the control channel is free after the hand-over");
        drop(listening);
        drop(instance);
    }

    #[test]
    fn a_child_that_cannot_start_is_a_failure() {
        let temp = tempdir().unwrap();
        let name = if cfg!(windows) { "llm-mesh-server.exe" } else { "llm-mesh-server" };
        let place = Place::of(temp.path().join("no such program").join(name));
        assert_eq!(child_code(&place), 1);
    }
}
