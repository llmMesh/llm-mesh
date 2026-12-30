//! The update at the start of the server, and going back when it fails.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::stop::StopSignal;
use crate::config::Config;
use crate::private_file::Contents;
use crate::update::fetch::{self, Where};
use crate::update::package;
use crate::update::release::{Program, Release};
use crate::update::replace::Place;
use crate::update::restart::{self, After};
use crate::update::work::SELF_CHECK;
use crate::update::Version;

/// The note that a version was just started after an update.
pub(super) const UPDATE_FILE: &str = "update.json";
/// How long GitHub has in all to answer about a new release.
pub(crate) const ANSWER_WITHIN: Duration = Duration::from_secs(10);
/// How long the download has in all.
pub(crate) const DOWNLOAD_WITHIN: Duration = Duration::from_secs(300);
/// How often waiting for an answer, a download or a stop looks again.
const POLL: Duration = Duration::from_millis(50);
/// How many starts of a new version before it goes back.
const STARTS_BEFORE_GOING_BACK: u32 = 4;

/// What the last start after an update left behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub from: Version,
    pub to: Version,
    pub starts: u32,
}

impl Contents for Note {
    const PART: &'static str = "update";

    fn read(bytes: &[u8]) -> Result<Self, String> {
        serde_json::from_slice(bytes).map_err(|error| error.to_string())
    }

    fn written(&self) -> io::Result<Vec<u8>> {
        serde_json::to_vec_pretty(self).map_err(io::Error::other)
    }

    fn is_same(&self, other: &Self) -> bool {
        self == other
    }
}

/// What the start of the server does after looking at the note and for a new version.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Next {
    /// Runs this version, with how it came if an update brought it.
    Go(Option<After>),
    /// The program under its name has changed: the new one takes over.
    HandOver,
}

/// Where the check and the download go: GitHub, or the stand-in built in for tests.
#[derive(Clone)]
pub struct Source {
    where_to: Where,
    answer_within: Duration,
    download_within: Duration,
    enabled: bool,
}

impl Source {
    /// GitHub, unless debug assertions are on without a stand-in built in.
    pub fn real() -> Self {
        let where_to = fetch::where_to_ask();
        let enabled = updates_enabled(&where_to);
        Self { where_to, answer_within: ANSWER_WITHIN, download_within: DOWNLOAD_WITHIN, enabled }
    }

    #[cfg(test)]
    pub(crate) fn stand_in(base: &str) -> Self {
        Self {
            where_to: Where::from_built(Some(base)),
            answer_within: ANSWER_WITHIN,
            download_within: DOWNLOAD_WITHIN,
            enabled: true,
        }
    }

    #[cfg(test)]
    pub(crate) fn stand_in_within(base: &str, answer_within: Duration, download_within: Duration) -> Self {
        let mut source = Self::stand_in(base);
        source.answer_within = answer_within;
        source.download_within = download_within;
        source
    }
}

/// Builds with debug assertions never update unless the address of a stand-in was built in.
fn updates_enabled(where_to: &Where) -> bool {
    !cfg!(debug_assertions) || !where_to.only_https
}

/// Whether updates are offered and allowed on this build at all.
pub(super) fn may_check(from: &Source) -> bool {
    from.enabled && Program::Server.is_offered()
}

/// Whether this start looks for a new version at all.
pub(super) fn will_check(looks: bool, from: &Source) -> bool {
    looks && may_check(from)
}

/// Whether this start looks for updates, and the version that failed here before, from the
/// settings file without touching it.
pub(super) fn settings(dir: &Path) -> (bool, Option<Version>) {
    let path = dir.join("config.json");
    let config = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<Config>(&bytes).ok(),
        Err(error) if error.kind() == ErrorKind::NotFound => Some(Config::defaults()),
        Err(_) => None,
    };
    match config {
        Some(config) => (
            config.look_for_updates,
            config.failed_update.as_deref().and_then(|text| text.parse().ok()),
        ),
        None => (false, None),
    }
}

/// What comes before looking for a newer version: the note is dealt with first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Begin {
    Go(Option<After>),
    HandOver,
    /// There is no note for this version, so settings may be checked before the request.
    Check,
}

/// Looks at the note of the last update, counts this start and, when it is time, goes back.
pub(super) fn begin(place: &Place, dir: &Path) -> Begin {
    let running = Version::running();
    match read_note(dir) {
        Some(note)
            if note.from == running
                && note.starts >= STARTS_BEFORE_GOING_BACK
                && note.to != running =>
        {
            match old_version_after_going_back(dir, place, note.to) {
                Next::Go(after) => Begin::Go(after),
                Next::HandOver => Begin::HandOver,
            }
        }
        Some(note) if note.to == running => {
            let starts = note.starts.saturating_add(1);
            match new_version_started(dir, place, note, starts) {
                Next::Go(after) => Begin::Go(after),
                Next::HandOver => Begin::HandOver,
            }
        }
        other => {
            if other.is_some() {
                remove_note(dir);
            }
            place.clean();
            Begin::Check
        }
    }
}

/// Looks for a newer version and installs it before the server starts.
pub(super) fn look_and_install(
    place: &Place,
    dir: &Path,
    looks: bool,
    failed: Option<Version>,
    stop: &StopSignal,
    from: &Source,
) -> Next {
    if !will_check(looks, from) || stop.is_asked() {
        return Next::Go(None);
    }
    match install_newer(place, dir, failed, stop, from) {
        Some(()) => Next::HandOver,
        None => {
            place.drop_new();
            Next::Go(None)
        }
    }
}

/// Looks at the note of the last update, counts this start and, when it is time, goes back. Then
/// looks for a newer version and installs it before the server starts.
#[cfg(test)]
pub fn at_start(
    place: &Place,
    dir: &Path,
    looks: bool,
    failed: Option<Version>,
    stop: &StopSignal,
    from: &Source,
) -> Next {
    match begin(place, dir) {
        Begin::Go(after) => Next::Go(after),
        Begin::HandOver => Next::HandOver,
        Begin::Check => look_and_install(place, dir, looks, failed, stop, from),
    }
}

/// The old version starts after the new one was put back, or a power cut was in the middle of that.
fn old_version_after_going_back(dir: &Path, place: &Place, failed: Version) -> Next {
    if remember_failed(dir, failed) {
        remove_note(dir);
    }
    place.clean();
    Next::Go(Some(After::UpdateFailed(failed)))
}

/// The version that the update installed starts. It counts its start; once the count is at
/// `STARTS_BEFORE_GOING_BACK` it goes back to the old one.
fn new_version_started(dir: &Path, place: &Place, note: Note, starts: u32) -> Next {
    if starts < STARTS_BEFORE_GOING_BACK {
        let next = Note { starts, ..note };
        if let Err(error) = write_note(dir, &next) {
            super::log(format_args!("update: cannot write {UPDATE_FILE}: {error}"));
        }
        return Next::Go(Some(After::UpdatedFrom(note.from)));
    }
    if starts == STARTS_BEFORE_GOING_BACK {
        let next = Note { starts, ..note };
        if let Err(error) = write_note(dir, &next) {
            super::log(format_args!("update: cannot write {UPDATE_FILE}: {error}"));
        }
    }
    match place.go_back() {
        Ok(()) => {
            if remember_failed(dir, note.to) {
                remove_note(dir);
            } else {
                super::log(format_args!(
                    "update: the note for version {} stays until it can be recorded",
                    note.to
                ));
            }
            Next::HandOver
        }
        Err(error) => {
            super::log(format_args!("update: cannot go back from version {}: {error}", note.to));
            remove_note(dir);
            place.drop_new();
            Next::Go(Some(After::UpdatedFrom(note.from)))
        }
    }
}

/// The new version has started: the note goes, and what the update left beside the program.
pub fn confirm(dir: &Path, place: &Place) {
    remove_note(dir);
    place.clean();
}

/// Looks for and installs a newer version. `None` if there is nothing to install.
fn install_newer(
    place: &Place,
    dir: &Path,
    failed: Option<Version>,
    stop: &StopSignal,
    from: &Source,
) -> Option<()> {
    let running = Version::running();
    // The folder is tried before any request is made.
    place.can_write().ok()?;
    let release = check_within(from, running, stop)?.ok()??;
    if failed == Some(release.version) {
        super::log(format_args!(
            "update: version {} failed here before, and is not tried again",
            release.version
        ));
        return None;
    }
    keep_going(stop)?;
    let bytes = download_within(from, &release, stop)?;
    keep_going(stop)?;
    let package = match package::open(&bytes, &release, Program::Server) {
        Ok(package) => package,
        Err(_) => {
            super::log(format_args!(
                "update: the archive of version {} is not as the release describes",
                release.version
            ));
            return None;
        }
    };
    drop(bytes);
    keep_going(stop)?;
    place.write_new(&package).ok()?;
    drop(package);
    keep_going(stop)?;
    let stopped = || stop.is_asked();
    restart::self_check(place.new_path(), release.version, SELF_CHECK, stopped).ok()?;
    keep_going(stop)?;
    let note = Note { from: running, to: release.version, starts: 0 };
    if let Err(error) = write_note(dir, &note) {
        super::log(format_args!("update: cannot write {UPDATE_FILE}: {error}"));
        return None;
    }
    // Look at stop last, just before the swap: after it the hand-over is done.
    if stop.is_asked() {
        remove_note(dir);
        return None;
    }
    match place.swap() {
        Ok(()) => {
            super::log(format_args!(
                "update: version {} is installed and starts now",
                release.version
            ));
            Some(())
        }
        Err(_) => {
            super::log(format_args!(
                "update: version {} could not be put in place",
                release.version
            ));
            remove_note(dir);
            None
        }
    }
}

fn keep_going(stop: &StopSignal) -> Option<()> {
    (!stop.is_asked()).then_some(())
}

/// Why waiting for an answer ended.
enum Waited<T> {
    Ready(T),
    Stopped,
    Late,
    Broken,
}

/// Waits for the answer on `receiver` until the whole `deadline` or a stop.
fn wait_for<T>(
    receiver: &mpsc::Receiver<T>,
    deadline: Instant,
    stop: &StopSignal,
) -> Waited<T> {
    loop {
        if stop.is_asked() {
            return Waited::Stopped;
        }
        let now = Instant::now();
        if now >= deadline {
            return Waited::Late;
        }
        match receiver.recv_timeout((deadline - now).min(POLL)) {
            Ok(value) => return Waited::Ready(value),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Waited::Broken,
        }
    }
}

/// Asks for a new release, with `from.answer_within` for the whole answer.
fn check_within(
    from: &Source,
    running: Version,
    stop: &StopSignal,
) -> Option<Result<Option<Release>, fetch::CouldNotAsk>> {
    if stop.is_asked() {
        return None;
    }
    let (sender, receiver) = mpsc::channel();
    let where_to = from.where_to.clone();
    let spawned = thread::Builder::new().name("update-check".into()).spawn(move || {
        let result = fetch::check(&where_to, running, Program::Server);
        let _ = sender.send(result);
    });
    if let Err(error) = spawned {
        super::log(format_args!("update: cannot start the check: {error}"));
        return None;
    }
    let deadline = Instant::now() + from.answer_within;
    match wait_for(&receiver, deadline, stop) {
        Waited::Ready(result) => Some(result),
        Waited::Stopped => {
            super::log(format_args!("update: stopped while asking for a new version"));
            None
        }
        Waited::Late => {
            super::log(format_args!(
                "update: no answer about a new version within {:?}",
                from.answer_within
            ));
            None
        }
        Waited::Broken => Some(Err(fetch::CouldNotAsk)),
    }
}

/// Downloads the release, with `from.download_within` for the whole download. The thread that
/// reads the network writes no file; stopped or timed out, it is left to end and changes nothing.
fn download_within(from: &Source, release: &Release, stop: &StopSignal) -> Option<Vec<u8>> {
    if stop.is_asked() {
        return None;
    }
    let deadline = Instant::now() + from.download_within;
    let cancelled = Arc::new(AtomicBool::new(false));
    let (sender, receiver) = mpsc::channel();
    let where_to = from.where_to.clone();
    let wanted = release.clone();
    let flag = cancelled.clone();
    let blocked = stop.clone();
    let go_on = move || {
        !flag.load(Ordering::Relaxed) && !blocked.is_asked() && Instant::now() < deadline
    };
    let spawned = thread::Builder::new().name("update-download".into()).spawn(move || {
        let mut progress = |_percent: u8| {};
        let result = fetch::download(
            &where_to,
            &wanted,
            Program::Server,
            fetch::DOWNLOAD_SILENCE,
            &go_on,
            &mut progress,
        );
        let _ = sender.send(result);
    });
    if let Err(error) = spawned {
        super::log(format_args!("update: cannot start the download: {error}"));
        return None;
    }
    match wait_for(&receiver, deadline, stop) {
        Waited::Ready(Ok(bytes)) => Some(bytes),
        Waited::Ready(Err(_)) => None,
        Waited::Stopped => {
            cancelled.store(true, Ordering::Relaxed);
            super::log(format_args!("update: stopped while downloading version {}", release.version));
            None
        }
        Waited::Late => {
            cancelled.store(true, Ordering::Relaxed);
            super::log(format_args!(
                "update: the download of version {} took longer than {:?}",
                release.version, from.download_within
            ));
            None
        }
        Waited::Broken => {
            cancelled.store(true, Ordering::Relaxed);
            None
        }
    }
}

fn read_note(dir: &Path) -> Option<Note> {
    let path = dir.join(UPDATE_FILE);
    match fs::read(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => {
            super::log(format_args!("update: cannot read {}: {error}", path.display()));
            remove_note(dir);
            None
        }
        Ok(bytes) => match Note::read(&bytes) {
            Ok(note) => Some(note),
            Err(why) => {
                super::log(format_args!("update: cannot use {}: {why}", path.display()));
                remove_note(dir);
                None
            }
        },
    }
}

fn write_note(dir: &Path, note: &Note) -> io::Result<()> {
    note.save_to(&dir.join(UPDATE_FILE))
}

fn remove_note(dir: &Path) -> bool {
    let path = dir.join(UPDATE_FILE);
    match fs::remove_file(&path) {
        Ok(()) => true,
        Err(error) if error.kind() == ErrorKind::NotFound => true,
        Err(error) => {
            super::log(format_args!("update: cannot remove {}: {error}", path.display()));
            false
        }
    }
}

/// Puts `failed_update` into `config.json`, leaving everything else in it, and fails rather than
/// write a file that cannot be read.
fn remember_failed(dir: &Path, version: Version) -> bool {
    let path = dir.join("config.json");
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            super::log(format_args!(
                "update: cannot read {} to record the failed version: {error}",
                path.display()
            ));
            return false;
        }
    };
    let mut config: Config = match serde_json::from_slice(&bytes) {
        Ok(config) => config,
        Err(error) => {
            super::log(format_args!(
                "update: cannot read {} to record the failed version: {error}",
                path.display()
            ));
            return false;
        }
    };
    let text = version.to_string();
    if config.failed_update.as_deref() == Some(text.as_str()) {
        return true;
    }
    config.failed_update = Some(text);
    match config.save_to(&path) {
        Ok(()) => true,
        Err(error) => {
            super::log(format_args!("update: cannot write {}: {error}", path.display()));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::PoisonError;
    use std::thread;
    use std::time::{Duration, Instant};

    use tempfile::{TempDir, tempdir};

    use super::*;
    use crate::config::SavedEngine;
    use crate::server::run::{self, Ended};
    use crate::server::tests::logs;
    use crate::update::fetch::server::{self, StandIn};
    use crate::update::release::asset_name;
    use crate::update::test_support::{
        echo, program_name, release_json, release_server, script, script_content, server_archive,
        wait_for,
    };
    use crate::whole_machines::CHILDREN;

    struct Rig {
        _temp: TempDir,
        dir: PathBuf,
        place: Place,
        old: Vec<u8>,
    }

    fn version(major: u32, minor: u32, patch: u32) -> Version {
        Version { major, minor, patch }
    }

    fn newer() -> Version {
        version(Version::running().major + 1, 0, 0)
    }

    fn older() -> Version {
        version(0, 0, 0)
    }

    fn config() -> Config {
        Config {
            display_name: "attic".into(),
            port: 45678,
            sharing: false,
            port_mapping: false,
            overflow: true,
            look_for_updates: true,
            failed_update: None,
            engines: vec![SavedEngine {
                address: "127.0.0.1:11434".into(),
                name: "Ollama".into(),
            }],
            lan: true,
        }
    }

    fn rig() -> Rig {
        let temp = tempdir().unwrap();
        let dir = temp.path().join("settings");
        fs::create_dir_all(&dir).unwrap();
        let program = temp.path().join(program_name());
        script(&program, &[echo("0.0.0")]);
        let old = fs::read(&program).unwrap();
        let place = Place::of(program);
        config().save_to(&dir.join("config.json")).unwrap();
        Rig { _temp: temp, dir, place, old }
    }

    #[test]
    fn a_stop_after_the_swap_ends_well_and_leaves_the_new_version_for_next_start() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let rig = rig();
        let version = newer();
        let new_bytes = script_content(&[echo(&version.to_string())]).into_bytes();
        let archive = server_archive(version, &new_bytes);
        let stand_in = release_server(version, archive);
        let source = Source::stand_in(&stand_in.base());
        let stop = StopSignal::new();
        assert_eq!(
            at_start(&rig.place, &rig.dir, true, None, &stop, &source),
            Next::HandOver
        );
        assert_eq!(run::after_update_ended(&StopSignal::new()), Ended::HandOver);
        stop.ask();
        assert_eq!(run::after_update_ended(&stop), Ended::Well);
        assert_eq!(fs::read(rig.place.program()).unwrap(), new_bytes);
        assert_eq!(
            read_note(&rig.dir),
            Some(Note { from: Version::running(), to: version, starts: 0 })
        );
    }

    #[test]
    fn a_stop_after_going_back_ends_well_without_a_hand_over() {
        let rig = rig();
        let old = older();
        write_note(&rig.dir, &Note { from: old, to: Version::running(), starts: 3 }).unwrap();
        fs::write(rig.place.program(), b"new program").unwrap();
        fs::write(rig.place.old_path(), &rig.old).unwrap();
        let stop = StopSignal::new();
        stop.ask();
        let source = Source::stand_in("http://127.0.0.1:1");
        let ended = run::run_with(source, Some(rig.dir.clone()), &rig.place, stop);
        assert_eq!(ended, Ended::Well);
        assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
        let saved: Config =
            serde_json::from_slice(&fs::read(rig.dir.join("config.json")).unwrap()).unwrap();
        assert_eq!(saved.failed_update, Some(Version::running().to_string()));
    }

    #[test]
    fn damaged_settings_stop_the_start_before_any_request_is_made() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let rig = rig();
        fs::write(rig.dir.join("networks.json"), b"{ not json").unwrap();
        let version = newer();
        let new_bytes = script_content(&[echo(&version.to_string())]).into_bytes();
        let archive = server_archive(version, &new_bytes);
        let stand_in = release_server(version, archive);
        let source = Source::stand_in(&stand_in.base());
        let stop = StopSignal::new();
        let ended = run::run_with(source, Some(rig.dir.clone()), &rig.place, stop);
        assert_eq!(ended, Ended::Failed);
        assert_eq!(stand_in.count(), 0, "GitHub was asked although the server cannot start");
        assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
        assert!(!rig.dir.join(UPDATE_FILE).exists());
    }

    #[test]
    fn a_stop_during_the_check_ends_well_and_installs_nothing() {
        let rig = rig();
        let stand_in = StandIn::start(|_, _, _| {
            thread::sleep(Duration::from_secs(5));
        });
        let source = Source::stand_in(&stand_in.base());
        let stop = StopSignal::new();
        let dir = rig.dir.clone();
        let place = rig.place.clone();
        let asking_stop = stop.clone();
        let running = thread::spawn(move || {
            run::run_with(source, Some(dir), &place, asking_stop)
        });
        wait_for("the check to arrive", || stand_in.count() >= 1);
        stop.ask();
        let ended = running.join().unwrap();
        assert_eq!(ended, Ended::Well);
        assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
        assert!(!rig.dir.join(UPDATE_FILE).exists());
    }

    #[test]
    fn a_stop_command_during_a_hanging_check_is_answered_well_at_once() {
        let rig = rig();
        let stand_in = StandIn::start(|_, _, _| {
            thread::sleep(Duration::from_secs(5));
        });
        let source = Source::stand_in(&stand_in.base());
        let stop = StopSignal::new();
        let dir = rig.dir.clone();
        let place = rig.place.clone();
        let asking_stop = stop.clone();
        let running = thread::spawn(move || {
            run::run_with(source, Some(dir), &place, asking_stop)
        });
        wait_for("the check to arrive", || stand_in.count() >= 1);
        let begun = Instant::now();
        let reply = crate::server::control::send(
            &rig.dir,
            &crate::server::control::Request::Stop,
            Duration::from_secs(2),
        )
        .expect("the stop is answered");
        assert!(begun.elapsed() < Duration::from_secs(1), "stop took {:?}", begun.elapsed());
        assert_eq!(reply.code, 0, "{reply:?}");
        assert_eq!(running.join().unwrap(), Ended::Well);
    }

    #[test]
    fn a_stop_after_go_starts_no_core_and_leaves_the_note() {
        let rig = rig();
        write_note(
            &rig.dir,
            &Note { from: older(), to: Version::running(), starts: 1 },
        )
        .unwrap();
        fs::write(rig.place.program(), b"new program").unwrap();
        fs::write(rig.place.old_path(), &rig.old).unwrap();
        let stop = StopSignal::new();
        stop.ask();
        let source = Source::stand_in("http://127.0.0.1:1");
        let ended = run::run_with(source, Some(rig.dir.clone()), &rig.place, stop);
        assert_eq!(ended, Ended::Well);
        assert!(rig.dir.join(UPDATE_FILE).exists());
    }

    #[test]
    fn a_newer_version_is_found_installed_and_leaves_a_note() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let rig = rig();
        let before = fs::read(rig.dir.join("config.json")).unwrap();
        let version = newer();
        let new_bytes = script_content(&[echo(&version.to_string())]).into_bytes();
        let archive = server_archive(version, &new_bytes);
        let stand_in = release_server(version, archive);
        let source = Source::stand_in(&stand_in.base());
        let stop = StopSignal::new();
        let next = at_start(&rig.place, &rig.dir, true, None, &stop, &source);
        assert_eq!(next, Next::HandOver);
        assert_eq!(
            read_note(&rig.dir),
            Some(Note { from: Version::running(), to: version, starts: 0 })
        );
        assert_eq!(fs::read(rig.place.program()).unwrap(), new_bytes);
        assert_eq!(fs::read(rig.place.old_path()).unwrap(), rig.old);
        assert!(!rig.place.new_path().exists());
        assert_eq!(fs::read(rig.dir.join("config.json")).unwrap(), before);
        let got = stand_in.got();
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got[0].path.ends_with("/releases/latest"), "{}", got[0].path);
        assert!(got[1].path.ends_with(&asset_name(Program::Server, version)), "{}", got[1].path);
    }

    #[test]
    fn the_same_version_is_not_installed() {
        let rig = rig();
        let version = Version::running();
        let archive = server_archive(version, b"the archive");
        let stand_in = release_server(version, archive);
        let source = Source::stand_in(&stand_in.base());
        let stop = StopSignal::new();
        assert_eq!(
            at_start(&rig.place, &rig.dir, true, None, &stop, &source),
            Next::Go(None)
        );
        assert_eq!(stand_in.count(), 1);
        assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
        assert!(!rig.dir.join(UPDATE_FILE).exists());
        assert!(!rig.place.new_path().exists());
    }

    #[test]
    fn a_version_that_failed_is_not_tried_again() {
        let rig = rig();
        let version = newer();
        let archive = server_archive(version, b"the archive");
        let stand_in = release_server(version, archive);
        let source = Source::stand_in(&stand_in.base());
        let stop = StopSignal::new();
        assert_eq!(
            at_start(&rig.place, &rig.dir, true, Some(version), &stop, &source),
            Next::Go(None)
        );
        assert_eq!(stand_in.count(), 1, "the download was asked for anyway");
        assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
        assert!(!rig.dir.join(UPDATE_FILE).exists());
        assert!(!rig.place.new_path().exists());
    }

    #[test]
    fn a_broken_archive_is_not_installed() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        // The bytes that arrive are not the ones the release describes.
        let first = rig();
        let version = newer();
        let archive = server_archive(version, b"the archive");
        let answer = release_json(version, &archive);
        let stand_in = StandIn::start(move |path, stream, _| {
            if path.starts_with("/repos/") {
                server::respond(stream, 200, "", &answer);
            } else {
                server::respond(stream, 200, "", b"not the archive");
            }
        });
        let source = Source::stand_in(&stand_in.base());
        let stop = StopSignal::new();
        assert_eq!(
            at_start(&first.place, &first.dir, true, None, &stop, &source),
            Next::Go(None)
        );
        assert_eq!(fs::read(first.place.program()).unwrap(), first.old);
        assert!(!first.dir.join(UPDATE_FILE).exists());
        assert!(!first.place.new_path().exists());

        // A whole archive whose program does not pass its self-check.
        let second = rig();
        let bad_program = script_content(&[echo("0.0.1")]).into_bytes();
        let archive = server_archive(version, &bad_program);
        let stand_in = release_server(version, archive);
        let source = Source::stand_in(&stand_in.base());
        assert_eq!(
            at_start(&second.place, &second.dir, true, None, &stop, &source),
            Next::Go(None)
        );
        assert_eq!(fs::read(second.place.program()).unwrap(), second.old);
        assert!(!second.dir.join(UPDATE_FILE).exists());
        assert!(!second.place.new_path().exists());
    }

    #[test]
    fn a_folder_that_cannot_be_written_to_makes_no_request() {
        let rig = rig();
        let place = Place::of(rig._temp.path().join("absent").join(program_name()));
        let version = newer();
        let archive = server_archive(version, b"the archive");
        let stand_in = release_server(version, archive);
        let source = Source::stand_in(&stand_in.base());
        let stop = StopSignal::new();
        assert_eq!(
            at_start(&place, &rig.dir, true, None, &stop, &source),
            Next::Go(None)
        );
        assert_eq!(stand_in.count(), 0, "a request was made before the folder was tried");
        assert!(!rig.dir.join(UPDATE_FILE).exists());
    }

    #[test]
    fn update_json_that_cannot_be_written_means_no_swap() {
        let _alone = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        let rig = rig();
        fs::create_dir(rig.dir.join(UPDATE_FILE)).unwrap();
        let version = newer();
        let new_bytes = script_content(&[echo(&version.to_string())]).into_bytes();
        let archive = server_archive(version, &new_bytes);
        let stand_in = release_server(version, archive);
        let source = Source::stand_in(&stand_in.base());
        let stop = StopSignal::new();
        assert_eq!(
            at_start(&rig.place, &rig.dir, true, None, &stop, &source),
            Next::Go(None)
        );
        assert_eq!(stand_in.count(), 2, "the update was not tried to the end");
        assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
        assert!(!rig.place.old_path().exists());
        assert!(!rig.place.new_path().exists());
        assert!(rig.dir.join(UPDATE_FILE).is_dir());
    }

    #[test]
    fn stop_ends_the_check_within_a_second() {
        let rig = rig();
        let stand_in = StandIn::start(|_, _, _| {
            thread::sleep(Duration::from_secs(5));
        });
        let source = Source::stand_in(&stand_in.base());
        let stop = StopSignal::new();
        let dir = rig.dir.clone();
        let place = rig.place.clone();
        let asking_stop = stop.clone();
        let source_copy = source.clone();
        let running = thread::spawn(move || {
            at_start(&place, &dir, true, None, &asking_stop, &source_copy)
        });
        wait_for("the check to arrive", || stand_in.count() >= 1);
        let begun = Instant::now();
        stop.ask();
        let next = running.join().unwrap();
        let took = begun.elapsed();
        assert!(took < Duration::from_secs(1), "stopping took {took:?}");
        assert_eq!(next, Next::Go(None));
        assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
        assert!(!rig.dir.join(UPDATE_FILE).exists());
        assert!(!rig.place.new_path().exists());
    }

    #[test]
    fn stop_ends_the_download_within_a_second_and_leaves_nothing_behind() {
        let rig = rig();
        let version = newer();
        let archive = vec![b'x'; 8000];
        let answer = release_json(version, &archive);
        let stand_in = StandIn::start(move |path, stream, _| {
            if path.starts_with("/repos/") {
                server::respond(stream, 200, "", &answer);
                return;
            }
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                archive.len()
            );
            if stream.write_all(head.as_bytes()).is_err() {
                return;
            }
            for _ in 0..8 {
                if stream.write_all(&[b'x'; 1000]).is_err() {
                    return;
                }
                let _ = stream.flush();
                thread::sleep(Duration::from_millis(100));
            }
        });
        let source = Source::stand_in(&stand_in.base());
        let stop = StopSignal::new();
        let dir = rig.dir.clone();
        let place = rig.place.clone();
        let asking_stop = stop.clone();
        let source_copy = source.clone();
        let running = thread::spawn(move || {
            at_start(&place, &dir, true, None, &asking_stop, &source_copy)
        });
        wait_for("the download to arrive", || stand_in.count() >= 2);
        let begun = Instant::now();
        stop.ask();
        let next = running.join().unwrap();
        let took = begun.elapsed();
        assert!(took < Duration::from_secs(1), "stopping took {took:?}");
        assert_eq!(next, Next::Go(None));
        thread::sleep(Duration::from_millis(250));
        assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
        assert!(!rig.dir.join(UPDATE_FILE).exists());
        assert!(!rig.place.new_path().exists());
    }

    #[test]
    fn the_download_total_is_enforced_not_only_the_silence() {
        let rig = rig();
        let version = newer();
        let archive = vec![b'x'; 8000];
        let answer = release_json(version, &archive);
        let stand_in = StandIn::start(move |path, stream, _| {
            if path.starts_with("/repos/") {
                server::respond(stream, 200, "", &answer);
                return;
            }
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                archive.len()
            );
            if stream.write_all(head.as_bytes()).is_err() {
                return;
            }
            for _ in 0..40 {
                if stream.write_all(&[b'x'; 100]).is_err() {
                    return;
                }
                let _ = stream.flush();
                thread::sleep(Duration::from_millis(50));
            }
        });
        let source = Source::stand_in_within(
            &stand_in.base(),
            Duration::from_secs(2),
            Duration::from_millis(300),
        );
        let stop = StopSignal::new();
        let begun = Instant::now();
        assert_eq!(
            at_start(&rig.place, &rig.dir, true, None, &stop, &source),
            Next::Go(None)
        );
        let took = begun.elapsed();
        assert!(took >= Duration::from_millis(150), "{took:?}");
        assert!(took < Duration::from_secs(2), "{took:?}");
        assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
        assert!(!rig.dir.join(UPDATE_FILE).exists());
        assert!(!rig.place.new_path().exists());
    }

    #[test]
    fn no_update_when_the_switch_is_off_or_a_stop_was_asked() {
        let rig = rig();
        let version = newer();
        let archive = server_archive(version, b"the archive");
        let stand_in = release_server(version, archive);
        let source = Source::stand_in(&stand_in.base());
        let stop = StopSignal::new();
        assert_eq!(
            at_start(&rig.place, &rig.dir, false, None, &stop, &source),
            Next::Go(None)
        );
        assert_eq!(stand_in.count(), 0);
        stop.ask();
        assert_eq!(
            at_start(&rig.place, &rig.dir, true, None, &stop, &source),
            Next::Go(None)
        );
        assert_eq!(stand_in.count(), 0);
    }

    #[test]
    fn debug_builds_without_a_built_in_stand_in_do_not_update() {
        let local = Where::from_built(Some("http://127.0.0.1:4567"));
        assert!(updates_enabled(&local));
        let github = Where::from_built(None);
        assert_eq!(updates_enabled(&github), !cfg!(debug_assertions));
    }

    #[test]
    fn the_starts_are_counted_and_the_fourth_goes_back() {
        let rig = rig();
        let running = Version::running();
        let old = older();
        let note = Note { from: old, to: running, starts: 0 };
        write_note(&rig.dir, &note).unwrap();
        fs::write(rig.place.program(), b"new program").unwrap();
        fs::write(rig.place.old_path(), &rig.old).unwrap();
        let source = Source::stand_in("http://127.0.0.1:1");
        let stop = StopSignal::new();
        for expected in 1..=3 {
            assert_eq!(
                at_start(&rig.place, &rig.dir, false, None, &stop, &source),
                Next::Go(Some(After::UpdatedFrom(old)))
            );
            assert_eq!(read_note(&rig.dir).unwrap().starts, expected);
            assert_eq!(fs::read(rig.place.program()).unwrap(), b"new program");
        }
        assert_eq!(
            at_start(&rig.place, &rig.dir, false, None, &stop, &source),
            Next::HandOver
        );
        assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
        assert_eq!(fs::read(rig.place.failed_path()).unwrap(), b"new program");
        assert!(!rig.place.old_path().exists());
        assert!(!rig.dir.join(UPDATE_FILE).exists());
        let saved: Config =
            serde_json::from_slice(&fs::read(rig.dir.join("config.json")).unwrap()).unwrap();
        assert_eq!(saved.failed_update, Some(running.to_string()));
    }

    #[test]
    fn the_fourth_start_goes_back_even_when_the_note_cannot_be_written() {
        let rig = rig();
        let old = older();
        write_note(&rig.dir, &Note { from: old, to: Version::running(), starts: 3 }).unwrap();
        fs::write(rig.place.program(), b"new program").unwrap();
        fs::write(rig.place.old_path(), &rig.old).unwrap();
        fs::create_dir(rig.dir.join(format!("{UPDATE_FILE}.tmp"))).unwrap();
        let source = Source::stand_in("http://127.0.0.1:1");
        let stop = StopSignal::new();
        assert_eq!(
            at_start(&rig.place, &rig.dir, false, None, &stop, &source),
            Next::HandOver
        );
        assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
        assert_eq!(fs::read(rig.place.failed_path()).unwrap(), b"new program");
        assert!(!rig.dir.join(UPDATE_FILE).exists());
        assert!(
            logs().iter().any(|line| line.contains("cannot write update.json")),
            "{:?}",
            logs()
        );
    }

    #[test]
    fn a_power_cut_during_the_download_cleans_the_new_program() {
        let rig = rig();
        fs::write(rig.place.new_path(), b"new program").unwrap();
        let source = Source::stand_in("http://127.0.0.1:1");
        let stop = StopSignal::new();
        assert_eq!(
            at_start(&rig.place, &rig.dir, false, None, &stop, &source),
            Next::Go(None)
        );
        assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
        assert!(!rig.place.new_path().exists());
        assert!(!rig.dir.join(UPDATE_FILE).exists());
    }

    #[test]
    fn a_power_cut_after_the_note_before_the_swap_removes_the_note() {
        let rig = rig();
        let before = fs::read(rig.dir.join("config.json")).unwrap();
        write_note(&rig.dir, &Note { from: Version::running(), to: newer(), starts: 0 }).unwrap();
        fs::write(rig.place.new_path(), b"new program").unwrap();
        let source = Source::stand_in("http://127.0.0.1:1");
        let stop = StopSignal::new();
        assert_eq!(
            at_start(&rig.place, &rig.dir, false, None, &stop, &source),
            Next::Go(None)
        );
        assert!(!rig.dir.join(UPDATE_FILE).exists());
        assert!(!rig.place.new_path().exists());
        assert!(!rig.place.old_path().exists());
        assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
        assert_eq!(fs::read(rig.dir.join("config.json")).unwrap(), before);
    }

    #[test]
    fn a_power_cut_after_the_swap_is_counted_by_the_new_version() {
        let rig = rig();
        let old = older();
        write_note(&rig.dir, &Note { from: old, to: Version::running(), starts: 0 }).unwrap();
        fs::write(rig.place.program(), b"new program").unwrap();
        fs::write(rig.place.old_path(), &rig.old).unwrap();
        let source = Source::stand_in("http://127.0.0.1:1");
        let stop = StopSignal::new();
        assert_eq!(
            at_start(&rig.place, &rig.dir, false, None, &stop, &source),
            Next::Go(Some(After::UpdatedFrom(old)))
        );
        assert_eq!(read_note(&rig.dir).unwrap().starts, 1);
        assert_eq!(fs::read(rig.place.program()).unwrap(), b"new program");
    }

    #[test]
    fn a_power_cut_after_the_fourth_start_before_going_back_goes_back() {
        let rig = rig();
        let old = older();
        write_note(&rig.dir, &Note { from: old, to: Version::running(), starts: 4 }).unwrap();
        fs::write(rig.place.program(), b"new program").unwrap();
        fs::write(rig.place.old_path(), &rig.old).unwrap();
        let source = Source::stand_in("http://127.0.0.1:1");
        let stop = StopSignal::new();
        assert_eq!(
            at_start(&rig.place, &rig.dir, false, None, &stop, &source),
            Next::HandOver
        );
        assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
        assert!(!rig.dir.join(UPDATE_FILE).exists());
        let saved: Config =
            serde_json::from_slice(&fs::read(rig.dir.join("config.json")).unwrap()).unwrap();
        assert_eq!(saved.failed_update, Some(Version::running().to_string()));
    }

    #[test]
    fn a_power_cut_in_the_first_step_of_going_back_still_goes_back() {
        let rig = rig();
        let old = older();
        write_note(&rig.dir, &Note { from: old, to: Version::running(), starts: 4 }).unwrap();
        fs::write(rig.place.program(), b"new program").unwrap();
        fs::write(rig.place.old_path(), &rig.old).unwrap();
        fs::write(rig.place.failed_path(), b"stale failed").unwrap();
        let source = Source::stand_in("http://127.0.0.1:1");
        let stop = StopSignal::new();
        assert_eq!(
            at_start(&rig.place, &rig.dir, false, None, &stop, &source),
            Next::HandOver
        );
        assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
        assert_eq!(fs::read(rig.place.failed_path()).unwrap(), b"new program");
        assert!(!rig.dir.join(UPDATE_FILE).exists());
    }

    #[test]
    fn a_power_cut_after_going_back_is_learned_from_the_note() {
        let rig = rig();
        let failed = newer();
        write_note(&rig.dir, &Note { from: Version::running(), to: failed, starts: 4 }).unwrap();
        fs::write(rig.place.failed_path(), b"new program").unwrap();
        let source = Source::stand_in("http://127.0.0.1:1");
        let stop = StopSignal::new();
        assert_eq!(
            at_start(&rig.place, &rig.dir, false, None, &stop, &source),
            Next::Go(Some(After::UpdateFailed(failed)))
        );
        assert!(!rig.dir.join(UPDATE_FILE).exists());
        assert!(!rig.place.failed_path().exists());
        assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
        let saved: Config =
            serde_json::from_slice(&fs::read(rig.dir.join("config.json")).unwrap()).unwrap();
        assert_eq!(saved.failed_update, Some(failed.to_string()));
    }

    #[test]
    fn a_power_cut_after_failed_update_before_the_note_goes_removes_the_note() {
        let rig = rig();
        let failed = newer();
        let mut saved = config();
        saved.failed_update = Some(failed.to_string());
        saved.save_to(&rig.dir.join("config.json")).unwrap();
        write_note(&rig.dir, &Note { from: Version::running(), to: failed, starts: 4 }).unwrap();
        fs::write(rig.place.failed_path(), b"new program").unwrap();
        let source = Source::stand_in("http://127.0.0.1:1");
        let stop = StopSignal::new();
        assert_eq!(
            at_start(&rig.place, &rig.dir, false, Some(failed), &stop, &source),
            Next::Go(Some(After::UpdateFailed(failed)))
        );
        assert!(!rig.dir.join(UPDATE_FILE).exists());
        assert!(!rig.place.failed_path().exists());
        let on_disk: Config =
            serde_json::from_slice(&fs::read(rig.dir.join("config.json")).unwrap()).unwrap();
        assert_eq!(on_disk, saved);
    }

    #[test]
    fn a_power_cut_after_the_note_goes_cleans_the_failed_program() {
        let rig = rig();
        let before = fs::read(rig.dir.join("config.json")).unwrap();
        fs::write(rig.place.failed_path(), b"new program").unwrap();
        let source = Source::stand_in("http://127.0.0.1:1");
        let stop = StopSignal::new();
        assert_eq!(
            at_start(&rig.place, &rig.dir, false, None, &stop, &source),
            Next::Go(None)
        );
        assert!(!rig.place.failed_path().exists());
        assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
        assert_eq!(fs::read(rig.dir.join("config.json")).unwrap(), before);
    }

    #[test]
    fn an_unreadable_note_is_logged_and_removed_and_the_start_goes_on() {
        let rig = rig();
        fs::write(rig.dir.join(UPDATE_FILE), b"{ not json").unwrap();
        let source = Source::stand_in("http://127.0.0.1:1");
        let stop = StopSignal::new();
        assert_eq!(
            at_start(&rig.place, &rig.dir, false, None, &stop, &source),
            Next::Go(None)
        );
        assert!(!rig.dir.join(UPDATE_FILE).exists());
        assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
        assert!(
            logs().iter().any(|line| line.contains("update.json") && line.contains("cannot use")),
            "{:?}",
            logs()
        );
    }

    #[test]
    fn failed_update_leaves_the_other_settings_as_they_are() {
        let rig = rig();
        let failed = newer();
        write_note(&rig.dir, &Note { from: Version::running(), to: failed, starts: 4 }).unwrap();
        fs::write(rig.place.failed_path(), b"new program").unwrap();
        let source = Source::stand_in("http://127.0.0.1:1");
        let stop = StopSignal::new();
        assert_eq!(
            at_start(&rig.place, &rig.dir, false, None, &stop, &source),
            Next::Go(Some(After::UpdateFailed(failed)))
        );
        let saved: Config =
            serde_json::from_slice(&fs::read(rig.dir.join("config.json")).unwrap()).unwrap();
        assert_eq!(
            saved,
            Config { failed_update: Some(failed.to_string()), ..config() }
        );
    }

    #[test]
    fn a_config_that_cannot_be_read_is_not_overwritten_and_the_note_stays() {
        let rig = rig();
        let failed = newer();
        let damaged = b"{ not a config".to_vec();
        fs::write(rig.dir.join("config.json"), &damaged).unwrap();
        write_note(&rig.dir, &Note { from: Version::running(), to: failed, starts: 4 }).unwrap();
        fs::write(rig.place.failed_path(), b"new program").unwrap();
        let source = Source::stand_in("http://127.0.0.1:1");
        let stop = StopSignal::new();
        assert_eq!(
            at_start(&rig.place, &rig.dir, false, None, &stop, &source),
            Next::Go(Some(After::UpdateFailed(failed)))
        );
        assert_eq!(fs::read(rig.dir.join("config.json")).unwrap(), damaged);
        assert!(rig.dir.join(UPDATE_FILE).exists(), "the note was removed before it was recorded");
    }

    #[test]
    fn confirm_removes_the_note_and_what_is_beside_the_program() {
        let rig = rig();
        write_note(&rig.dir, &Note { from: older(), to: Version::running(), starts: 1 }).unwrap();
        fs::write(rig.place.old_path(), &rig.old).unwrap();
        fs::write(rig.place.failed_path(), b"failed").unwrap();
        fs::write(rig.place.new_path(), b"new").unwrap();
        confirm(&rig.dir, &rig.place);
        assert!(!rig.dir.join(UPDATE_FILE).exists());
        assert!(!rig.place.old_path().exists());
        assert!(!rig.place.failed_path().exists());
        assert!(!rig.place.new_path().exists());
        assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
    }

    #[test]
    fn settings_are_read_without_touching_the_file() {
        let temp = tempdir().unwrap();
        let dir = temp.path();
        assert_eq!(settings(dir), (true, None));

        let mut saved = config();
        saved.look_for_updates = false;
        saved.failed_update = Some("0.1.0".into());
        saved.save_to(&dir.join("config.json")).unwrap();
        assert_eq!(settings(dir), (false, Some("0.1.0".parse().unwrap())));

        let damaged = b"{ damaged".to_vec();
        fs::write(dir.join("config.json"), &damaged).unwrap();
        assert_eq!(settings(dir), (false, None));
        assert_eq!(fs::read(dir.join("config.json")).unwrap(), damaged);
    }

    /// Left out of the fast tests, for they take seconds each.
    mod slow {
        use super::*;

        #[test]
        fn no_answer_for_ten_seconds_starts_the_version_it_has() {
            let rig = rig();
            let stand_in = StandIn::start(|_, _, _| {
                thread::sleep(Duration::from_secs(12));
            });
            let source = Source::stand_in(&stand_in.base());
            let stop = StopSignal::new();
            let begun = Instant::now();
            assert_eq!(
                at_start(&rig.place, &rig.dir, true, None, &stop, &source),
                Next::Go(None)
            );
            let took = begun.elapsed();
            assert!(took >= Duration::from_secs(9), "{took:?}");
            assert!(took < Duration::from_secs(12), "{took:?}");
            assert_eq!(fs::read(rig.place.program()).unwrap(), rig.old);
            assert!(!rig.dir.join(UPDATE_FILE).exists());
            assert!(!rig.place.new_path().exists());
        }
    }
}
