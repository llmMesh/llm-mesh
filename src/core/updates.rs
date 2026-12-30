//! The update state: what is known of a newer release, what the line says, when to ask, and when
//! the program is replaced. What it does not know is asked of the update thread, which tells the
//! core through the inbox.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::state::{HasStarted, KnownRelease, NotOffered, RestartCell, UpdateLine, UpdateView};
use crate::proxy::{Gate, OwnStatus};
use crate::update::release::Release;
use crate::update::restart::{After, Restart};
use crate::update::{FetchId, UpdateControl, UpdateNews, UpdateProblem, Version};

/// How much of the time between two ticks counts as awake: a computer that slept does not
/// count its sleep.
const MOST_AWAKE_STEP: Duration = Duration::from_secs(5);

/// The times at which the update work happens, in one place so that tests can go through hours.
#[derive(Clone, Copy, Debug)]
pub struct Times {
    pub first_check: Duration,
    pub check_every: Duration,
    pub after_failure: Duration,
    pub wait: Duration,
    pub old_every: Duration,
}

impl Times {
    /// The real times of the app.
    pub const APP: Times = Times {
        first_check: Duration::from_secs(30),
        check_every: Duration::from_secs(24 * 60 * 60),
        after_failure: Duration::from_secs(60 * 60),
        wait: Duration::from_secs(30 * 60),
        old_every: Duration::from_secs(60),
    };
}

/// What the update state is made with.
pub struct UpdateSetup {
    pub control: Option<Arc<dyn UpdateControl>>,
    pub gate: Gate,
    pub own: OwnStatus,
    pub restart: RestartCell,
    pub has_started: HasStarted,
    pub first_run: bool,
    pub look_for_updates: bool,
    pub failed_update: Option<String>,
    pub after: Option<After>,
    /// The `--config-dir` given, to pass on after an update.
    pub restart_config_dir: Option<PathBuf>,
    pub times: Times,
    pub now: Instant,
}

/// All the state of updating that the core keeps.
pub struct Updates {
    control: Option<Arc<dyn UpdateControl>>,
    gate: Gate,
    own: OwnStatus,
    restart: RestartCell,
    has_started: HasStarted,
    restart_config_dir: Option<PathBuf>,
    running: Version,
    look_for_updates: bool,
    /// The first run is over.
    is_on: bool,
    failed_update: Option<Version>,
    /// A version that the user put away: not offered in the line again in this run.
    dismissed: Option<Version>,
    known: KnownRelease,
    /// The last answer from GitHub was a newer release.
    offered: bool,
    /// The release that is known, if one is available.
    available: Option<Release>,
    line: Option<UpdateLine>,
    checking: Option<Check>,
    fetch: Option<Fetch>,
    next_fetch: FetchId,
    next_check: Option<Instant>,
    /// How long the install has waited awake.
    waiting_awake: Duration,
    /// When the tick last looked at the time.
    last_tick: Instant,
    next_old: Instant,
    old_gone: bool,
    /// The program was replaced: the restart cell has what is needed to start it.
    replaced: bool,
    /// `failed_update` changed and must be written to the config file.
    dirty: bool,
    times: Times,
}

struct Check {
    /// The user asked for this check, or asked while it ran.
    asked: bool,
    before_known: KnownRelease,
}

struct Fetch {
    id: FetchId,
    release: Release,
}

impl Updates {
    pub fn new(setup: UpdateSetup) -> Self {
        let running = Version::running();
        let parsed_failed =
            setup.failed_update.as_deref().and_then(|text| text.parse::<Version>().ok());
        let mut failed_update = parsed_failed.filter(|version| *version > running);
        let mut dirty = setup.failed_update.is_some() && failed_update.is_none();
        let mut line = None;
        if let Some(after) = setup.after {
            match after {
                After::UpdatedFrom(_) => {
                    line = Some(UpdateLine::Updated { version: running });
                }
                After::UpdateFailed(version) => {
                    line = Some(UpdateLine::Failed {
                        version,
                        why: UpdateProblem::DidNotStart { back_to: running },
                    });
                    if failed_update != Some(version) {
                        failed_update = Some(version);
                        dirty = true;
                    }
                }
            }
        }
        let old_gone = setup.control.is_none();
        let next_old = setup.now + setup.times.old_every;
        let next_check = (!setup.first_run).then(|| setup.now + setup.times.first_check);
        Self {
            control: setup.control,
            gate: setup.gate,
            own: setup.own,
            restart: setup.restart,
            has_started: setup.has_started,
            restart_config_dir: setup.restart_config_dir,
            running,
            look_for_updates: setup.look_for_updates,
            is_on: !setup.first_run,
            failed_update,
            dismissed: None,
            known: KnownRelease::NotAsked,
            offered: false,
            available: None,
            line,
            checking: None,
            fetch: None,
            next_fetch: 1,
            next_check,
            waiting_awake: Duration::ZERO,
            last_tick: setup.now,
            next_old,
            old_gone,
            replaced: false,
            dirty,
            times: setup.times,
        }
    }

    pub fn view(&self) -> Option<UpdateView> {
        self.control.as_ref()?;
        let can_update = self.offered
            && self.available.is_some()
            && !matches!(
                self.line,
                Some(
                    UpdateLine::Downloading { .. }
                        | UpdateLine::Waiting { .. }
                        | UpdateLine::Restarting
                )
            );
        let not_offered = match self.known {
            KnownRelease::Available(version) if self.failed_update == Some(version) => {
                Some(NotOffered::FailedHere)
            }
            KnownRelease::Available(_) if !self.look_for_updates => Some(NotOffered::UpdatesOff),
            _ => None,
        };
        Some(UpdateView {
            running: self.running,
            known: self.known,
            line: self.line,
            can_update,
            not_offered,
        })
    }

    pub fn failed_update(&self) -> Option<Version> {
        self.failed_update
    }

    #[cfg(test)]
    pub(crate) fn available_version(&self) -> Option<Version> {
        self.available.as_ref().map(|release| release.version)
    }

    /// Whether `failed_update` changed since the last call. The caller saves it.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// The first run is over: the first check is due `first_check` from now.
    pub fn first_run_over(&mut self, now: Instant) {
        self.is_on = true;
        if self.next_check.is_none() {
            self.next_check = Some(now + self.times.first_check);
        }
    }

    pub fn set_look_for_updates(&mut self, on: bool) {
        if self.look_for_updates == on {
            return;
        }
        self.look_for_updates = on;
        if !on {
            if matches!(self.line, Some(UpdateLine::Found { .. })) {
                self.line = None;
            }
        } else if let KnownRelease::Available(version) = self.known {
            self.offer(version);
        }
    }

    pub fn hear(&mut self, news: UpdateNews, now: Instant) {
        match news {
            UpdateNews::Checked(result) => self.checked(result, now),
            UpdateNews::Progress { fetch, percent } => self.progress(fetch, percent),
            UpdateNews::Ready { fetch } => self.ready(fetch, now),
            UpdateNews::Failed { fetch, why } => self.failed(fetch, why),
        }
    }

    /// Looks at the time: the old program is tried, a check is asked for, and a waiting install
    /// swaps the program when the gate closes. `true` if the gate was closed just now.
    pub fn tick(&mut self, now: Instant) -> bool {
        let step = now.saturating_duration_since(self.last_tick).min(MOST_AWAKE_STEP);
        self.last_tick = now;
        let control = self.control.clone();
        if !self.replaced
            && !self.old_gone
            && self.has_started.is_set()
            && now >= self.next_old
            && let Some(control) = control
        {
            if control.drop_old() {
                self.old_gone = true;
            } else {
                self.next_old = now + self.times.old_every;
            }
        }
        self.maybe_check(now);
        let mut swap = false;
        if let Some(UpdateLine::Waiting { version }) = self.line {
            self.waiting_awake += step;
            if self.gate.close_if_idle() {
                swap = true;
            } else if self.waiting_awake >= self.times.wait {
                self.give_up_waiting(version);
            }
        }
        swap
    }

    /// Swaps the program on the core's thread and keeps what the restart needs. Called after the
    /// snapshot of `Waiting` was published.
    pub fn swap(&mut self) {
        let (version, control) = match (self.line, self.control.clone()) {
            (Some(UpdateLine::Waiting { version }), Some(control)) => (version, control),
            _ => return,
        };
        match control.swap() {
            Ok(()) => {
                let restart = Restart {
                    place: control.place(),
                    from: self.running,
                    to: version,
                    ended_well: false,
                    config_dir: self.restart_config_dir.clone(),
                };
                *lock(&self.restart) = Some(restart);
                self.waiting_awake = Duration::ZERO;
                self.line = Some(UpdateLine::Restarting);
                self.replaced = true;
            }
            Err(why) => {
                control.cancel();
                self.leave_waiting();
                self.line = Some(UpdateLine::Failed { version, why });
            }
        }
    }

    /// When the app ends: cancels a download at once, unless the program was replaced.
    pub fn stop(&mut self) {
        if !self.replaced
            && let Some(control) = &self.control
        {
            control.cancel();
        }
    }

    /// Once the node has ended: the restart cell gets whether it ended in time.
    pub fn shut_down(&mut self, ended_well: bool) {
        if self.replaced {
            let mut cell = lock(&self.restart);
            if let Some(restart) = cell.as_mut() {
                restart.ended_well = ended_well;
            }
        }
    }

    fn may_offer(&self, version: Version) -> bool {
        self.look_for_updates
            && self.failed_update != Some(version)
            && self.dismissed.is_none_or(|dismissed| version > dismissed)
    }

    fn maybe_check(&mut self, now: Instant) {
        if !self.is_on
            || !self.look_for_updates
            || self.checking.is_some()
            || self.control.is_none()
        {
            return;
        }
        let Some(due) = self.next_check else { return };
        if now < due {
            return;
        }
        self.start_check(false);
    }

    pub fn check(&mut self) {
        if let Some(check) = &mut self.checking {
            check.asked = true;
            return;
        }
        self.start_check(true);
    }

    fn start_check(&mut self, asked: bool) {
        let Some(control) = self.control.clone() else { return };
        let before_known = self.known;
        self.checking = Some(Check { asked, before_known });
        self.known = KnownRelease::Asking;
        self.next_check = None;
        control.check();
    }

    fn checked(
        &mut self,
        result: Result<Option<Release>, crate::update::CouldNotAsk>,
        now: Instant,
    ) {
        let Some(check) = self.checking.take() else { return };
        match result {
            Ok(Some(release)) => {
                self.next_check = Some(now + self.times.check_every);
                let version = release.version;
                self.known = KnownRelease::Available(version);
                self.offered = true;
                self.available = Some(release);
                self.offer(version);
            }
            Ok(None) => {
                self.next_check = Some(now + self.times.check_every);
                self.known = KnownRelease::UpToDate;
                self.offered = false;
                if matches!(self.line, Some(UpdateLine::Found { .. })) {
                    self.line = None;
                }
            }
            Err(_) => {
                self.next_check = Some(now + self.times.after_failure);
                if check.asked {
                    self.known = KnownRelease::CouldNotAsk;
                } else {
                    self.known = check.before_known;
                }
            }
        }
    }

    fn offer(&mut self, version: Version) {
        match self.line {
            Some(UpdateLine::Downloading { .. })
            | Some(UpdateLine::Waiting { .. })
            | Some(UpdateLine::Restarting)
            | Some(UpdateLine::Failed { .. }) => {}
            None | Some(UpdateLine::Found { .. }) | Some(UpdateLine::Updated { .. }) => {
                if self.may_offer(version) {
                    self.line = Some(UpdateLine::Found { version });
                } else if matches!(self.line, Some(UpdateLine::Found { .. })) {
                    self.line = None;
                }
            }
        }
    }

    pub fn install(&mut self) {
        if matches!(
            self.line,
            Some(UpdateLine::Downloading { .. } | UpdateLine::Waiting { .. } | UpdateLine::Restarting)
        ) {
            return;
        }
        let may_fetch = match self.line {
            None | Some(UpdateLine::Updated { .. }) => self.offered,
            Some(UpdateLine::Found { .. }) | Some(UpdateLine::Failed { .. }) => true,
            _ => false,
        };
        if !may_fetch {
            return;
        }
        let Some(control) = self.control.clone() else { return };
        let Some(release) = self.available.clone() else { return };
        let id = self.next_fetch;
        self.next_fetch += 1;
        let version = release.version;
        self.fetch = Some(Fetch { id, release: release.clone() });
        self.line = Some(UpdateLine::Downloading { version, percent: 0 });
        control.fetch(id, release);
    }

    fn progress(&mut self, fetch: FetchId, percent: u8) {
        let Some((current, version)) =
            self.fetch.as_ref().map(|fetch| (fetch.id, fetch.release.version))
        else {
            return;
        };
        if current != fetch {
            return;
        }
        if matches!(self.line, Some(UpdateLine::Downloading { version: shown, .. }) if shown == version)
        {
            self.line = Some(UpdateLine::Downloading { version, percent });
        }
    }

    fn ready(&mut self, fetch: FetchId, now: Instant) {
        let Some(current) = self.fetch.as_ref() else { return };
        if current.id != fetch {
            return;
        }
        let version = current.release.version;
        self.fetch = None;
        self.own.set_leaving(true);
        self.line = Some(UpdateLine::Waiting { version });
        self.waiting_awake = Duration::ZERO;
        self.last_tick = now;
    }

    fn failed(&mut self, fetch: FetchId, why: UpdateProblem) {
        let Some(current) = self.fetch.as_ref() else { return };
        if current.id != fetch {
            return;
        }
        let version = current.release.version;
        self.fetch = None;
        self.line = Some(UpdateLine::Failed { version, why });
        self.note_failed(version, why);
    }

    fn note_failed(&mut self, version: Version, why: UpdateProblem) {
        let is_remembered = matches!(why, UpdateProblem::SelfCheck | UpdateProblem::DidNotStart { .. });
        if is_remembered && self.failed_update != Some(version) {
            self.failed_update = Some(version);
            self.dirty = true;
        }
    }

    /// Cancels what is downloading or waiting to be installed, without opening the gate: the
    /// program is finishing up and does not let requests in again.
    pub fn finish_up(&mut self) {
        match self.line {
            Some(UpdateLine::Downloading { version, .. })
            | Some(UpdateLine::Waiting { version }) => {
                let version = self.available.as_ref().map_or(version, |release| release.version);
                self.stop_fetch();
                self.waiting_awake = Duration::ZERO;
                self.line = Some(UpdateLine::Found { version });
            }
            _ => {}
        }
    }

    pub fn cancel(&mut self) {
        match self.line {
            Some(UpdateLine::Downloading { version, .. }) => {
                let version = self.available.as_ref().map_or(version, |release| release.version);
                self.stop_fetch();
                self.own.set_leaving(false);
                self.line = Some(UpdateLine::Found { version });
            }
            Some(UpdateLine::Waiting { version }) => {
                let version = self.available.as_ref().map_or(version, |release| release.version);
                self.stop_fetch();
                self.leave_waiting();
                self.line = Some(UpdateLine::Found { version });
            }
            _ => {}
        }
    }

    fn stop_fetch(&mut self) {
        if let Some(control) = &self.control {
            control.cancel();
        }
        self.fetch = None;
    }

    fn give_up_waiting(&mut self, version: Version) {
        self.stop_fetch();
        self.leave_waiting();
        self.line = Some(UpdateLine::Failed { version, why: UpdateProblem::Busy });
    }

    /// Every way out of `Waiting` other than `Restarting`.
    fn leave_waiting(&mut self) {
        self.waiting_awake = Duration::ZERO;
        self.gate.open();
        self.own.set_leaving(false);
    }

    pub fn dismiss(&mut self) {
        match self.line {
            Some(UpdateLine::Found { version }) | Some(UpdateLine::Failed { version, .. }) => {
                self.line = None;
                if self.dismissed.is_none_or(|dismissed| version > dismissed) {
                    self.dismissed = Some(version);
                }
            }
            Some(UpdateLine::Updated { .. }) => self.line = None,
            _ => {}
        }
        if let KnownRelease::Available(version) = self.known {
            self.offer(version);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
