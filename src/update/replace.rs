//! Putting a new program in the place of the running one.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use super::UpdateProblem;
use super::log;
use super::package::Package;

/// How long a rename or a removal waits for a file that something else holds for a moment.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub(super) const WAIT_FOR_FILE: Duration = Duration::from_secs(5);
/// How long the waiting between two tries is.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
const PAUSE: Duration = Duration::from_millis(50);

/// The program and the three names beside it: `.new`, `.old` and `.failed`.
#[derive(Clone, Debug)]
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub struct Place {
    pub(super) program: PathBuf,
    pub(super) new: PathBuf,
    pub(super) old: PathBuf,
    #[allow(dead_code)] // the server uses it from task 8 on
    pub(super) failed: PathBuf,
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
impl Place {
    /// The place of the program at `program`.
    pub fn of(program: PathBuf) -> Self {
        let new = beside(&program, ".new");
        let old = beside(&program, ".old");
        let failed = beside(&program, ".failed");
        Self { program, new, old, failed }
    }

    /// Makes an empty `.new` beside the program, to see whether the folder can be written to.
    pub fn can_write(&self) -> Result<(), UpdateProblem> {
        self.can_write_within(WAIT_FOR_FILE)
    }

    pub(super) fn can_write_within(&self, within: Duration) -> Result<(), UpdateProblem> {
        let removed = retry(within, || match fs::remove_file(&self.new) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        });
        if let Err(error) = removed {
            log(format_args!("update: cannot remove {}: {error}", file_name(&self.new)));
            return Err(write_problem(&error));
        }
        match retry(within, || File::create(&self.new).map(drop)) {
            Ok(()) => Ok(()),
            Err(error) => {
                log(format_args!("update: cannot write {}: {error}", file_name(&self.new)));
                Err(write_problem(&error))
            }
        }
    }

    /// Writes the new program to `.new` and flushes it to the disk.
    pub fn write_new(&self, package: &Package) -> Result<(), UpdateProblem> {
        self.write_new_within(package, WAIT_FOR_FILE)
    }

    pub(super) fn write_new_within(
        &self,
        package: &Package,
        within: Duration,
    ) -> Result<(), UpdateProblem> {
        let _ = retry(within, || match fs::remove_file(self.licenses_new()) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        });
        if let Err(error) = retry(within, || {
            write_synced(&self.new, &package.program)?;
            keep_mode(&self.program, &self.new)
        }) {
            log(format_args!("update: cannot write {}: {error}", file_name(&self.new)));
            return Err(write_problem(&error));
        }
        if let Some(licenses) = &package.licenses {
            if self.licenses().exists() {
                if let Err(error) = retry(within, || write_synced(&self.licenses_new(), licenses)) {
                    // The licences must not stop the update.
                    let _ = fs::remove_file(self.licenses_new());
                    log(format_args!(
                        "update: cannot write {}: {error}",
                        file_name(&self.licenses_new())
                    ));
                }
            }
        }
        Ok(())
    }

    /// Puts the new program under the program's name, and the old one in `.old`.
    pub fn swap(&self) -> Result<(), UpdateProblem> {
        self.swap_within(WAIT_FOR_FILE)
    }

    pub(super) fn swap_within(&self, within: Duration) -> Result<(), UpdateProblem> {
        if let Err(error) = clear_file(&self.old, within) {
            log(format_args!("update: cannot remove {}: {error}", file_name(&self.old)));
            return Err(UpdateProblem::OldInTheWay);
        }
        // Windows refuses a rename over a running program. A hard link to it first, then Rust's
        // `fs::rename` over the name, works on Windows 10 and 11. `MoveFileExW` by hand over the
        // running program is refused on Windows 10 (error 5, tried 2026-12-28), so it is not used.
        // Where a hard link is refused, as on a disk without them, the program is renamed to
        // `.old` and `.new` takes its name, and the old one is put back if the second rename fails.
        if let Err(first) = run(&WITH_LINK, self, within) {
            take_link_away(&self.program, &self.old);
            if !self.new.exists() {
                log(format_args!("update: cannot replace {}: {first}", file_name(&self.program)));
                return Err(UpdateProblem::ReplaceRefused);
            }
            if let Err(error) = run(&WITH_TWO_RENAMES[..1], self, within) {
                log(format_args!(
                    "update: cannot move {} aside: {first}; {error}",
                    file_name(&self.program)
                ));
                return Err(UpdateProblem::ReplaceRefused);
            }
            // Nothing is under the program's name now, so this is tried once and never waits for
            // somebody who holds `.new`: the old one goes back, and the update can be tried again.
            // Putting the old one back does wait.
            if let Err(error) = run(&WITH_TWO_RENAMES[1..], self, Duration::ZERO) {
                let back = rename_within(&self.old, &self.program, within);
                log(format_args!(
                    "update: cannot put {} in place: {first}; {error}",
                    file_name(&self.program)
                ));
                if let Err(error) = back {
                    log(format_args!("update: cannot put {} back: {error}", file_name(&self.old)));
                }
                return Err(UpdateProblem::ReplaceRefused);
            }
            log(format_args!("update: cannot use a hard link for {}: {first}", file_name(&self.program)));
        }
        self.replace_licenses();
        Ok(())
    }

    /// Puts `.old` back under the program's name.
    #[cfg(test)]
    pub fn swap_back(&self) -> io::Result<()> {
        self.swap_back_within(WAIT_FOR_FILE)
    }

    pub(super) fn swap_back_within(&self, within: Duration) -> io::Result<()> {
        rename_within(&self.old, &self.program, within)
    }

    /// Puts `.old` back under the program's name, also while the program runs.
    #[allow(dead_code)] // the server uses it from task 8 on
    pub fn go_back(&self) -> io::Result<()> {
        self.go_back_within(WAIT_FOR_FILE)
    }

    #[allow(dead_code)] // the server uses it from task 8 on
    pub(super) fn go_back_within(&self, within: Duration) -> io::Result<()> {
        require_plain_file(&self.old)?;
        clear_file(&self.failed, within)?;
        // Windows refuses a rename over a running program. A hard link to it first, then Rust's
        // `fs::rename` of `.old` over the name, works there. Where a hard link is refused, the
        // running program becomes `.failed` and `.old` takes its name; the first rename is undone
        // if the second fails.
        if let Err(first) = run(&BACK_WITH_LINK, self, within) {
            take_link_away(&self.program, &self.failed);
            if !self.old.exists() {
                log(format_args!(
                    "update: cannot put {} in place: {first}",
                    file_name(&self.program)
                ));
                return Err(first);
            }
            if let Err(error) = run(&BACK_WITH_TWO_RENAMES[..1], self, within) {
                log(format_args!(
                    "update: cannot move {} aside: {first}; {error}",
                    file_name(&self.program)
                ));
                return Err(error);
            }
            // Nothing is under the program's name now, so this is tried once and never waits for
            // somebody who holds `.old`: the old one goes back, and the update can be tried again.
            // Putting the running program back does wait.
            if let Err(error) = run(&BACK_WITH_TWO_RENAMES[1..], self, Duration::ZERO) {
                let back = rename_within(&self.failed, &self.program, within);
                log(format_args!(
                    "update: cannot put {} in place: {first}; {error}",
                    file_name(&self.program)
                ));
                if let Err(back) = back {
                    log(format_args!(
                        "update: cannot put {} back: {back}",
                        file_name(&self.program)
                    ));
                }
                return Err(error);
            }
            log(format_args!(
                "update: cannot use a hard link for {}: {first}",
                file_name(&self.program)
            ));
        }
        Ok(())
    }

    /// Removes `.new`, `.old` and `.failed` left from before.
    #[allow(dead_code)] // the server uses it from task 8 on
    pub fn clean(&self) {
        self.drop_new();
        let _ = fs::remove_file(&self.old);
        let _ = fs::remove_file(&self.failed);
    }

    /// Drops `.new` and anything prepared for it.
    pub fn drop_new(&self) {
        let _ = fs::remove_file(&self.new);
        let _ = fs::remove_file(self.licenses_new());
    }

    /// Drops `.old`. Says whether there is none any more.
    pub fn drop_old(&self) -> bool {
        match fs::remove_file(&self.old) {
            Ok(()) => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => true,
            Err(_) => false,
        }
    }

    fn link_old(&self, _within: Duration) -> io::Result<()> {
        fs::hard_link(&self.program, &self.old)
    }

    fn replace_with_new(&self, within: Duration) -> io::Result<()> {
        rename_within(&self.new, &self.program, within)
    }

    fn move_old_away(&self, _within: Duration) -> io::Result<()> {
        fs::rename(&self.program, &self.old)
    }

    #[allow(dead_code)] // the server uses it from task 8 on
    fn link_failed(&self, _within: Duration) -> io::Result<()> {
        fs::hard_link(&self.program, &self.failed)
    }

    #[allow(dead_code)] // the server uses it from task 8 on
    fn move_program_to_failed(&self, _within: Duration) -> io::Result<()> {
        fs::rename(&self.program, &self.failed)
    }

    #[allow(dead_code)] // the server uses it from task 8 on
    fn move_old_over_program(&self, within: Duration) -> io::Result<()> {
        rename_within(&self.old, &self.program, within)
    }

    /// Replaces `licenses.txt` if there is one and one was prepared; failures are only logged.
    fn replace_licenses(&self) {
        let staged = self.licenses_new();
        if !staged.exists() {
            return;
        }
        if !self.licenses().exists() {
            let _ = fs::remove_file(&staged);
            return;
        }
        if let Err(error) = fs::rename(&staged, self.licenses()) {
            let _ = fs::remove_file(&staged);
            log(format_args!("update: cannot replace licenses.txt: {error}"));
        }
    }

    fn licenses(&self) -> PathBuf {
        self.program.with_file_name("licenses.txt")
    }

    fn licenses_new(&self) -> PathBuf {
        self.program.with_file_name("licenses.new.txt")
    }
}

/// A step of `swap` or `go_back`.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
type Step = fn(&Place, Duration) -> io::Result<()>;

/// The way with a hard link: `.old` becomes another name of the running program, then `.new`
/// takes the program's name in one step.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
const WITH_LINK: [Step; 2] = [Place::link_old, Place::replace_with_new];

/// The way for a disk without hard links: the program becomes `.old`, then `.new` takes its name.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
const WITH_TWO_RENAMES: [Step; 2] = [Place::move_old_away, Place::replace_with_new];

/// The way back with a hard link: `.failed` becomes another name of the running program, then
/// `.old` takes the program's name in one step.
#[allow(dead_code)] // the server uses it from task 8 on
const BACK_WITH_LINK: [Step; 2] = [Place::link_failed, Place::move_old_over_program];

/// The way back without hard links: the running program becomes `.failed`, then `.old` takes its
/// name.
#[allow(dead_code)] // the server uses it from task 8 on
const BACK_WITH_TWO_RENAMES: [Step; 2] =
    [Place::move_program_to_failed, Place::move_old_over_program];

#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn run(steps: &[Step], place: &Place, within: Duration) -> io::Result<()> {
    for step in steps {
        step(place, within)?;
    }
    Ok(())
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn beside(program: &Path, suffix: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let mut name = program.file_stem().map(OsString::from).unwrap_or_default();
        name.push(suffix);
        if let Some(extension) = program.extension() {
            name.push(".");
            name.push(extension);
        }
        program.with_file_name(name)
    }
    #[cfg(not(windows))]
    {
        let mut name = program.file_name().map(OsString::from).unwrap_or_default();
        name.push(suffix);
        program.with_file_name(name)
    }
}

/// Removes `path`; there being none is fine. Waits for a file held for a moment.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn clear_file(path: &Path, within: Duration) -> io::Result<()> {
    retry(within, || match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    })
}

/// Checks that `path` is a plain file, before anything else is changed.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn require_plain_file(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path)?.file_type().is_file() {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::NotFound, "not a plain file"))
    }
}

/// Takes away the hard link made by the first way. Windows may refuse to delete a hard link to a
/// running program, but renaming removes one of its names: the link is renamed over the program's
/// own name. If that fails too, the link is left and the cause logged.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn take_link_away(program: &Path, link: &Path) {
    let removed = match fs::remove_file(link) {
        Ok(()) => return,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => error,
    };
    if let Err(rename) = fs::rename(link, program) {
        log(format_args!("update: cannot remove {}: {removed}; {rename}", file_name(link)));
    }
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Gives `new` the mode of the program that it replaces, before anything runs it.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn keep_mode(program: &Path, new: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let permissions = fs::metadata(program)?.permissions();
        fs::set_permissions(new, permissions)
    }
    #[cfg(not(unix))]
    {
        let _ = (program, new);
        Ok(())
    }
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn write_problem(error: &io::Error) -> UpdateProblem {
    if error.kind() == io::ErrorKind::StorageFull {
        UpdateProblem::DiskFull
    } else {
        UpdateProblem::FolderNotWritable
    }
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn rename_within(from: &Path, to: &Path, within: Duration) -> io::Result<()> {
    retry(within, || fs::rename(from, to))
}

/// Repeats an operation that something else holds for a moment, up to `within`.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn retry<T>(within: Duration, mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let deadline = Instant::now() + within;
    loop {
        match attempt() {
            Ok(value) => return Ok(value),
            Err(error) if held(&error) => {
                let now = Instant::now();
                if now >= deadline {
                    return Err(error);
                }
                thread::sleep(PAUSE.min(deadline - now));
            }
            Err(error) => return Err(error),
        }
    }
}

/// Whether another process holds the file for a moment: Windows refuses with 5, 32 or 33.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn held(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(5 | 32 | 33)) || error.kind() == io::ErrorKind::WouldBlock
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn file_name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process::{Child, Command, Stdio};
    use std::sync::PoisonError;
    #[cfg(windows)]
    use std::sync::atomic::{AtomicBool, Ordering};
    #[cfg(windows)]
    use std::sync::{Arc, Mutex};

    use tempfile::tempdir;

    use crate::whole_machines::CHILDREN;

    use super::*;

    const OLD: &[u8] = b"old program";
    const NEW: &[u8] = b"new program";
    const LICENSES_OLD: &[u8] = b"old license";
    const LICENSES_NEW: &[u8] = b"new license";
    const PROGRAM: &str = "mesh ami.exe";
    const FOLDER: &str = "Mes amis é";

    const PATIENCE: Duration = Duration::from_secs(30);
    const SLEEP_ENV: &str = "LLM_MESH_UPDATE_TEST_SLEEP";
    const SLEEP_TEST: &str = "update::replace::tests::stands_in_sleeps";

    fn place_in(dir: &Path, old: &[u8]) -> Place {
        fs::create_dir_all(dir).unwrap();
        let program = dir.join(PROGRAM);
        fs::write(&program, old).unwrap();
        Place::of(program)
    }

    fn package(program: &[u8], licenses: Option<&[u8]>) -> Package {
        Package { program: program.to_vec(), licenses: licenses.map(|bytes| bytes.to_vec()) }
    }

    #[test]
    fn place_names_follow_a_name_with_blanks_and_accents() {
        let temp = tempdir().unwrap();
        let dir = temp.path().join(FOLDER);
        let place = place_in(&dir, OLD);
        assert_eq!(place.program, dir.join("mesh ami.exe"));
        #[cfg(windows)]
        {
            assert_eq!(place.new, dir.join("mesh ami.new.exe"));
            assert_eq!(place.old, dir.join("mesh ami.old.exe"));
            assert_eq!(place.failed, dir.join("mesh ami.failed.exe"));
            let server = Place::of(dir.join("llm-mesh-server.exe"));
            assert_eq!(server.new, dir.join("llm-mesh-server.new.exe"));
            assert_eq!(server.old, dir.join("llm-mesh-server.old.exe"));
            assert_eq!(server.failed, dir.join("llm-mesh-server.failed.exe"));
        }
        #[cfg(not(windows))]
        {
            assert_eq!(place.new, dir.join("mesh ami.exe.new"));
            assert_eq!(place.old, dir.join("mesh ami.exe.old"));
            assert_eq!(place.failed, dir.join("mesh ami.exe.failed"));
            let server = Place::of(dir.join("llm-mesh-server"));
            assert_eq!(server.new, dir.join("llm-mesh-server.new"));
            assert_eq!(server.old, dir.join("llm-mesh-server.old"));
            assert_eq!(server.failed, dir.join("llm-mesh-server.failed"));
        }
    }

    #[test]
    fn go_back_puts_the_old_program_back_and_keeps_failed_beside() {
        let temp = tempdir().unwrap();
        let place = place_in(&temp.path().join(FOLDER), NEW);
        fs::write(&place.old, OLD).unwrap();
        place.go_back().unwrap();
        assert_eq!(fs::read(&place.program).unwrap().as_slice(), OLD);
        assert_eq!(fs::read(&place.failed).unwrap().as_slice(), NEW);
        assert!(!place.old.exists());
    }

    #[test]
    fn go_back_without_old_returns_not_found_and_touches_nothing() {
        let temp = tempdir().unwrap();
        let place = place_in(&temp.path().join(FOLDER), NEW);
        fs::write(&place.failed, b"stale failed").unwrap();
        let result = place.go_back_within(Duration::from_millis(100));
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(fs::read(&place.program).unwrap().as_slice(), NEW);
        assert_eq!(fs::read(&place.failed).unwrap().as_slice(), b"stale failed");
        assert!(!place.old.exists());
    }

    #[test]
    fn go_back_refuses_an_old_that_is_not_a_plain_file() {
        let temp = tempdir().unwrap();
        let place = place_in(&temp.path().join(FOLDER), NEW);
        fs::create_dir(&place.old).unwrap();
        fs::write(&place.failed, b"stale failed").unwrap();
        let result = place.go_back_within(Duration::from_millis(100));
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(fs::read(&place.program).unwrap().as_slice(), NEW);
        assert_eq!(fs::read(&place.failed).unwrap().as_slice(), b"stale failed");
        assert!(place.old.is_dir());
    }

    #[test]
    fn go_back_replaces_a_stale_failed() {
        let temp = tempdir().unwrap();
        let place = place_in(&temp.path().join(FOLDER), NEW);
        fs::write(&place.old, OLD).unwrap();
        fs::write(&place.failed, b"stale").unwrap();
        place.go_back().unwrap();
        assert_eq!(fs::read(&place.program).unwrap().as_slice(), OLD);
        assert_eq!(fs::read(&place.failed).unwrap().as_slice(), NEW);
        assert!(!place.old.exists());
    }

    #[test]
    fn clean_removes_old_failed_and_new() {
        let temp = tempdir().unwrap();
        let place = place_in(&temp.path().join(FOLDER), OLD);
        fs::write(&place.old, OLD).unwrap();
        fs::write(&place.failed, NEW).unwrap();
        fs::write(&place.new, NEW).unwrap();
        fs::write(place.program.with_file_name("licenses.new.txt"), b"x").unwrap();
        place.clean();
        assert!(!place.old.exists());
        assert!(!place.failed.exists());
        assert!(!place.new.exists());
        assert!(!place.program.with_file_name("licenses.new.txt").exists());
        assert!(place.program.exists());
    }

    #[test]
    fn a_whole_program_is_there_after_each_step_of_go_back() {
        fn whole(bytes: &[u8]) -> bool {
            bytes == OLD || bytes == NEW
        }
        for linked in [true, false] {
            let steps: &[Step] = if linked { &BACK_WITH_LINK } else { &BACK_WITH_TWO_RENAMES };
            for upto in 0..=steps.len() {
                let temp = tempdir().unwrap();
                let place = place_in(&temp.path().join(FOLDER), NEW);
                fs::write(&place.old, OLD).unwrap();
                run(&steps[..upto], &place, Duration::ZERO).unwrap();
                let under = fs::read(&place.program).ok();
                let failed = fs::read(&place.failed).ok();
                if linked {
                    let under = under.as_deref().expect("a program under its name");
                    assert!(whole(under), "linked, step {upto}: {under:?}");
                } else {
                    let found = under.as_deref().is_some_and(whole)
                        || failed.as_deref().is_some_and(whole);
                    assert!(found, "two renames, step {upto}");
                }
                if upto == steps.len() {
                    assert_eq!(fs::read(&place.program).unwrap().as_slice(), OLD);
                    assert_eq!(fs::read(&place.failed).unwrap().as_slice(), NEW);
                    assert!(!place.old.exists());
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn write_new_keeps_mode_0755_and_runs_the_self_check() {
        use std::os::unix::fs::PermissionsExt;

        use crate::update::Version;
        use crate::update::restart;

        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let place = place_in(&temp.path().join(FOLDER), OLD);
        fs::set_permissions(&place.program, fs::Permissions::from_mode(0o755)).unwrap();
        let script = b"#!/bin/sh\necho 0.1.0\n";
        place.write_new(&package(script, None)).unwrap();
        let mode = fs::metadata(&place.new).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
        let version = Version { major: 0, minor: 1, patch: 0 };
        assert_eq!(
            restart::self_check(&place.new, version, PATIENCE, || false),
            Ok(())
        );
    }

    #[test]
    fn swap_puts_new_under_the_name_and_old_in_old() {
        let temp = tempdir().unwrap();
        let place = place_in(&temp.path().join(FOLDER), OLD);
        place.can_write().unwrap();
        place.write_new(&package(NEW, None)).unwrap();
        place.swap().unwrap();
        assert_eq!(fs::read(&place.program).unwrap().as_slice(), NEW);
        assert_eq!(fs::read(&place.old).unwrap().as_slice(), OLD);
        assert!(!place.new.exists());
    }

    #[test]
    fn swap_replaces_a_stale_old() {
        let temp = tempdir().unwrap();
        let place = place_in(&temp.path().join(FOLDER), OLD);
        fs::write(&place.old, b"stale old").unwrap();
        place.write_new(&package(NEW, None)).unwrap();
        place.swap().unwrap();
        assert_eq!(fs::read(&place.program).unwrap().as_slice(), NEW);
        assert_eq!(fs::read(&place.old).unwrap().as_slice(), OLD);
    }

    #[test]
    fn an_old_folder_is_in_the_way_and_the_program_is_untouched() {
        let temp = tempdir().unwrap();
        let place = place_in(&temp.path().join(FOLDER), OLD);
        fs::create_dir(&place.old).unwrap();
        place.write_new(&package(NEW, None)).unwrap();
        let within = Duration::from_millis(200);
        let started = Instant::now();
        assert_eq!(place.swap_within(within), Err(UpdateProblem::OldInTheWay));
        let took = started.elapsed();
        assert!(took < WAIT_FOR_FILE / 2, "took {took:?} within {within:?}");
        assert_eq!(fs::read(&place.program).unwrap().as_slice(), OLD);
        assert!(place.old.is_dir());
    }

    #[test]
    fn swap_back_puts_the_old_program_back() {
        let temp = tempdir().unwrap();
        let place = place_in(&temp.path().join(FOLDER), OLD);
        place.write_new(&package(NEW, None)).unwrap();
        place.swap().unwrap();
        place.swap_back().unwrap();
        assert_eq!(fs::read(&place.program).unwrap().as_slice(), OLD);
        assert!(!place.old.exists());
    }

    #[test]
    fn a_swap_without_new_is_refused_and_leaves_nothing() {
        let temp = tempdir().unwrap();
        let place = place_in(&temp.path().join(FOLDER), OLD);
        assert_eq!(place.swap(), Err(UpdateProblem::ReplaceRefused));
        assert_eq!(fs::read(&place.program).unwrap().as_slice(), OLD);
        assert!(!place.old.exists());
    }

    #[test]
    fn licenses_are_replaced_when_there() {
        let temp = tempdir().unwrap();
        let dir = temp.path().join(FOLDER);
        let place = place_in(&dir, OLD);
        fs::write(dir.join("licenses.txt"), LICENSES_OLD).unwrap();
        place.write_new(&package(NEW, Some(LICENSES_NEW))).unwrap();
        place.swap().unwrap();
        assert_eq!(fs::read(dir.join("licenses.txt")).unwrap().as_slice(), LICENSES_NEW);
        assert!(!dir.join("licenses.new.txt").exists());
    }

    #[test]
    fn licenses_are_not_made_when_there_are_none() {
        let temp = tempdir().unwrap();
        let dir = temp.path().join(FOLDER);
        let place = place_in(&dir, OLD);
        place.write_new(&package(NEW, Some(LICENSES_NEW))).unwrap();
        place.swap().unwrap();
        assert!(!dir.join("licenses.txt").exists());
        assert!(!dir.join("licenses.new.txt").exists());
    }

    #[test]
    fn a_missing_folder_is_not_writable() {
        let temp = tempdir().unwrap();
        let place = Place::of(temp.path().join("no such folder").join(PROGRAM));
        assert_eq!(place.can_write(), Err(UpdateProblem::FolderNotWritable));
        assert_eq!(place.write_new(&package(NEW, None)), Err(UpdateProblem::FolderNotWritable));
    }

    #[test]
    fn there_is_a_whole_program_after_each_step() {
        fn whole(bytes: &[u8]) -> bool {
            bytes == OLD || bytes == NEW
        }
        for linked in [true, false] {
            let steps: &[Step] = if linked { &WITH_LINK } else { &WITH_TWO_RENAMES };
            for upto in 0..=steps.len() {
                let temp = tempdir().unwrap();
                let place = place_in(&temp.path().join(FOLDER), OLD);
                place.write_new(&package(NEW, None)).unwrap();
                run(&steps[..upto], &place, Duration::ZERO).unwrap();
                let under = fs::read(&place.program).ok();
                let old = fs::read(&place.old).ok();
                if linked {
                    let under = under.as_deref().expect("a program under its name");
                    assert!(whole(under), "linked, step {upto}: {under:?}");
                } else {
                    let found =
                        under.as_deref().is_some_and(whole) || old.as_deref().is_some_and(whole);
                    assert!(found, "two renames, step {upto}");
                }
            }
        }
    }

    #[cfg(windows)]
    fn hold_without_sharing(path: &Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt;

        fs::OpenOptions::new().read(true).share_mode(0).open(path).unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn a_stale_failed_that_is_held_is_left_alone_and_go_back_fails() {
        let temp = tempdir().unwrap();
        let place = place_in(&temp.path().join(FOLDER), NEW);
        fs::write(&place.old, OLD).unwrap();
        fs::write(&place.failed, b"stale failed").unwrap();
        let held = hold_without_sharing(&place.failed);
        let result = place.go_back_within(Duration::from_millis(200));
        assert!(result.is_err());
        assert_eq!(fs::read(&place.program).unwrap().as_slice(), NEW);
        assert_eq!(fs::read(&place.old).unwrap().as_slice(), OLD);
        drop(held);
        assert_eq!(fs::read(&place.failed).unwrap().as_slice(), b"stale failed");
    }

    #[cfg(windows)]
    #[test]
    fn go_back_fails_and_keeps_the_program_while_old_is_held() {
        let temp = tempdir().unwrap();
        let place = place_in(&temp.path().join(FOLDER), NEW);
        fs::write(&place.old, OLD).unwrap();
        let held = hold_without_sharing(&place.old);
        let result = place.go_back_within(Duration::from_millis(200));
        assert!(result.is_err());
        assert_eq!(fs::read(&place.program).unwrap().as_slice(), NEW);
        assert!(place.program.exists());
        drop(held);
        assert_eq!(fs::read(&place.program).unwrap().as_slice(), NEW);
        assert_eq!(fs::read(&place.old).unwrap().as_slice(), OLD);
        assert!(!place.failed.exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_new_held_for_a_moment_is_waited_for() {
        let temp = tempdir().unwrap();
        let place = place_in(&temp.path().join(FOLDER), OLD);
        place.write_new(&package(NEW, None)).unwrap();
        let held = hold_without_sharing(&place.new);
        let release = thread::spawn(move || {
            thread::sleep(Duration::from_millis(500));
            drop(held);
        });
        place.swap().unwrap();
        release.join().unwrap();
        assert_eq!(fs::read(&place.program).unwrap().as_slice(), NEW);
        assert_eq!(fs::read(&place.old).unwrap().as_slice(), OLD);
    }

    #[cfg(windows)]
    #[test]
    fn a_new_held_longer_than_the_limit_is_refused_and_the_program_is_whole() {
        let temp = tempdir().unwrap();
        let place = place_in(&temp.path().join(FOLDER), OLD);
        place.write_new(&package(NEW, None)).unwrap();
        let held = hold_without_sharing(&place.new);
        let result = place.swap_within(Duration::from_millis(300));
        assert_eq!(result, Err(UpdateProblem::ReplaceRefused));
        assert_eq!(fs::read(&place.program).unwrap().as_slice(), OLD);
        assert!(!place.old.exists());
        assert!(place.new.exists());
        drop(held);
    }

    #[cfg(windows)]
    #[test]
    fn an_old_held_for_a_moment_is_waited_for() {
        let temp = tempdir().unwrap();
        let place = place_in(&temp.path().join(FOLDER), OLD);
        fs::write(&place.old, b"stale old").unwrap();
        place.write_new(&package(NEW, None)).unwrap();
        let held = hold_without_sharing(&place.old);
        let release = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        let result = place.swap();
        release.join().unwrap();
        result.unwrap();
        assert_eq!(fs::read(&place.program).unwrap().as_slice(), NEW);
        assert_eq!(fs::read(&place.old).unwrap().as_slice(), OLD);
    }

    #[cfg(windows)]
    #[test]
    fn a_held_new_does_not_leave_the_name_missing_for_long() {
        let temp = tempdir().unwrap();
        let place = place_in(&temp.path().join(FOLDER), OLD);
        place.write_new(&package(NEW, None)).unwrap();
        let held = hold_without_sharing(&place.new);
        let program = place.program.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let longest = Arc::new(Mutex::new(Duration::ZERO));
        let watcher = {
            let stop = stop.clone();
            let longest = longest.clone();
            thread::spawn(move || {
                let mut missing_since: Option<Instant> = None;
                while !stop.load(Ordering::Acquire) {
                    if program.exists() {
                        if let Some(since) = missing_since.take() {
                            let mut longest = longest.lock().unwrap();
                            *longest = (*longest).max(since.elapsed());
                        }
                    } else if missing_since.is_none() {
                        missing_since = Some(Instant::now());
                    }
                    thread::sleep(Duration::from_millis(1));
                }
                // The name may have come back since the last look.
                if let Some(since) = missing_since {
                    let mut longest = longest.lock().unwrap();
                    *longest = (*longest).max(since.elapsed());
                }
            })
        };
        let within = Duration::from_secs(3);
        let started = Instant::now();
        let result = place.swap_within(within);
        let took = started.elapsed();
        stop.store(true, Ordering::Release);
        watcher.join().unwrap();
        assert_eq!(result, Err(UpdateProblem::ReplaceRefused));
        assert_eq!(fs::read(&place.program).unwrap().as_slice(), OLD);
        assert!(!place.old.exists());
        let missing = *longest.lock().unwrap();
        assert!(
            missing < within / 2,
            "the name was missing for {missing:?} within {within:?} (the swap took {took:?})"
        );
        drop(held);
    }

    #[cfg(windows)]
    #[test]
    fn a_held_new_is_waited_for_before_the_folder_counts_as_closed() {
        let temp = tempdir().unwrap();
        let place = place_in(&temp.path().join(FOLDER), OLD);
        place.can_write().unwrap();
        let held = hold_without_sharing(&place.new);
        assert_eq!(
            place.can_write_within(Duration::from_millis(200)),
            Err(UpdateProblem::FolderNotWritable)
        );
        assert_eq!(
            place.write_new_within(&package(NEW, None), Duration::from_millis(200)),
            Err(UpdateProblem::FolderNotWritable)
        );
        drop(held);
        place.write_new_within(&package(NEW, None), Duration::from_secs(2)).unwrap();
        assert_eq!(fs::read(&place.new).unwrap().as_slice(), NEW);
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

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let until = Instant::now() + PATIENCE;
        while Instant::now() < until {
            if done() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("timed out waiting for {what}");
    }

    /// The program that the running-program tests start: it does nothing without `SLEEP_ENV`.
    #[test]
    fn stands_in_sleeps() {
        let Some(marker) = std::env::var_os(SLEEP_ENV) else { return };
        fs::write(&marker, "running").unwrap();
        thread::sleep(Duration::from_secs(60));
    }

    #[test]
    fn go_back_works_while_the_program_runs() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let dir = temp.path().join(FOLDER);
        fs::create_dir_all(&dir).unwrap();
        let place = Place::of(dir.join(PROGRAM));
        fs::copy(std::env::current_exe().unwrap(), &place.program).unwrap();
        let new_bytes = fs::read(&place.program).unwrap();
        fs::write(&place.old, OLD).unwrap();
        let marker = temp.path().join("running.txt");
        let child = Command::new(&place.program)
            .args([SLEEP_TEST, "--exact", "--nocapture"])
            .env(SLEEP_ENV, &marker)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut running = Running(child);
        wait_for("the program to run", || marker.exists());
        place.go_back().unwrap();
        assert_eq!(fs::read(&place.program).unwrap().as_slice(), OLD);
        assert_eq!(fs::read(&place.failed).unwrap(), new_bytes);
        assert!(running.0.try_wait().unwrap().is_none(), "the old program still runs");
        place.clean();
        running.stop();
        wait_for("the program to end", || {
            place.clean();
            !place.failed.exists()
        });
    }

    #[cfg(windows)]
    #[test]
    fn a_running_program_is_replaced() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let dir = temp.path().join(FOLDER);
        fs::create_dir_all(&dir).unwrap();
        let program = dir.join(PROGRAM);
        fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
        let marker = temp.path().join("running.txt");
        let child = Command::new(&program)
            .args([SLEEP_TEST, "--exact", "--nocapture"])
            .env(SLEEP_ENV, &marker)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut running = Running(child);
        wait_for("the old program to run", || marker.exists());
        let place = Place::of(program);
        let length = fs::metadata(&place.program).unwrap().len();
        assert_eq!(place.swap(), Err(UpdateProblem::ReplaceRefused));
        assert_eq!(fs::metadata(&place.program).unwrap().len(), length);
        assert!(!place.old.exists());
        assert!(running.0.try_wait().unwrap().is_none(), "the old program still runs");
        place.write_new(&package(NEW, None)).unwrap();
        place.swap().unwrap();
        assert_eq!(fs::read(&place.program).unwrap().as_slice(), NEW);
        assert!(place.old.exists());
        assert!(running.0.try_wait().unwrap().is_none(), "the old program still runs");
        assert!(!place.drop_old(), "in use while it runs");
        running.stop();
        wait_for("the old program to end", || place.drop_old());
    }
}
