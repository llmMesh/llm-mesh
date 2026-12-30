//! Reading the command line for an update, trying the new program, and watching it start.

use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use super::UpdateProblem;
use super::Version;
use super::log;
use super::replace::{Place, WAIT_FOR_FILE};

/// How long the new program has to say that it has started.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
const STARTED_WITHIN: Duration = Duration::from_secs(60);
/// How often the waiting looks whether the new program has ended or spoken.
const POLL: Duration = Duration::from_millis(20);
/// How long the output of a program that has ended is read for its word.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
const LAST_WORDS: Duration = Duration::from_secs(5);
/// How much of what a self-check prints is read, 1 KB.
const MAX_SELF_CHECK_OUTPUT: u64 = 1024;
/// The longest line of standard output that is kept, 1 KB.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
const MAX_LINE: usize = 1024;

/// What the command line asks this copy to do.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub enum Asked {
    /// Print the version and end, without settings or a window.
    SelfCheck,
    /// Run the app, and remember how it came if an update started it.
    Run(Option<After>),
}

/// How this copy of the app came to run after an update.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum After {
    /// The old program was replaced by version `from`.
    UpdatedFrom(Version),
    /// The new version did not start, so the old one is back.
    UpdateFailed(Version),
}

/// What the command line asks, ignoring what it does not know.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub fn asked(args: impl Iterator<Item = OsString>) -> Asked {
    let mut self_check = false;
    let mut after = None;
    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--self-check") => self_check = true,
            Some("--updated-from") => {
                if let Some(version) = next_version(&mut args) {
                    after = Some(After::UpdatedFrom(version));
                }
            }
            Some("--update-failed") => {
                if let Some(version) = next_version(&mut args) {
                    after = Some(After::UpdateFailed(version));
                }
            }
            _ => {}
        }
    }
    if self_check { Asked::SelfCheck } else { Asked::Run(after) }
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn next_version<I: Iterator<Item = OsString>>(args: &mut std::iter::Peekable<I>) -> Option<Version> {
    let version = args.peek()?.to_str()?.parse().ok()?;
    args.next();
    Some(version)
}

/// Starts the new program once with `--self-check` and sees that it prints `expected` and ends
/// within `within` with code 0. `stop` is looked at within the polling interval; when it says
/// so, the child is killed, waited for, and an error is returned.
pub fn self_check(
    new: &Path,
    expected: Version,
    within: Duration,
    stop: impl Fn() -> bool,
) -> Result<(), UpdateProblem> {
    if stop() {
        return Err(UpdateProblem::SelfCheck);
    }
    let mut command = Command::new(new);
    command.arg("--self-check");
    command.stdin(Stdio::null());
    command.stdout(Stdio::piped());
    command.stderr(Stdio::null());
    no_console(&mut command);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            log(format_args!("update: cannot start {}: {error}", file_name(new)));
            return Err(UpdateProblem::SelfCheck);
        }
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(UpdateProblem::SelfCheck);
    };
    let (sender, printed) = mpsc::channel();
    thread::spawn(move || {
        let mut limited = stdout.take(MAX_SELF_CHECK_OUTPUT);
        let mut bytes = Vec::new();
        let result = limited.read_to_end(&mut bytes).map(|_| bytes);
        let _ = sender.send(result);
    });
    let deadline = Instant::now() + within;
    let mut status = None;
    let mut output = None;
    let mut output_error = None;
    loop {
        if stop() {
            let _ = child.kill();
            let _ = child.wait();
            log(format_args!("update: {} was stopped in --self-check", file_name(new)));
            return Err(UpdateProblem::SelfCheck);
        }
        if status.is_none() {
            match child.try_wait() {
                Ok(Some(ended)) => status = Some(ended),
                Ok(None) => {}
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    log(format_args!(
                        "update: cannot see whether {} ended: {error}",
                        file_name(new)
                    ));
                    return Err(UpdateProblem::SelfCheck);
                }
            }
        }
        if output.is_none() && output_error.is_none() {
            match printed.try_recv() {
                Ok(Ok(bytes)) => output = Some(bytes),
                Ok(Err(error)) => output_error = Some(error),
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => output = Some(Vec::new()),
            }
        }
        if status.is_some() && (output.is_some() || output_error.is_some()) {
            break;
        }
        if Instant::now() >= deadline {
            if status.is_none() {
                let _ = child.kill();
                let _ = child.wait();
            }
            log(format_args!(
                "update: {} did not finish --self-check within {within:?}",
                file_name(new)
            ));
            return Err(UpdateProblem::SelfCheck);
        }
        thread::sleep(POLL);
    }
    if let Some(error) = output_error {
        log(format_args!("update: cannot read what {} printed: {error}", file_name(new)));
        return Err(UpdateProblem::SelfCheck);
    }
    let Some(status) = status else { return Err(UpdateProblem::SelfCheck) };
    if !status.success() {
        log(format_args!("update: {} ended with {status}", file_name(new)));
        return Err(UpdateProblem::SelfCheck);
    }
    let output = output.unwrap_or_default();
    let shown = String::from_utf8_lossy(&output);
    let shown = shown.trim();
    if shown != expected.to_string() {
        log(format_args!(
            "update: {} printed {shown:?} instead of {expected}",
            file_name(new)
        ));
        return Err(UpdateProblem::SelfCheck);
    }
    Ok(())
}

/// The word that the new program says over its standard output once it has started.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub struct Started(());

#[cfg_attr(not(feature = "window"), allow(dead_code))]
impl Started {
    /// The token to say the word with, once the window is open and the core has published.
    pub fn new() -> Self {
        Self(())
    }

    /// Says "started". Errors are ignored: there may be no pipe or console.
    pub fn say(self) {
        let mut stdout = io::stdout();
        let _ = stdout.write_all(b"started\n");
        let _ = stdout.flush();
    }
}

/// Starting the new program and watching it start, or putting the old one back.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub struct Restart {
    pub place: Place,
    pub from: Version,
    pub to: Version,
    pub ended_well: bool,
    /// The `--config-dir` given, passed on to the new program and to the old one.
    pub config_dir: Option<PathBuf>,
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
impl Restart {
    /// Starts the new program and watches it. If it fails, puts the old one back and starts it.
    pub fn go(self) {
        let _ = self.watch(STARTED_WITHIN);
    }

    /// Starts the new program, watching it for at most `within` if `ended_well`. Returns the
    /// program if it was left running.
    fn watch(self, within: Duration) -> Option<Child> {
        let mut command = Command::new(&self.place.program);
        command.arg("--updated-from").arg(self.from.to_string());
        if let Some(dir) = &self.config_dir {
            command.arg("--config-dir").arg(dir);
        }
        command.stdin(Stdio::null());
        if self.ended_well {
            command.stdout(Stdio::piped());
        } else {
            command.stdout(Stdio::null());
        }
        no_console(&mut command);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                self.bring_back(WAIT_FOR_FILE);
                log(format_args!("update: cannot start the new version: {error}"));
                return None;
            }
        };
        if !self.ended_well {
            return Some(child);
        }
        let Some(stdout) = child.stdout.take() else {
            return Some(child);
        };
        let (sender, said) = mpsc::channel();
        let _reader = thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let said_word = read_word(&mut reader);
            let _ = sender.send(said_word);
        });
        let deadline = Instant::now() + within;
        let word = loop {
            match said.try_recv() {
                Ok(true) => return Some(child),
                _ => {}
            }
            match child.try_wait() {
                Ok(Some(_)) => break said.recv_timeout(LAST_WORDS).unwrap_or(false),
                Ok(None) => {}
                Err(error) => {
                    log(format_args!(
                        "update: cannot see whether the new version ended: {error}"
                    ));
                    return Some(child);
                }
            }
            if Instant::now() >= deadline {
                return Some(child);
            }
            thread::sleep(POLL);
        };
        if !word {
            self.bring_back(WAIT_FOR_FILE);
        }
        None
    }

    /// Puts the old program back and starts it, telling it which version failed.
    fn bring_back(&self, within: Duration) {
        let (program, put_back) = match self.place.swap_back_within(within) {
            Ok(()) => (self.place.program.clone(), None),
            Err(error) => (self.place.old.clone(), Some(error)),
        };
        let mut command = Command::new(program);
        command.arg("--update-failed").arg(self.to.to_string());
        if let Some(dir) = &self.config_dir {
            command.arg("--config-dir").arg(dir);
        }
        command.stdin(Stdio::null());
        command.stdout(Stdio::null());
        no_console(&mut command);
        let started = command.spawn();
        if let Some(error) = put_back {
            log(format_args!(
                "update: cannot put {} back in place: {error}",
                file_name(&self.place.program)
            ));
        }
        if let Err(error) = started {
            log(format_args!("update: cannot start the old version: {error}"));
        }
    }
}

/// Reads lines as bytes until one is `started`, skipping lines that are too long.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn read_word(reader: &mut impl BufRead) -> bool {
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = {
            let mut limited = (&mut *reader).take(MAX_LINE as u64);
            match limited.read_until(b'\n', &mut line) {
                Ok(read) => read,
                Err(_) => return false,
            }
        };
        if read == 0 {
            return false;
        }
        let complete = line.last() == Some(&b'\n');
        if !complete && read == MAX_LINE {
            let closed = loop {
                let (newline, len) = {
                    let buf = match reader.fill_buf() {
                        Ok(buf) => buf,
                        Err(_) => return false,
                    };
                    if buf.is_empty() {
                        break true;
                    }
                    match buf.iter().position(|&byte| byte == b'\n') {
                        Some(pos) => (Some(pos + 1), 0),
                        None => (None, buf.len()),
                    }
                };
                match newline {
                    Some(consume) => {
                        reader.consume(consume);
                        break false;
                    }
                    None => reader.consume(len),
                }
            };
            if closed {
                return false;
            }
            continue;
        }
        if trim_line(&line) == b"started".as_slice() {
            return true;
        }
        if !complete {
            return false;
        }
    }
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn trim_line(mut line: &[u8]) -> &[u8] {
    while let Some((&last, rest)) = line.split_last() {
        if last == b'\n' || last == b'\r' {
            line = rest;
        } else {
            break;
        }
    }
    line
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Children are started without a console window of their own.
#[cfg(windows)]
fn no_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn no_console(_command: &mut Command) {}

#[cfg(test)]
mod tests {
    use std::fs;
    #[cfg(windows)]
    use std::path::Path;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, PoisonError};

    use tempfile::{TempDir, tempdir};

    use super::*;
    use crate::update::test_support::{
        PATIENCE, echo, exit, log_args, program_name, script, spin, wait_args,
    };
    #[cfg(windows)]
    use crate::update::test_support::wait_for;
    use crate::whole_machines::CHILDREN;

    const FOLDER: &str = "Mes amis é";

    fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    #[cfg(windows)]
    fn hold_without_sharing(path: &Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt;

        fs::OpenOptions::new().read(true).share_mode(0).open(path).unwrap()
    }

    #[cfg(windows)]
    fn cmd_children() -> usize {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        };

        let mut count = 0;
        // SAFETY: the snapshot handle is checked, the entry has its size set, and the snapshot is
        // closed with `CloseHandle`.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
                return 0;
            }
            let mut entry = PROCESSENTRY32W::default();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut ok = Process32FirstW(snapshot, &mut entry);
            while ok != 0 {
                if entry.th32ParentProcessID == std::process::id() {
                    let name = String::from_utf16_lossy(&entry.szExeFile);
                    let name = name.split('\0').next().unwrap_or("");
                    if name.eq_ignore_ascii_case("cmd.exe") {
                        count += 1;
                    }
                }
                ok = Process32NextW(snapshot, &mut entry);
            }
            let _ = CloseHandle(snapshot);
        }
        count
    }

    fn wait_no_children() {
        #[cfg(windows)]
        wait_for("the children to end", || cmd_children() == 0);
    }

    struct Running(Child);

    impl Running {
        fn stop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            self.stop();
        }
    }

    struct Setup {
        place: Place,
        program: PathBuf,
        old: PathBuf,
        dir: PathBuf,
    }

    fn setup(temp: &TempDir, new_lines: &[String], old_lines: &[String]) -> Setup {
        let dir = temp.path().join(FOLDER);
        let place = Place::of(dir.join(program_name()));
        script(&place.program, new_lines);
        script(&place.old, old_lines);
        Setup {
            program: place.program.clone(),
            old: place.old.clone(),
            dir,
            place,
        }
    }

    #[test]
    fn asked_reads_each_argument_and_ignores_the_rest() {
        let args = |list: &[&str]| list.iter().map(|text| OsString::from(*text)).collect::<Vec<_>>();
        assert_eq!(asked(args(&["--self-check"]).into_iter()), Asked::SelfCheck);
        assert_eq!(
            asked(args(&["--updated-from", "0.2.0"]).into_iter()),
            Asked::Run(Some(After::UpdatedFrom(v("0.2.0"))))
        );
        assert_eq!(
            asked(args(&["--update-failed", "0.3.0"]).into_iter()),
            Asked::Run(Some(After::UpdateFailed(v("0.3.0"))))
        );
        assert_eq!(asked(args(&["C:\\llm_mesh.exe"]).into_iter()), Asked::Run(None));
        assert_eq!(asked(args(&["--other", "0.2.0"]).into_iter()), Asked::Run(None));
        assert_eq!(
            asked(args(&["--self-check", "--updated-from", "0.2.0"]).into_iter()),
            Asked::SelfCheck
        );
    }

    #[test]
    fn a_bad_version_is_as_if_it_were_not_there() {
        for list in [
            vec!["--updated-from"],
            vec!["--updated-from", "v0.2.0"],
            vec!["--updated-from", "0.2"],
            vec!["--updated-from", "nope"],
            vec!["--update-failed", ""],
        ] {
            let args = list.into_iter().map(|text| OsString::from(text));
            assert_eq!(asked(args), Asked::Run(None));
        }
        let args = ["--updated-from", "bad", "--updated-from", "0.2.0"]
            .map(|text| OsString::from(text));
        assert_eq!(asked(args.into_iter()), Asked::Run(Some(After::UpdatedFrom(v("0.2.0")))));
    }

    #[test]
    fn self_check_accepts_the_right_version() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let dir = temp.path().join(FOLDER);
        let new = dir.join(program_name());
        script(&new, &[log_args("args.txt"), echo("0.3.0")]);
        assert_eq!(self_check(&new, v("0.3.0"), PATIENCE, || false), Ok(()));
        wait_args(&dir.join("args.txt"), &["--self-check"]);
        wait_no_children();
    }

    #[test]
    fn self_check_refuses_another_version() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let new = temp.path().join(program_name());
        script(&new, &[echo("0.2.0")]);
        assert_eq!(
            self_check(&new, v("0.3.0"), PATIENCE, || false),
            Err(UpdateProblem::SelfCheck)
        );
        wait_no_children();
    }

    #[test]
    fn self_check_refuses_silence_even_with_code_0() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let new = temp.path().join(program_name());
        script(&new, &[exit(0)]);
        assert_eq!(
            self_check(&new, v("0.3.0"), PATIENCE, || false),
            Err(UpdateProblem::SelfCheck)
        );
        wait_no_children();
    }

    #[test]
    fn self_check_refuses_a_failed_code() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let new = temp.path().join(program_name());
        script(&new, &[echo("0.3.0"), exit(1)]);
        assert_eq!(
            self_check(&new, v("0.3.0"), PATIENCE, || false),
            Err(UpdateProblem::SelfCheck)
        );
        wait_no_children();
    }

    #[test]
    fn self_check_kills_one_that_does_not_end_in_time() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let dir = temp.path().join(FOLDER);
        let new = dir.join(program_name());
        script(&new, &spin());
        let within = Duration::from_millis(300);
        let begun = Instant::now();
        let result = self_check(&new, v("0.3.0"), within, || false);
        let elapsed = begun.elapsed();
        assert_eq!(result, Err(UpdateProblem::SelfCheck));
        assert!(elapsed >= within, "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(20), "{elapsed:?}");
        wait_no_children();
    }

    #[test]
    fn self_check_stops_soon_when_told() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let dir = temp.path().join(FOLDER);
        let new = dir.join(program_name());
        let mut lines = vec![log_args("args.txt")];
        lines.extend(spin());
        script(&new, &lines);
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let handle = thread::spawn(move || {
            self_check(&new, v("0.3.0"), PATIENCE, || flag.load(Ordering::SeqCst))
        });
        wait_args(&dir.join("args.txt"), &["--self-check"]);
        let told = Instant::now();
        stop.store(true, Ordering::SeqCst);
        let result = handle.join().unwrap();
        let took = told.elapsed();
        assert_eq!(result, Err(UpdateProblem::SelfCheck));
        assert!(took < Duration::from_secs(5), "stopping took {took:?}");
        wait_no_children();
    }

    #[test]
    fn self_check_refuses_something_that_is_not_a_program() {
        let temp = tempdir().unwrap();
        let new = temp.path().join("not a program.exe");
        fs::write(&new, b"this is not a program").unwrap();
        assert_eq!(
            self_check(&new, v("0.3.0"), PATIENCE, || false),
            Err(UpdateProblem::SelfCheck)
        );
    }

    #[test]
    fn a_word_leaves_the_old_program_beside() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let setup = setup(
            &temp,
            &[log_args("new.txt"), echo("started")],
            &[log_args("old.txt"), exit(0)],
        );
        let new_bytes = fs::read(&setup.program).unwrap();
        let old_bytes = fs::read(&setup.old).unwrap();
        Restart {
            place: setup.place.clone(),
            from: v("0.2.0"),
            to: v("0.3.0"),
            ended_well: true,
            config_dir: None,
        }
        .go();
        wait_args(&setup.dir.join("new.txt"), &["--updated-from", "0.2.0"]);
        wait_no_children();
        assert_eq!(fs::read(&setup.program).unwrap(), new_bytes);
        assert_eq!(fs::read(&setup.old).unwrap(), old_bytes);
        assert!(!setup.dir.join("old.txt").exists());
    }

    #[test]
    fn a_word_from_a_program_that_keeps_running_is_enough() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let mut new_lines = vec![log_args("new.txt"), echo("started")];
        new_lines.extend(spin());
        let setup = setup(&temp, &new_lines, &[log_args("old.txt"), exit(0)]);
        let new_bytes = fs::read(&setup.program).unwrap();
        let old_bytes = fs::read(&setup.old).unwrap();
        let restart = Restart {
            place: setup.place.clone(),
            from: v("0.2.0"),
            to: v("0.3.0"),
            ended_well: true,
            config_dir: None,
        };
        let begun = Instant::now();
        let child = restart.watch(Duration::from_secs(30));
        let elapsed = begun.elapsed();
        let mut running = Running(child.expect("left running"));
        assert!(elapsed < Duration::from_secs(15), "{elapsed:?}");
        assert!(setup.old.exists());
        assert!(!setup.dir.join("old.txt").exists());
        running.stop();
        wait_no_children();
        assert_eq!(fs::read(&setup.program).unwrap(), new_bytes);
        assert_eq!(fs::read(&setup.old).unwrap(), old_bytes);
    }

    #[test]
    fn ending_without_the_word_puts_the_old_program_back() {
        for code in [0, 1] {
            let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
            let temp = tempdir().unwrap();
            let setup = setup(
                &temp,
                &[log_args("new.txt"), exit(code)],
                &[log_args("old.txt"), exit(0)],
            );
            let old_bytes = fs::read(&setup.old).unwrap();
            Restart {
                place: setup.place.clone(),
                from: v("0.2.0"),
                to: v("0.3.0"),
                ended_well: true,
                config_dir: None,
            }
            .go();
            wait_args(&setup.dir.join("new.txt"), &["--updated-from", "0.2.0"]);
            wait_args(&setup.dir.join("old.txt"), &["--update-failed", "0.3.0"]);
            wait_no_children();
            assert_eq!(fs::read(&setup.program).unwrap(), old_bytes);
            assert!(!setup.old.exists());
        }
    }

    #[test]
    fn a_program_that_cannot_be_started_puts_the_old_program_back() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let dir = temp.path().join(FOLDER);
        fs::create_dir_all(&dir).unwrap();
        let program = dir.join("mesh ami.exe");
        fs::write(&program, b"this is not a program").unwrap();
        let place = Place::of(program);
        fs::write(&place.old, b"the old program").unwrap();
        let old_bytes = fs::read(&place.old).unwrap();
        Restart {
            place: place.clone(),
            from: v("0.2.0"),
            to: v("0.3.0"),
            ended_well: true,
            config_dir: None,
        }
        .go();
        assert_eq!(fs::read(&place.program).unwrap(), old_bytes);
        assert!(!place.old.exists());
        wait_no_children();
    }

    #[test]
    fn when_the_rename_back_fails_the_old_program_is_started_where_it_is() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let dir = temp.path().join(FOLDER);
        let mut place = Place::of(dir.join(program_name()));
        place.old = dir.join("mesh ami.old.cmd");
        script(&place.old, &[log_args("old.txt"), exit(0)]);
        let old_bytes = fs::read(&place.old).unwrap();
        #[cfg(windows)]
        let held = {
            script(&place.program, &[exit(0)]);
            hold_without_sharing(&place.program)
        };
        #[cfg(not(windows))]
        {
            fs::create_dir_all(&place.program).unwrap();
            fs::write(place.program.join("in the way"), "x").unwrap();
        }
        let restart = Restart {
            place: place.clone(),
            from: v("0.2.0"),
            to: v("0.3.0"),
            ended_well: true,
            config_dir: None,
        };
        restart.bring_back(Duration::from_millis(300));
        wait_args(&dir.join("old.txt"), &["--update-failed", "0.3.0"]);
        assert_eq!(fs::read(&place.old).unwrap(), old_bytes);
        assert!(place.old.exists());
        #[cfg(windows)]
        {
            drop(held);
            assert!(place.program.exists());
        }
        #[cfg(not(windows))]
        assert!(place.program.is_dir());
        wait_no_children();
    }

    #[test]
    fn a_program_that_runs_without_the_word_is_left_alone() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let mut new_lines = vec![log_args("new.txt")];
        new_lines.extend(spin());
        let setup = setup(&temp, &new_lines, &[log_args("old.txt"), exit(0)]);
        let new_bytes = fs::read(&setup.program).unwrap();
        let old_bytes = fs::read(&setup.old).unwrap();
        let restart = Restart {
            place: setup.place.clone(),
            from: v("0.2.0"),
            to: v("0.3.0"),
            ended_well: true,
            config_dir: None,
        };
        let within = Duration::from_millis(300);
        let begun = Instant::now();
        let child = restart.watch(within);
        let elapsed = begun.elapsed();
        let mut running = Running(child.expect("left running"));
        assert!(elapsed >= within, "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(20), "{elapsed:?}");
        assert!(setup.old.exists());
        assert!(!setup.dir.join("old.txt").exists());
        wait_args(&setup.dir.join("new.txt"), &["--updated-from", "0.2.0"]);
        running.stop();
        wait_no_children();
        assert_eq!(fs::read(&setup.program).unwrap(), new_bytes);
        assert_eq!(fs::read(&setup.old).unwrap(), old_bytes);
    }

    #[test]
    fn ended_well_false_does_not_watch() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let mut new_lines = vec![log_args("new.txt")];
        new_lines.extend(spin());
        let setup = setup(&temp, &new_lines, &[log_args("old.txt"), exit(0)]);
        let new_bytes = fs::read(&setup.program).unwrap();
        let old_bytes = fs::read(&setup.old).unwrap();
        let restart = Restart {
            place: setup.place.clone(),
            from: v("0.2.0"),
            to: v("0.3.0"),
            ended_well: false,
            config_dir: None,
        };
        let begun = Instant::now();
        let mut running = Running(restart.watch(Duration::from_secs(30)).expect("started"));
        let elapsed = begun.elapsed();
        assert!(elapsed < Duration::from_secs(15), "{elapsed:?}");
        wait_args(&setup.dir.join("new.txt"), &["--updated-from", "0.2.0"]);
        assert!(setup.old.exists());
        assert!(!setup.dir.join("old.txt").exists());
        running.stop();
        wait_no_children();
        assert_eq!(fs::read(&setup.program).unwrap(), new_bytes);
        assert_eq!(fs::read(&setup.old).unwrap(), old_bytes);
    }

    #[test]
    fn the_option_is_passed_on_to_the_new_program_and_to_the_old_one() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let setup = setup(
            &temp,
            &[log_args("new.txt"), exit(0)],
            &[log_args("old.txt"), exit(0)],
        );
        // Not in the temporary folder: with a `~` in its path, as in `RUNNER~1`, the script would log it in quotes.
        let chosen = PathBuf::from("D:/chosen");
        Restart {
            place: setup.place.clone(),
            from: v("0.2.0"),
            to: v("0.3.0"),
            ended_well: true,
            config_dir: Some(chosen.clone()),
        }
        .go();
        let chosen = chosen.display().to_string();
        wait_args(
            &setup.dir.join("new.txt"),
            &["--updated-from", "0.2.0", "--config-dir", &chosen],
        );
        wait_args(
            &setup.dir.join("old.txt"),
            &["--update-failed", "0.3.0", "--config-dir", &chosen],
        );
        wait_no_children();
    }

    #[test]
    fn no_option_is_passed_on_when_none_was_given() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let setup = setup(
            &temp,
            &[log_args("new.txt"), exit(0)],
            &[log_args("old.txt"), exit(0)],
        );
        Restart {
            place: setup.place.clone(),
            from: v("0.2.0"),
            to: v("0.3.0"),
            ended_well: true,
            config_dir: None,
        }
        .go();
        wait_args(&setup.dir.join("new.txt"), &["--updated-from", "0.2.0"]);
        wait_args(&setup.dir.join("old.txt"), &["--update-failed", "0.3.0"]);
        wait_no_children();
    }
}
