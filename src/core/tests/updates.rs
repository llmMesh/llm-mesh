//! The core with updates: the test is the update thread, and the update state is driven by
//! made-up instants.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::channel::mpsc::UnboundedReceiver;
use mesh_net::wire::PeerStatus;
use tempfile::TempDir;

use super::*;
use crate::core::state::{
    HasStarted, KnownRelease, NotOffered, RestartCell, UpdateLine, UpdateView,
};
use crate::core::updates::{Times, UpdateSetup, Updates};
use crate::network::life::NodeControl;
use crate::proxy::{Gate, OwnStatus};
use crate::update::release::Release;
use crate::update::replace::Place;
use crate::update::restart::After;
use crate::update::{
    CouldNotAsk, FetchId, UpdateControl, UpdateNews, UpdateProblem, UpdateSink, Version,
};

fn v(text: &str) -> Version {
    text.parse().unwrap()
}

fn release(version: Version) -> Release {
    Release { version, size: 100, sha256: [0; 32] }
}

/// An update thread that records what it is asked and does nothing by itself.
struct FakeUpdate {
    checks: Mutex<u32>,
    fetches: Mutex<Vec<(FetchId, Release)>>,
    cancels: Mutex<u32>,
    swaps: Mutex<u32>,
    swap_result: Mutex<Option<UpdateProblem>>,
    drop_olds: Mutex<u32>,
    old_gone: Mutex<bool>,
}

impl Default for FakeUpdate {
    fn default() -> Self {
        Self {
            checks: Mutex::new(0),
            fetches: Mutex::new(Vec::new()),
            cancels: Mutex::new(0),
            swaps: Mutex::new(0),
            swap_result: Mutex::new(None),
            drop_olds: Mutex::new(0),
            old_gone: Mutex::new(false),
        }
    }
}

impl FakeUpdate {
    fn checks(&self) -> u32 {
        *self.checks.lock().unwrap()
    }

    fn fetches(&self) -> Vec<(FetchId, Release)> {
        self.fetches.lock().unwrap().clone()
    }

    fn cancels(&self) -> u32 {
        *self.cancels.lock().unwrap()
    }

    fn swaps(&self) -> u32 {
        *self.swaps.lock().unwrap()
    }

    fn drop_olds(&self) -> u32 {
        *self.drop_olds.lock().unwrap()
    }

    fn fail_swap(&self, why: UpdateProblem) {
        *self.swap_result.lock().unwrap() = Some(why);
    }

    fn set_old_gone(&self, gone: bool) {
        *self.old_gone.lock().unwrap() = gone;
    }
}

impl UpdateControl for FakeUpdate {
    fn check(&self) {
        *self.checks.lock().unwrap() += 1;
    }

    fn fetch(&self, fetch: FetchId, release: Release) {
        self.fetches.lock().unwrap().push((fetch, release));
    }

    fn cancel(&self) {
        *self.cancels.lock().unwrap() += 1;
    }

    fn swap(&self) -> Result<(), UpdateProblem> {
        *self.swaps.lock().unwrap() += 1;
        match *self.swap_result.lock().unwrap() {
            Some(why) => Err(why),
            None => Ok(()),
        }
    }

    fn drop_old(&self) -> bool {
        *self.drop_olds.lock().unwrap() += 1;
        *self.old_gone.lock().unwrap()
    }

    fn place(&self) -> Place {
        Place::of("llm_mesh.exe".into())
    }
}

/// The update state on its own, with the time given to every call.
struct Desk {
    updates: Updates,
    update: Arc<FakeUpdate>,
    own: OwnStatus,
    gate: Gate,
    restart: RestartCell,
    has_started: HasStarted,
}

fn desk_at(start: Instant, configure: impl FnOnce(&mut UpdateSetup)) -> Desk {
    let update = Arc::new(FakeUpdate::default());
    let control: Arc<dyn UpdateControl> = update.clone();
    let own = OwnStatus::new(PeerStatus {
        name: "Tester".into(),
        sharing: true,
        models: Vec::new(),
        running: 0,
        waiting: 0,
    });
    let gate = Gate::default();
    let restart = RestartCell::default();
    let has_started = HasStarted::default();
    let mut setup = UpdateSetup {
        control: Some(control),
        gate: gate.clone(),
        own: own.clone(),
        restart: restart.clone(),
        has_started: has_started.clone(),
        first_run: false,
        look_for_updates: true,
        failed_update: None,
        after: None,
        restart_config_dir: None,
        times: Times::APP,
        now: start,
    };
    configure(&mut setup);
    let updates = Updates::new(setup);
    Desk { updates, update, own, gate, restart, has_started }
}

fn desk(start: Instant) -> Desk {
    desk_at(start, |_| {})
}

impl Desk {
    fn view(&self) -> UpdateView {
        self.updates.view().expect("an update view")
    }

    fn line(&self) -> Option<UpdateLine> {
        self.view().line
    }

    fn known(&self) -> KnownRelease {
        self.view().known
    }

    fn can_update(&self) -> bool {
        self.view().can_update
    }

    fn hear(&mut self, news: UpdateNews, now: Instant) {
        self.updates.hear(news, now);
    }

    fn tick(&mut self, now: Instant) -> bool {
        self.updates.tick(now)
    }

    /// A check the user asked for, whose result is `result`.
    fn result(&mut self, result: Result<Option<Release>, CouldNotAsk>, now: Instant) {
        let before = self.update.checks();
        self.updates.check();
        assert_eq!(self.update.checks(), before + 1, "a check was asked");
        self.hear(UpdateNews::Checked(result), now);
    }

    fn found(&mut self, version: Version, now: Instant) {
        self.result(Ok(Some(release(version))), now);
    }

    fn install(&mut self) -> (FetchId, Release) {
        let before = self.update.fetches().len();
        self.updates.install();
        let fetches = self.update.fetches();
        assert_eq!(fetches.len(), before + 1, "one fetch");
        fetches.last().unwrap().clone()
    }

    fn downloading(&mut self, version: Version, now: Instant) -> FetchId {
        self.found(version, now);
        let (fetch, fetched) = self.install();
        assert_eq!(fetched.version, version);
        assert_eq!(self.line(), Some(UpdateLine::Downloading { version, percent: 0 }));
        fetch
    }
}

struct Rig {
    h: CoreHandle,
    temp: TempDir,
    update: Arc<FakeUpdate>,
    node: Arc<FakeNode>,
    news: UpdateSink,
    own: OwnStatus,
    gate: Gate,
    restart: RestartCell,
    snapshots: UnboundedReceiver<Arc<Snapshot>>,
}

fn update_rig(setup: impl FnOnce(&mut CoreDeps, &Path)) -> Rig {
    let inbox = inbox();
    let news = inbox.update_sink();
    let update = Arc::new(FakeUpdate::default());
    let control: Arc<dyn UpdateControl> = update.clone();
    let node = Arc::new(FakeNode::default());
    let node_control: Arc<dyn NodeControl> = node.clone();
    let mut cells = None;
    let (h, temp, snapshots) = harness_in(inbox, |deps, path| {
        deps.update_control = Some(control);
        deps.node = node_control;
        cells = Some((deps.own.clone(), deps.gate.clone(), deps.restart.clone()));
        setup(deps, path);
    });
    let (own, gate, restart) = cells.unwrap();
    Rig { h, temp, update, node, news, own, gate, restart, snapshots }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

impl Rig {
    fn settle(&self) -> Arc<Snapshot> {
        round_trip(&self.h);
        self.h.latest()
    }

    fn view(&self) -> UpdateView {
        self.settle().update.clone().expect("an update view")
    }

    fn line(&self) -> Option<UpdateLine> {
        self.view().line
    }

    fn known(&self) -> KnownRelease {
        self.view().known
    }

    fn send(&self, command: Command) -> UpdateView {
        self.h.send(command);
        self.view()
    }

    fn heard(&self, news: UpdateNews) -> UpdateView {
        (self.news)(news);
        self.view()
    }

    /// A check the user asked for, whose result is `result`.
    fn result(&self, result: Result<Option<Release>, CouldNotAsk>) -> UpdateView {
        let before = self.update.checks();
        self.h.send(Command::CheckForUpdate);
        self.settle();
        assert_eq!(self.update.checks(), before + 1, "a check was asked");
        (self.news)(UpdateNews::Checked(result));
        self.view()
    }

    fn found(&self, version: Version) -> UpdateView {
        self.result(Ok(Some(release(version))))
    }

    fn install(&self) -> (FetchId, Release) {
        let before = self.update.fetches().len();
        self.h.send(Command::InstallUpdate);
        self.settle();
        let fetches = self.update.fetches();
        assert_eq!(fetches.len(), before + 1, "one fetch");
        fetches.last().unwrap().clone()
    }

    fn downloading(&self, version: Version) -> FetchId {
        self.found(version);
        let (fetch, fetched) = self.install();
        assert_eq!(fetched.version, version);
        assert_eq!(self.line(), Some(UpdateLine::Downloading { version, percent: 0 }));
        fetch
    }

    fn saving(&self, look_for_updates: bool) -> UpdateView {
        let settings = Settings { look_for_updates, ..self.view_settings() };
        self.h.send(Command::SaveSettings(settings));
        self.view()
    }

    fn view_settings(&self) -> Settings {
        self.settle().settings.clone()
    }
}

// What the time does, with made-up instants and the real times.

#[test]
fn the_first_check_comes_after_30_seconds_and_then_each_day() {
    let start = Instant::now();
    let mut d = desk(start);
    assert!(!d.tick(start + Duration::from_secs(29)));
    assert_eq!(d.update.checks(), 0);
    let first = start + Duration::from_secs(30);
    assert!(!d.tick(first));
    assert_eq!(d.update.checks(), 1);
    assert_eq!(d.known(), KnownRelease::Asking);
    d.hear(UpdateNews::Checked(Ok(None)), first);
    assert_eq!(d.known(), KnownRelease::UpToDate);
    let day = Duration::from_secs(24 * 60 * 60);
    assert!(!d.tick(first + day - Duration::from_secs(1)));
    assert_eq!(d.update.checks(), 1);
    assert!(!d.tick(first + day));
    assert_eq!(d.update.checks(), 2);
}

#[test]
fn a_failed_automatic_check_is_silent_and_tried_again_after_an_hour() {
    let start = Instant::now();
    let mut d = desk(start);
    let first = start + Duration::from_secs(30);
    d.tick(first);
    assert_eq!(d.known(), KnownRelease::Asking);
    d.hear(UpdateNews::Checked(Err(CouldNotAsk)), first);
    assert_eq!(d.known(), KnownRelease::NotAsked);
    assert_eq!(d.line(), None);
    let hour = Duration::from_secs(60 * 60);
    assert!(!d.tick(first + hour - Duration::from_secs(1)));
    assert_eq!(d.update.checks(), 1);
    assert!(!d.tick(first + hour));
    assert_eq!(d.update.checks(), 2);
}

#[test]
fn a_failed_automatic_check_puts_back_what_was_known() {
    let start = Instant::now();
    let mut d = desk(start);
    let first = start + Duration::from_secs(30);
    d.tick(first);
    d.hear(UpdateNews::Checked(Ok(None)), first);
    let next = first + Duration::from_secs(24 * 60 * 60);
    d.tick(next);
    assert_eq!(d.known(), KnownRelease::Asking);
    d.hear(UpdateNews::Checked(Err(CouldNotAsk)), next);
    assert_eq!(d.known(), KnownRelease::UpToDate);
    assert_eq!(d.line(), None);

    let start = Instant::now();
    let mut d = desk(start);
    let found = v("99.0.0");
    d.found(found, start);
    let next = start + Duration::from_secs(24 * 60 * 60);
    d.tick(next);
    assert_eq!(d.known(), KnownRelease::Asking);
    d.hear(UpdateNews::Checked(Err(CouldNotAsk)), next);
    assert_eq!(d.known(), KnownRelease::Available(found));
    assert_eq!(d.line(), Some(UpdateLine::Found { version: found }));
}

#[test]
fn no_check_runs_in_first_run_until_30_seconds_after_it_is_over() {
    let start = Instant::now();
    let mut d = desk_at(start, |setup| setup.first_run = true);
    let ten_hours = start + Duration::from_secs(10 * 60 * 60);
    assert!(!d.tick(ten_hours));
    assert_eq!(d.update.checks(), 0);
    d.updates.first_run_over(ten_hours);
    assert!(!d.tick(ten_hours + Duration::from_secs(29)));
    assert_eq!(d.update.checks(), 0);
    assert!(!d.tick(ten_hours + Duration::from_secs(30)));
    assert_eq!(d.update.checks(), 1);
}

#[test]
fn with_the_switch_off_automatic_checks_stop_and_check_now_still_asks() {
    let start = Instant::now();
    let mut d = desk_at(start, |setup| setup.look_for_updates = false);
    let three_days = start + Duration::from_secs(3 * 24 * 60 * 60);
    assert!(!d.tick(three_days));
    assert_eq!(d.update.checks(), 0);
    assert_eq!(d.known(), KnownRelease::NotAsked);
    let version = v("99.0.0");
    d.found(version, three_days);
    assert_eq!(d.known(), KnownRelease::Available(version));
    assert_eq!(d.line(), None);
    d.updates.set_look_for_updates(true);
    assert_eq!(d.line(), Some(UpdateLine::Found { version }));
}

#[test]
fn a_sleep_of_three_days_asks_once_and_not_again_until_a_day_later() {
    let start = Instant::now();
    let mut d = desk(start);
    let first = start + Duration::from_secs(30);
    d.tick(first);
    assert_eq!(d.update.checks(), 1);
    d.hear(UpdateNews::Checked(Ok(None)), first);
    let wake = first + Duration::from_secs(3 * 24 * 60 * 60);
    assert!(!d.tick(wake));
    assert_eq!(d.update.checks(), 2);
    assert!(!d.tick(wake + Duration::from_secs(1)));
    assert_eq!(d.update.checks(), 2, "more than one check for the days missed");
    d.hear(UpdateNews::Checked(Ok(None)), wake);
    let day = Duration::from_secs(24 * 60 * 60);
    assert!(!d.tick(wake + day - Duration::from_secs(1)));
    assert_eq!(d.update.checks(), 2);
    assert!(!d.tick(wake + day));
    assert_eq!(d.update.checks(), 3);
}

#[test]
fn thirty_minutes_awake_gives_busy_and_shares_again() {
    let start = Instant::now();
    let mut d = desk_at(start, |setup| setup.look_for_updates = false);
    let version = v("99.0.0");
    let fetch = d.downloading(version, start);
    let pass = d.gate.enter().expect("the gate is open");
    d.hear(UpdateNews::Ready { fetch }, start);
    assert_eq!(d.line(), Some(UpdateLine::Waiting { version }));
    assert!(d.own.is_leaving());
    let mut at = start;
    for _ in 0..1799 {
        at += Duration::from_secs(1);
        assert!(!d.tick(at));
    }
    assert_eq!(d.line(), Some(UpdateLine::Waiting { version }));
    at += Duration::from_secs(1);
    assert!(!d.tick(at));
    assert_eq!(d.line(), Some(UpdateLine::Failed { version, why: UpdateProblem::Busy }));
    assert_eq!(d.update.cancels(), 1);
    assert!(!d.own.is_leaving());
    assert!(d.own.is_sharing());
    assert_eq!(d.updates.failed_update(), None);
    assert!(!d.updates.take_dirty());
    drop(pass);
    assert!(d.gate.enter().is_some(), "the gate stayed closed");
}

#[test]
fn thirty_minutes_of_which_the_computer_slept_29_does_not_count_the_sleep() {
    let start = Instant::now();
    let mut d = desk_at(start, |setup| setup.look_for_updates = false);
    let version = v("99.0.0");
    let fetch = d.downloading(version, start);
    let pass = d.gate.enter().expect("the gate is open");
    d.hear(UpdateNews::Ready { fetch }, start);
    let mut at = start;
    for _ in 0..60 {
        at += Duration::from_secs(1);
        assert!(!d.tick(at));
    }
    at = start + Duration::from_secs(30 * 60);
    assert!(!d.tick(at));
    assert_eq!(d.line(), Some(UpdateLine::Waiting { version }), "the sleep counted as waiting");
    let mut more = 0;
    while d.line() == Some(UpdateLine::Waiting { version }) {
        at += Duration::from_secs(1);
        assert!(!d.tick(at));
        more += 1;
        assert!(more < 1800, "it never gave up");
    }
    assert!(more > 1700, "only {more} seconds more were counted as awake");
    assert_eq!(d.line(), Some(UpdateLine::Failed { version, why: UpdateProblem::Busy }));
    drop(pass);
}

#[test]
fn the_gate_is_tried_before_the_thirty_minutes_are_up() {
    let start = Instant::now();
    let mut d = desk_at(start, |setup| setup.look_for_updates = false);
    let version = v("99.0.0");
    let fetch = d.downloading(version, start);
    let pass = d.gate.enter().expect("the gate is open");
    d.hear(UpdateNews::Ready { fetch }, start);
    let mut at = start;
    for _ in 0..1799 {
        at += Duration::from_secs(1);
        assert!(!d.tick(at));
    }
    drop(pass);
    at += Duration::from_secs(1);
    assert!(d.tick(at), "the gate was not tried first");
    assert_eq!(d.line(), Some(UpdateLine::Waiting { version }));
    assert_eq!(d.update.cancels(), 0);
    d.updates.swap();
    assert_eq!(d.line(), Some(UpdateLine::Restarting));
    assert!(d.restart.lock().unwrap().is_some());
}

#[test]
fn the_old_program_is_tried_after_a_minute_then_each_minute_until_gone() {
    let start = Instant::now();
    let mut d = desk_at(start, |setup| setup.look_for_updates = false);
    d.has_started.set();
    assert!(!d.tick(start + Duration::from_secs(59)));
    assert_eq!(d.update.drop_olds(), 0);
    assert!(!d.tick(start + Duration::from_secs(60)));
    assert_eq!(d.update.drop_olds(), 1);
    assert!(!d.tick(start + Duration::from_secs(119)));
    assert_eq!(d.update.drop_olds(), 1);
    assert!(!d.tick(start + Duration::from_secs(120)));
    assert_eq!(d.update.drop_olds(), 2);
    d.update.set_old_gone(true);
    assert!(!d.tick(start + Duration::from_secs(180)));
    assert_eq!(d.update.drop_olds(), 3);
    assert!(!d.tick(start + Duration::from_secs(240)));
    assert_eq!(d.update.drop_olds(), 3, "tried again after it was gone");
}

#[test]
fn the_old_program_is_not_tried_before_the_new_one_has_started() {
    let start = Instant::now();
    let mut d = desk_at(start, |setup| setup.look_for_updates = false);
    assert!(!d.tick(start + Duration::from_secs(60)));
    assert!(!d.tick(start + Duration::from_secs(3600)));
    assert_eq!(d.update.drop_olds(), 0, "asked before the word was said");
    d.has_started.set();
    assert!(!d.tick(start + Duration::from_secs(3601)));
    assert_eq!(d.update.drop_olds(), 1, "not asked at the next tick after the word");
    assert!(!d.tick(start + Duration::from_secs(3660)));
    assert_eq!(d.update.drop_olds(), 1);
    assert!(!d.tick(start + Duration::from_secs(3661)));
    assert_eq!(d.update.drop_olds(), 2);
    d.update.set_old_gone(true);
    assert!(!d.tick(start + Duration::from_secs(3721)));
    assert_eq!(d.update.drop_olds(), 3);
    assert!(!d.tick(start + Duration::from_secs(3781)));
    assert_eq!(d.update.drop_olds(), 3, "tried again after it was gone");
}

#[test]
fn a_check_the_user_asks_for_while_an_automatic_one_runs_counts_as_theirs() {
    let start = Instant::now();
    let mut d = desk(start);
    let first = start + Duration::from_secs(30);
    d.tick(first);
    assert_eq!(d.update.checks(), 1);
    d.updates.check();
    assert_eq!(d.update.checks(), 1, "a second check was started");
    d.hear(UpdateNews::Checked(Err(CouldNotAsk)), first);
    assert_eq!(d.known(), KnownRelease::CouldNotAsk);
}

// The lines and what is kept.

#[test]
fn a_found_version_replaces_an_updated_line() {
    let start = Instant::now();
    let version = v("99.0.0");
    let mut d = desk_at(start, |setup| {
        setup.after = Some(After::UpdatedFrom(v("0.0.9")));
    });
    assert_eq!(d.line(), Some(UpdateLine::Updated { version: Version::running() }));
    d.found(version, start);
    assert_eq!(d.line(), Some(UpdateLine::Found { version }));
}

#[test]
fn a_suppressed_found_version_leaves_updated_and_can_still_be_installed() {
    let start = Instant::now();
    let version = v("99.0.0");
    let mut d = desk_at(start, |setup| {
        setup.after = Some(After::UpdatedFrom(v("0.0.9")));
        setup.failed_update = Some("99.0.0".into());
    });
    d.found(version, start);
    assert_eq!(d.known(), KnownRelease::Available(version));
    assert_eq!(d.line(), Some(UpdateLine::Updated { version: Version::running() }));
    let (_, fetched) = d.install();
    assert_eq!(fetched.version, version);
    assert_eq!(d.line(), Some(UpdateLine::Downloading { version, percent: 0 }));
}

#[test]
fn update_in_settings_while_the_daily_check_began_still_fetches() {
    let start = Instant::now();
    let version = v("99.0.0");

    let mut d = desk(start);
    d.found(version, start);
    d.updates.set_look_for_updates(false);
    assert_eq!(d.line(), None);
    d.updates.check();
    assert_eq!(d.known(), KnownRelease::Asking);
    let (_, fetched) = d.install();
    assert_eq!(fetched.version, version);

    let start = Instant::now();
    let mut d = desk_at(start, |setup| {
        setup.after = Some(After::UpdatedFrom(v("0.0.9")));
        setup.failed_update = Some("99.0.0".into());
    });
    d.found(version, start);
    assert_eq!(d.known(), KnownRelease::Available(version));
    assert_eq!(d.line(), Some(UpdateLine::Updated { version: Version::running() }));
    d.updates.check();
    assert_eq!(d.known(), KnownRelease::Asking);
    let (_, fetched) = d.install();
    assert_eq!(fetched.version, version);
}

#[test]
fn a_release_put_away_stays_installable_after_a_check_the_user_asked_for_fails() {
    let rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    assert!(rig.found(version).can_update);
    let view = rig.send(Command::DismissUpdate);
    assert_eq!(view.line, None);
    assert!(view.can_update, "a release put away is still offered in Settings");
    let view = rig.result(Err(CouldNotAsk));
    assert_eq!(view.known, KnownRelease::CouldNotAsk);
    assert!(view.can_update, "the failed check took Update away");
    let (_, fetched) = rig.install();
    assert_eq!(fetched.version, version);
    assert_eq!(rig.line(), Some(UpdateLine::Downloading { version, percent: 0 }));
}

#[test]
fn after_a_check_finds_nothing_no_line_cannot_be_updated() {
    let rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    rig.found(version);
    rig.send(Command::DismissUpdate);
    let view = rig.result(Ok(None));
    assert_eq!(view.line, None);
    assert_eq!(view.known, KnownRelease::UpToDate);
    assert!(!view.can_update);
    let before = rig.update.fetches().len();
    rig.h.send(Command::InstallUpdate);
    rig.settle();
    assert_eq!(rig.update.fetches().len(), before, "installing fetched with nothing on offer");
}

#[test]
fn while_a_check_runs_can_update_stays_as_it_was() {
    let rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    assert!(rig.found(version).can_update);
    let view = rig.send(Command::CheckForUpdate);
    assert_eq!(view.known, KnownRelease::Asking);
    assert!(view.can_update, "a check took Update away while it ran");
    let view = rig.heard(UpdateNews::Checked(Ok(None)));
    assert!(!view.can_update);
    let view = rig.send(Command::CheckForUpdate);
    assert_eq!(view.known, KnownRelease::Asking);
    assert!(!view.can_update, "a check offered Update while it ran");
}

#[test]
fn no_update_is_offered_in_downloading_waiting_or_restarting() {
    let start = Instant::now();
    let version = v("99.0.0");
    let mut d = desk(start);
    let fetch = d.downloading(version, start);
    assert!(!d.can_update(), "downloading");
    d.hear(UpdateNews::Ready { fetch }, start);
    assert!(!d.can_update(), "waiting");
    d.updates.swap();
    assert_eq!(d.line(), Some(UpdateLine::Restarting));
    assert!(!d.can_update(), "restarting");
}

#[test]
fn ok_none_in_found_keeps_the_release() {
    let start = Instant::now();
    let version = v("99.0.0");
    let mut d = desk(start);
    d.found(version, start);
    d.result(Ok(None), start + Duration::from_secs(1));
    assert_eq!(d.known(), KnownRelease::UpToDate);
    assert_eq!(d.line(), None);
    assert_eq!(d.updates.available_version(), Some(version));
}

#[test]
fn ok_none_in_updated_keeps_the_line_and_the_release() {
    let start = Instant::now();
    let version = v("99.0.0");
    let mut d = desk_at(start, |setup| {
        setup.after = Some(After::UpdatedFrom(v("0.0.9")));
        setup.look_for_updates = false;
    });
    d.found(version, start);
    assert_eq!(d.line(), Some(UpdateLine::Updated { version: Version::running() }));
    assert_eq!(d.known(), KnownRelease::Available(version));
    d.result(Ok(None), start + Duration::from_secs(1));
    assert_eq!(d.known(), KnownRelease::UpToDate);
    assert_eq!(d.line(), Some(UpdateLine::Updated { version: Version::running() }));
    assert_eq!(d.updates.available_version(), Some(version));
}

#[test]
fn ok_none_in_downloading_keeps_the_release_for_try_again() {
    let start = Instant::now();
    let version = v("99.0.0");
    let mut d = desk(start);
    let fetch = d.downloading(version, start);
    d.result(Ok(None), start + Duration::from_secs(1));
    assert_eq!(d.line(), Some(UpdateLine::Downloading { version, percent: 0 }));
    d.hear(UpdateNews::Failed { fetch, why: UpdateProblem::BadDownload }, start + Duration::from_secs(1));
    assert_eq!(
        d.line(),
        Some(UpdateLine::Failed { version, why: UpdateProblem::BadDownload })
    );
    assert_eq!(d.updates.available_version(), Some(version));
    let (_, fetched) = d.install();
    assert_eq!(fetched.version, version);
}

#[test]
fn ok_none_in_waiting_keeps_the_release_for_cancel_and_update() {
    let start = Instant::now();
    let version = v("99.0.0");
    let mut d = desk(start);
    let fetch = d.downloading(version, start);
    d.hear(UpdateNews::Ready { fetch }, start);
    d.result(Ok(None), start + Duration::from_secs(1));
    assert_eq!(d.line(), Some(UpdateLine::Waiting { version }));
    assert_eq!(d.updates.available_version(), Some(version));
    d.updates.cancel();
    assert_eq!(d.line(), Some(UpdateLine::Found { version }));
    let (_, fetched) = d.install();
    assert_eq!(fetched.version, version);
}

#[test]
fn ok_none_in_failed_keeps_the_release_for_try_again() {
    let start = Instant::now();
    let version = v("99.0.0");
    let mut d = desk(start);
    let fetch = d.downloading(version, start);
    d.hear(UpdateNews::Failed { fetch, why: UpdateProblem::BadDownload }, start);
    d.result(Ok(None), start + Duration::from_secs(1));
    assert_eq!(d.known(), KnownRelease::UpToDate);
    assert_eq!(d.line(), Some(UpdateLine::Failed { version, why: UpdateProblem::BadDownload }));
    assert_eq!(d.updates.available_version(), Some(version));
    let (_, fetched) = d.install();
    assert_eq!(fetched.version, version);
}

#[test]
fn a_cancel_goes_back_to_the_version_of_available_whatever_known_says() {
    let start = Instant::now();
    let old = v("99.0.0");
    let newer = v("99.0.1");
    let mut d = desk(start);
    d.downloading(old, start);
    d.result(Ok(Some(release(newer))), start + Duration::from_secs(1));
    assert_eq!(d.known(), KnownRelease::Available(newer));
    assert_eq!(d.updates.available_version(), Some(newer));
    d.updates.cancel();
    assert_eq!(d.line(), Some(UpdateLine::Found { version: newer }));
    let (_, fetched) = d.install();
    assert_eq!(fetched.version, newer);
}

#[test]
fn no_connection_and_busy_are_not_written_to_failed_update() {
    let start = Instant::now();
    let version = v("99.0.0");
    for why in [
        UpdateProblem::NoConnection,
        UpdateProblem::BadDownload,
        UpdateProblem::FolderNotWritable,
        UpdateProblem::DiskFull,
        UpdateProblem::OldInTheWay,
        UpdateProblem::ReplaceRefused,
    ] {
        let mut d = desk(start);
        let fetch = d.downloading(version, start);
        d.hear(UpdateNews::Failed { fetch, why }, start);
        assert_eq!(d.line(), Some(UpdateLine::Failed { version, why }));
        assert_eq!(d.updates.failed_update(), None);
        assert!(!d.updates.take_dirty(), "{why:?} wrote failed_update");
    }
}

// The core, with the update thread that the test plays.

#[test]
fn the_tick_through_the_core_asks_for_a_check() {
    let rig = update_rig(|deps, _| {
        deps.update_times = Times { first_check: Duration::from_millis(20), ..Times::APP };
    });
    wait_for("the check the tick asked for", || rig.update.checks() == 1);
}

#[test]
fn check_now_that_fails_says_could_not_ask() {
    let rig = update_rig(|_, _| {});
    let view = rig.result(Err(CouldNotAsk));
    assert_eq!(view.known, KnownRelease::CouldNotAsk);
    assert_eq!(view.line, None);
}

#[test]
fn check_now_with_the_switch_off_asks_and_does_not_show_a_line() {
    let rig = update_rig(|deps, _| {
        deps.config.as_mut().unwrap().look_for_updates = false;
    });
    let version = v("99.0.0");
    let view = rig.result(Ok(Some(release(version))));
    assert_eq!(view.known, KnownRelease::Available(version));
    assert_eq!(view.line, None);
}

#[test]
fn an_update_goes_through_every_line_to_restarting() {
    let mut rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    let fetch = rig.downloading(version);
    assert_eq!(rig.view().running, Version::running());
    assert_eq!(rig.known(), KnownRelease::Available(version));
    let view = rig.heard(UpdateNews::Progress { fetch, percent: 42 });
    assert_eq!(view.line, Some(UpdateLine::Downloading { version, percent: 42 }));
    (rig.news)(UpdateNews::Ready { fetch });
    wait(&rig.h, "restarting", |s| {
        s.update.as_ref().and_then(|update| update.line) == Some(UpdateLine::Restarting)
    });
    assert_eq!(rig.update.swaps(), 1);
    assert!(rig.own.is_leaving(), "not leaving while restarting");
    assert!(rig.gate.enter().is_none(), "the gate is open while restarting");
    {
        let cell = rig.restart.lock().unwrap();
        let restart = cell.as_ref().expect("a restart");
        assert_eq!((restart.from, restart.to), (Version::running(), version));
        assert!(!restart.ended_well, "ended_well starts false");
    }
    // Nothing any more once it is restarting.
    let view = rig.send(Command::CancelUpdate);
    assert_eq!(view.line, Some(UpdateLine::Restarting));
    rig.send(Command::InstallUpdate);
    rig.send(Command::DismissUpdate);
    assert_eq!(rig.line(), Some(UpdateLine::Restarting));
    assert_eq!(rig.update.cancels(), 0);
    assert_eq!(rig.update.fetches().len(), 1);
    let mut waiting_seen = false;
    let mut restarting_seen = false;
    while let Ok(snapshot) = rig.snapshots.try_recv() {
        match snapshot.update.as_ref().and_then(|update| update.line) {
            Some(UpdateLine::Waiting { .. }) if !restarting_seen => waiting_seen = true,
            Some(UpdateLine::Restarting) => restarting_seen = true,
            _ => {}
        }
    }
    assert!(waiting_seen && restarting_seen, "Waiting was not published before Restarting");
}

#[test]
fn a_swap_that_fails_opens_the_gate_shares_again_and_cancels_the_new_program() {
    let rig = update_rig(|_, _| {});
    rig.update.fail_swap(UpdateProblem::ReplaceRefused);
    let version = v("99.0.0");
    let fetch = rig.downloading(version);
    (rig.news)(UpdateNews::Ready { fetch });
    wait(&rig.h, "the failed swap", |s| {
        matches!(
            s.update.as_ref().and_then(|update| update.line),
            Some(UpdateLine::Failed { version: shown, why: UpdateProblem::ReplaceRefused })
                if shown == version
        )
    });
    assert_eq!(rig.update.swaps(), 1);
    assert_eq!(rig.update.cancels(), 1, "the new program was not cancelled");
    assert!(rig.restart.lock().unwrap().is_none());
    assert!(!rig.own.is_leaving());
    assert!(rig.own.is_sharing(), "not sharing again");
    assert!(rig.gate.enter().is_some(), "the gate stayed closed");
}

#[test]
fn cancel_while_downloading_goes_back_to_found() {
    let rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    rig.downloading(version);
    let view = rig.send(Command::CancelUpdate);
    assert_eq!(view.line, Some(UpdateLine::Found { version }));
    assert_eq!(view.known, KnownRelease::Available(version));
    assert_eq!(rig.update.cancels(), 1);
    assert!(!rig.own.is_leaving());
}

#[test]
fn finishing_up_cancels_a_waiting_update_and_does_not_open_the_gate_again() {
    let rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    let fetch = rig.downloading(version);
    let pass = rig.gate.enter().expect("the gate is open");
    (rig.news)(UpdateNews::Ready { fetch });
    wait(&rig.h, "waiting", |s| {
        s.update.as_ref().and_then(|update| update.line) == Some(UpdateLine::Waiting { version })
    });
    assert!(rig.own.is_leaving());
    rig.h.send(Command::FinishUp);
    let now = rig.settle();
    assert_eq!(rig.update.cancels(), 1);
    assert_eq!(now.update.as_ref().and_then(|update| update.line), Some(UpdateLine::Found { version }));
    assert!(rig.own.is_leaving());
    assert!(rig.gate.enter().is_none());
    drop(pass);
    assert!(rig.gate.enter().is_none(), "finishing up opened the gate");
    (rig.news)(UpdateNews::Ready { fetch });
    let now = rig.settle();
    assert_eq!(now.update.as_ref().and_then(|update| update.line), Some(UpdateLine::Found { version }));
    assert!(rig.gate.enter().is_none());
}

#[test]
fn cancel_while_waiting_opens_the_gate_and_goes_back_to_found() {
    let rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    let fetch = rig.downloading(version);
    let pass = rig.gate.enter().expect("the gate is open");
    (rig.news)(UpdateNews::Ready { fetch });
    wait(&rig.h, "waiting", |s| {
        s.update.as_ref().and_then(|update| update.line) == Some(UpdateLine::Waiting { version })
    });
    assert!(rig.own.is_leaving());
    let view = rig.send(Command::CancelUpdate);
    assert_eq!(view.line, Some(UpdateLine::Found { version }));
    assert_eq!(rig.update.cancels(), 1);
    assert!(!rig.own.is_leaving());
    drop(pass);
    assert!(rig.gate.enter().is_some(), "the gate stayed closed");
    // What the cancelled fetch says after that counts for nothing.
    let view = rig.heard(UpdateNews::Ready { fetch });
    assert_eq!(view.line, Some(UpdateLine::Found { version }));
    let view = rig.heard(UpdateNews::Failed { fetch, why: UpdateProblem::SelfCheck });
    assert_eq!(view.line, Some(UpdateLine::Found { version }));
}

#[test]
fn news_of_a_cancelled_or_older_fetch_counts_for_nothing() {
    let rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    let first = rig.downloading(version);
    let view = rig.send(Command::CancelUpdate);
    assert_eq!(view.line, Some(UpdateLine::Found { version }));
    for news in [
        UpdateNews::Progress { fetch: first, percent: 80 },
        UpdateNews::Ready { fetch: first },
        UpdateNews::Failed { fetch: first, why: UpdateProblem::SelfCheck },
    ] {
        let view = rig.heard(news);
        assert_eq!(view.line, Some(UpdateLine::Found { version }));
        assert_eq!(view.known, KnownRelease::Available(version));
    }
    let (second, _) = rig.install();
    assert_ne!(second, first);
    let view = rig.heard(UpdateNews::Progress { fetch: first, percent: 90 });
    assert_eq!(view.line, Some(UpdateLine::Downloading { version, percent: 0 }));
    let view = rig.heard(UpdateNews::Ready { fetch: first });
    assert_eq!(view.line, Some(UpdateLine::Downloading { version, percent: 0 }));
    assert!(!rig.own.is_leaving());
}

#[test]
fn pressing_update_twice_fetches_once() {
    let rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    rig.found(version);
    rig.h.send(Command::InstallUpdate);
    rig.h.send(Command::InstallUpdate);
    let view = rig.view();
    assert_eq!(rig.update.fetches().len(), 1);
    assert_eq!(view.line, Some(UpdateLine::Downloading { version, percent: 0 }));
}

#[test]
fn saving_settings_during_a_download_changes_neither_it_nor_sharing() {
    let rig = update_rig(|deps, _| {
        deps.config.as_mut().unwrap().sharing = false;
    });
    let version = v("99.0.0");
    let fetch = rig.downloading(version);
    rig.heard(UpdateNews::Progress { fetch, percent: 25 });
    let before = rig.settle();
    let settings = Settings { display_name: "Bea".into(), ..before.settings.clone() };
    rig.h.send(Command::SaveSettings(settings));
    let now = rig.settle();
    assert_eq!(now.settings.display_name, "Bea");
    assert_eq!(
        now.update.as_ref().unwrap().line,
        Some(UpdateLine::Downloading { version, percent: 25 })
    );
    assert_eq!(now.update.as_ref().unwrap().known, KnownRelease::Available(version));
    assert_eq!(rig.update.fetches().len(), 1);
    let saved = saved_config(&rig.temp);
    assert!(!saved.sharing, "saving the settings changed the sharing switch");
    assert!(!now.network.sharing);
}

#[test]
fn saving_settings_during_waiting_keeps_it_waiting_and_sharing() {
    let rig = update_rig(|deps, _| {
        deps.config.as_mut().unwrap().sharing = false;
    });
    let version = v("99.0.0");
    let fetch = rig.downloading(version);
    let pass = rig.gate.enter().expect("the gate is open");
    (rig.news)(UpdateNews::Ready { fetch });
    wait(&rig.h, "waiting", |s| {
        s.update.as_ref().and_then(|update| update.line) == Some(UpdateLine::Waiting { version })
    });
    assert!(rig.own.is_leaving());
    let before = rig.settle();
    let settings = Settings { display_name: "Bea".into(), ..before.settings.clone() };
    rig.h.send(Command::SaveSettings(settings));
    let now = rig.settle();
    assert_eq!(
        now.update.as_ref().unwrap().line,
        Some(UpdateLine::Waiting { version }),
        "saving the settings changed the line"
    );
    assert!(rig.own.is_leaving(), "saving the settings stopped leaving");
    let saved = saved_config(&rig.temp);
    assert!(!saved.sharing, "saving the settings changed the sharing switch");
    assert!(!now.network.sharing);
    drop(pass);
}

#[test]
fn turning_the_switch_off_takes_found_away_and_leaves_a_download() {
    let rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    assert_eq!(rig.found(version).line, Some(UpdateLine::Found { version }));
    let view = rig.saving(false);
    assert_eq!(view.line, None);
    assert_eq!(view.known, KnownRelease::Available(version));
    assert!(!saved_config(&rig.temp).look_for_updates);
    let view = rig.saving(true);
    assert_eq!(view.line, Some(UpdateLine::Found { version }), "switch on did not bring it back");
    let view = rig.saving(false);
    assert_eq!(view.line, None);

    // With no line, an available release can still be installed.
    let (fetch, _) = rig.install();
    assert_eq!(rig.line(), Some(UpdateLine::Downloading { version, percent: 0 }));
    let view = rig.heard(UpdateNews::Progress { fetch, percent: 40 });
    assert_eq!(view.line, Some(UpdateLine::Downloading { version, percent: 40 }));
}

#[test]
fn turning_the_switch_off_leaves_a_download_and_cancel_goes_back_to_found() {
    let rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    let fetch = rig.downloading(version);
    rig.heard(UpdateNews::Progress { fetch, percent: 40 });
    let view = rig.saving(false);
    assert_eq!(view.line, Some(UpdateLine::Downloading { version, percent: 40 }));
    assert!(!saved_config(&rig.temp).look_for_updates);
    let view = rig.send(Command::CancelUpdate);
    assert_eq!(view.line, Some(UpdateLine::Found { version }), "cancel with the switch off");
    assert_eq!(view.known, KnownRelease::Available(version));
}

#[test]
fn a_dismissed_version_is_not_shown_again_but_a_newer_one_is() {
    let rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    assert_eq!(rig.found(version).line, Some(UpdateLine::Found { version }));
    let view = rig.send(Command::DismissUpdate);
    assert_eq!(view.line, None);
    assert_eq!(view.known, KnownRelease::Available(version));
    let view = rig.result(Ok(Some(release(version))));
    assert_eq!(view.line, None);
    assert_eq!(view.known, KnownRelease::Available(version));
    let newer = v("99.0.1");
    let view = rig.result(Ok(Some(release(newer))));
    assert_eq!(view.line, Some(UpdateLine::Found { version: newer }));
}

#[test]
fn a_dismissed_failed_line_shows_a_newer_known_version() {
    let rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    let fetch = rig.downloading(version);
    let view = rig.heard(UpdateNews::Failed { fetch, why: UpdateProblem::BadDownload });
    assert_eq!(
        view.line,
        Some(UpdateLine::Failed { version, why: UpdateProblem::BadDownload })
    );
    let newer = v("99.0.1");
    let view = rig.result(Ok(Some(release(newer))));
    assert_eq!(view.known, KnownRelease::Available(newer));
    assert_eq!(
        view.line,
        Some(UpdateLine::Failed { version, why: UpdateProblem::BadDownload })
    );
    let view = rig.send(Command::DismissUpdate);
    assert_eq!(view.line, Some(UpdateLine::Found { version: newer }));
}

#[test]
fn a_failed_self_check_is_remembered_in_failed_update() {
    let rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    let fetch = rig.downloading(version);
    let view = rig.heard(UpdateNews::Failed { fetch, why: UpdateProblem::SelfCheck });
    assert_eq!(view.line, Some(UpdateLine::Failed { version, why: UpdateProblem::SelfCheck }));
    assert_eq!(view.known, KnownRelease::Available(version));
    assert_eq!(saved_config(&rig.temp).failed_update.as_deref(), Some("99.0.0"));
}

#[test]
fn failed_update_keeps_that_version_out_of_the_line_and_is_cleared_when_it_runs() {
    let version = v("99.0.0");
    let rig = update_rig(|deps, _| {
        deps.config.as_mut().unwrap().failed_update = Some("99.0.0".into());
    });
    let view = rig.result(Ok(Some(release(version))));
    assert_eq!(view.known, KnownRelease::Available(version));
    assert_eq!(view.line, None);
    let (_, fetched) = rig.install();
    assert_eq!(fetched.version, version, "a remembered failed version could not be installed");

    let newer = v("99.0.1");
    let rig = update_rig(|deps, _| {
        deps.config.as_mut().unwrap().failed_update = Some("99.0.0".into());
    });
    let view = rig.result(Ok(Some(release(version))));
    assert_eq!(view.line, None);
    let view = rig.result(Ok(Some(release(newer))));
    assert_eq!(view.line, Some(UpdateLine::Found { version: newer }));

    let old = update_rig(|deps, _| {
        deps.config.as_mut().unwrap().failed_update = Some("0.0.9".into());
    });
    old.settle();
    assert_eq!(saved_config(&old.temp).failed_update, None);
}

#[test]
fn a_failed_version_is_known_but_not_offered_again() {
    let version = v("99.0.0");
    let rig = update_rig(|deps, _| {
        deps.config.as_mut().unwrap().failed_update = Some("99.0.0".into());
    });
    let view = rig.result(Ok(Some(release(version))));
    assert_eq!(view.known, KnownRelease::Available(version));
    assert_eq!(view.line, None);
    assert_eq!(view.not_offered, Some(NotOffered::FailedHere));
}

#[test]
fn switching_updates_off_after_found_says_so_in_the_view() {
    let rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    let view = rig.found(version);
    assert_eq!(view.line, Some(UpdateLine::Found { version }));
    assert_eq!(view.not_offered, None);
    let view = rig.saving(false);
    assert_eq!(view.known, KnownRelease::Available(version));
    assert_eq!(view.line, None);
    assert_eq!(view.not_offered, Some(NotOffered::UpdatesOff));
    let view = rig.saving(true);
    assert_eq!(view.line, Some(UpdateLine::Found { version }));
    assert_eq!(view.not_offered, None);
}

#[test]
fn a_check_does_not_take_a_failed_line_away() {
    let rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    let fetch = rig.downloading(version);
    let view = rig.heard(UpdateNews::Failed { fetch, why: UpdateProblem::BadDownload });
    assert_eq!(
        view.line,
        Some(UpdateLine::Failed { version, why: UpdateProblem::BadDownload })
    );
    let newer = v("99.0.1");
    let view = rig.result(Ok(Some(release(newer))));
    assert_eq!(view.known, KnownRelease::Available(newer));
    assert_eq!(
        view.line,
        Some(UpdateLine::Failed { version, why: UpdateProblem::BadDownload }),
        "the check took the failed line away"
    );
    let before = rig.update.fetches().len();
    rig.h.send(Command::InstallUpdate);
    rig.settle();
    let fetches = rig.update.fetches();
    assert_eq!(fetches.len(), before + 1);
    let (id, fetched) = fetches.last().unwrap().clone();
    assert_ne!(id, fetch);
    assert_eq!(fetched.version, newer);
    assert_eq!(rig.line(), Some(UpdateLine::Downloading { version: newer, percent: 0 }));
}

#[test]
fn a_check_that_finds_a_newer_one_while_downloading_changes_only_what_is_known() {
    let rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    let fetch = rig.downloading(version);
    rig.heard(UpdateNews::Progress { fetch, percent: 30 });
    let newer = v("99.0.1");
    let view = rig.result(Ok(Some(release(newer))));
    assert_eq!(view.known, KnownRelease::Available(newer));
    assert_eq!(view.line, Some(UpdateLine::Downloading { version, percent: 30 }));
    let view = rig.send(Command::CancelUpdate);
    assert_eq!(view.line, Some(UpdateLine::Found { version: newer }));
    assert_eq!(view.known, KnownRelease::Available(newer));
}

#[test]
fn after_an_update_that_started_the_line_says_updated() {
    let rig = update_rig(|deps, _| {
        deps.after = Some(After::UpdatedFrom(v("0.0.9")));
    });
    let view = rig.view();
    assert_eq!(view.line, Some(UpdateLine::Updated { version: Version::running() }));
    assert_eq!(view.known, KnownRelease::NotAsked);
    let view = rig.send(Command::DismissUpdate);
    assert_eq!(view.line, None);
}

#[test]
fn after_the_new_one_did_not_start_the_line_says_so_and_failed_update_is_saved() {
    let version = v("99.0.0");
    let rig = update_rig(|deps, _| {
        deps.after = Some(After::UpdateFailed(version));
    });
    let view = rig.view();
    assert_eq!(
        view.line,
        Some(UpdateLine::Failed {
            version,
            why: UpdateProblem::DidNotStart { back_to: Version::running() },
        })
    );
    assert_eq!(saved_config(&rig.temp).failed_update.as_deref(), Some("99.0.0"));
    rig.send(Command::DismissUpdate);
    let view = rig.result(Ok(Some(release(version))));
    assert_eq!(view.line, None);
    let newer = v("99.0.1");
    let view = rig.result(Ok(Some(release(newer))));
    assert_eq!(view.line, Some(UpdateLine::Found { version: newer }));
}

#[test]
fn did_not_start_in_first_run_is_written_when_first_run_ends() {
    let version = v("99.0.0");
    let rig = update_rig(|deps, _| {
        deps.config = None;
        deps.after = Some(After::UpdateFailed(version));
    });
    assert!(rig.h.latest().first_run);
    assert!(!config_path(&rig.temp).exists(), "the config was written during first run");
    let line = rig.h.latest().update.as_ref().and_then(|update| update.line);
    assert_eq!(
        line,
        Some(UpdateLine::Failed {
            version,
            why: UpdateProblem::DidNotStart { back_to: Version::running() },
        })
    );
    rig.h.send(Command::CompleteFirstRun { display_name: "Ada".into() });
    wait(&rig.h, "first run over", |s| !s.first_run);
    assert_eq!(saved_config(&rig.temp).failed_update.as_deref(), Some("99.0.0"));
}

#[test]
fn without_an_update_thread_the_snapshot_has_no_update() {
    let (h, _temp) = harness(|_, _| {});
    assert_eq!(h.latest().update, None);
}

#[test]
fn quitting_cancels_a_download_and_sets_ended_well_after_a_swap() {
    let rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    rig.downloading(version);
    rig.h.shutdown();
    assert_eq!(rig.update.cancels(), 1);
    assert!(rig.restart.lock().unwrap().is_none());

    for ended_well in [false, true] {
        let rig = update_rig(|_, _| {});
        *rig.node.ends_well.lock().unwrap() = ended_well;
        let version = v("99.0.0");
        let fetch = rig.downloading(version);
        (rig.news)(UpdateNews::Ready { fetch });
        wait(&rig.h, "restarting", |s| {
            s.update.as_ref().and_then(|update| update.line) == Some(UpdateLine::Restarting)
        });
        rig.h.shutdown();
        let cell = rig.restart.lock().unwrap();
        let restart = cell.as_ref().expect("a restart");
        assert_eq!(restart.ended_well, ended_well);
        assert_eq!((restart.from, restart.to), (Version::running(), version));
        assert_eq!(rig.update.cancels(), 0, "a replaced program is not cancelled");
    }
}

#[test]
fn quitting_cancels_the_update_before_the_node_stops() {
    let rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    rig.downloading(version);
    let node = rig.node.clone();
    let update = rig.update.clone();
    let closed = node.stop_gate.lock().unwrap();
    let (done, returned) = std::sync::mpsc::channel();
    let h = rig.h;
    let handle = std::thread::spawn(move || {
        h.shutdown();
        let _ = done.send(());
    });
    let deadline = Instant::now() + PATIENCE;
    while node.asked().last() != Some(&Asked::Stop) {
        assert!(Instant::now() < deadline, "the node was not stopped");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(update.cancels(), 1, "the update was not cancelled before the node");
    drop(closed);
    returned.recv_timeout(PATIENCE).expect("it returns");
    handle.join().unwrap();
}

#[test]
fn quitting_a_replaced_program_does_not_cancel_before_the_node_stops() {
    let rig = update_rig(|_, _| {});
    let version = v("99.0.0");
    let fetch = rig.downloading(version);
    (rig.news)(UpdateNews::Ready { fetch });
    wait(&rig.h, "restarting", |s| {
        s.update.as_ref().and_then(|update| update.line) == Some(UpdateLine::Restarting)
    });
    let node = rig.node.clone();
    let update = rig.update.clone();
    let restart = rig.restart.clone();
    let closed = node.stop_gate.lock().unwrap();
    let (done, returned) = std::sync::mpsc::channel();
    let h = rig.h;
    let handle = std::thread::spawn(move || {
        h.shutdown();
        let _ = done.send(());
    });
    let deadline = Instant::now() + PATIENCE;
    while node.asked().last() != Some(&Asked::Stop) {
        assert!(Instant::now() < deadline, "the node was not stopped");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(update.cancels(), 0, "a replaced program was cancelled");
    assert!(!restart.lock().unwrap().as_ref().unwrap().ended_well, "ended_well came before the node");
    drop(closed);
    returned.recv_timeout(PATIENCE).expect("it returns");
    handle.join().unwrap();
    assert!(restart.lock().unwrap().as_ref().unwrap().ended_well);
}
