//! What the endpoint is doing and its last requests, from the events of the proxy. Kept in
//! memory only.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use mesh_net::PeerId;

use super::state::{
    Activity, AskedBy, MachineName, RequestRow, RequestState, ServedBy, TimeOfDay,
};
use crate::engines::EngineId;
use crate::proxy::{
    Asker, Event, EventKind, Figures, Outcome, RequestId, Server, compared, shortened,
};

/// How many requests are kept.
const MAX_ROWS: usize = 200;

/// A request that waits, or that is being answered.
struct Live {
    arrived: Instant,
    with: With,
    /// The members that a stream was opened to, in that order, each once. They can have read it.
    reached: Vec<Known>,
    started: bool,
}

/// Who a request is with.
enum With {
    /// An engine of this machine.
    Engine(EngineId),
    Member(Known),
}

impl With {
    fn member(&self) -> Option<&Known> {
        match self {
            Self::Engine(_) => None,
            Self::Member(known) => Some(known),
        }
    }

    fn engine(&self) -> Option<EngineId> {
        match self {
            Self::Engine(engine) => Some(*engine),
            Self::Member(_) => None,
        }
    }
}

/// A member that a request came to, and what it was called then. Two can have one name.
#[derive(Clone)]
struct Known {
    peer: PeerId,
    name: MachineName,
}

impl Live {
    /// The members that can have read it, without `served_by`.
    fn sent_to(&self, served_by: Option<&Known>) -> Vec<MachineName> {
        let served_by = served_by.map(|known| known.peer);
        let others = self.reached.iter().filter(|known| Some(known.peer) != served_by);
        others.map(|known| known.name.clone()).collect()
    }
}

struct Kept {
    row: RequestRow,
    /// How long the engine produced its tokens, when the figures are its own.
    generation: Option<Duration>,
}

#[derive(Default)]
pub struct Requests {
    /// The oldest first.
    rows: VecDeque<Kept>,
    /// Every request that has arrived and not ended, with a row or without. What the counters
    /// count.
    live: HashMap<RequestId, Live>,
    /// The speed of each model that has answered here, by its name as names are compared.
    averages: HashMap<String, f32>,
    /// What the snapshots get; kept up to date by `apply`.
    activity: Activity,
}

impl Requests {
    /// Cheap: the rows are shared.
    pub fn activity(&self) -> Activity {
        self.activity.clone()
    }

    /// How many requests are with an engine of this machine, and how many wait for it.
    pub fn at(&self, engine: EngineId) -> (u32, u32) {
        let there = self.live.values().filter(|live| live.with.engine() == Some(engine));
        there.fold((0, 0), |(running, waiting), live| match live.started {
            true => (running + 1, waiting),
            false => (running, waiting + 1),
        })
    }

    /// The speed of a model, whichever engines of this machine have answered with it.
    pub fn average_of(&self, model: &str) -> Option<f32> {
        self.averages.get(&key_of(model)).copied()
    }

    /// Takes in an event. `now` is asked only for a request that arrives. `name_of`, for what a
    /// member is called, is asked when a request comes from it or to it: the row keeps that.
    /// An event that does not fit a request under way is ignored: once a request has ended, nothing
    /// changes it.
    pub fn apply(
        &mut self,
        event: Event,
        now: impl FnOnce() -> TimeOfDay,
        name_of: impl Fn(PeerId) -> MachineName,
    ) {
        let asked_by = |asker| match asker {
            Asker::You => AskedBy::You,
            Asker::Member(peer) => AskedBy::Machine(name_of(peer)),
        };
        let Event { id, at, kind } = event;
        match kind {
            EventKind::Queued { model, asker, server } => {
                let with = match server {
                    Server::Here(engine) => With::Engine(engine),
                    Server::Member(peer) => With::Member(Known { peer, name: name_of(peer) }),
                };
                let (state, served_by) = waiting(&with);
                let live = Live { arrived: at, with, reached: Vec::new(), started: false };
                self.live.insert(id, live);
                let row = new_row(id, now(), Some(model), asked_by(asker), state);
                self.add(RequestRow { served_by: Some(served_by), ..row });
            }
            EventKind::Refused { model, status, asker } => {
                let state = RequestState::Refused { status };
                let row = new_row(id, now(), model, asked_by(asker), state);
                self.add(RequestRow { duration: Some(Duration::ZERO), ..row });
            }
            EventKind::Reached => {
                // The row does not change: it names that one already.
                if let Some(live) = self.live.get_mut(&id).filter(|live| !live.started)
                    && let With::Member(with) = &live.with
                    && live.reached.iter().all(|known| known.peer != with.peer)
                {
                    live.reached.push(with.clone());
                }
            }
            EventKind::Moved { server } => {
                if let Some(live) = self.live.get_mut(&id).filter(|live| !live.started) {
                    live.with = match server {
                        Server::Here(engine) => With::Engine(engine),
                        Server::Member(peer) => {
                            // One that it comes back to keeps the name it had.
                            let before = live.reached.iter().find(|known| known.peer == peer);
                            let new = || Known { peer, name: name_of(peer) };
                            With::Member(before.cloned().unwrap_or_else(new))
                        }
                    };
                    let (state, served_by) = waiting(&live.with);
                    let also_sent_to = live.sent_to(live.with.member());
                    self.change(id, |kept| {
                        kept.row.state = state;
                        kept.row.served_by = Some(served_by);
                        kept.row.also_sent_to = also_sent_to;
                    });
                }
            }
            EventKind::Started => {
                if let Some(live) = self.live.get_mut(&id) {
                    live.started = true;
                    self.change(id, |kept| kept.row.state = RequestState::Generating);
                }
            }
            EventKind::Progress { tokens } => {
                if self.live.get(&id).is_some_and(|live| live.started) {
                    self.change(id, |kept| kept.row.tokens = Some(tokens));
                }
            }
            EventKind::Ended { outcome, figures } => {
                if let Some(live) = self.live.remove(&id) {
                    let duration = at.saturating_duration_since(live.arrived);
                    self.change(id, |kept| {
                        kept.end(outcome, figures, duration);
                        if !live.started || matches!(outcome, Outcome::Refused { .. }) {
                            kept.row.served_by = None;
                            kept.row.also_sent_to = live.sent_to(None);
                        }
                    });
                }
            }
        }
        let count_here = |started| {
            let here = self.live.values().filter(|live| live.with.engine().is_some());
            here.filter(|live| live.started == started).count() as u32
        };
        self.activity.engine_running = count_here(true);
        self.activity.engine_waiting = count_here(false);
        self.activity.queued = self.activity.engine_waiting;
        self.activity.in_flight = self.live.len() as u32 - self.activity.queued;
    }

    fn add(&mut self, row: RequestRow) {
        self.rows.push_back(Kept { row, generation: None });
        if self.rows.len() > MAX_ROWS {
            let ended = self.rows.iter().position(|kept| !self.live.contains_key(&kept.row.id));
            // The proxy lets far fewer requests wait, so one has ended. If not, the new one
            // gets no row.
            self.rows.remove(ended.unwrap_or(MAX_ROWS));
        }
        self.rows_changed();
    }

    /// Has `change` made to the row of `id`, if it still has one.
    fn change(&mut self, id: RequestId, change: impl FnOnce(&mut Kept)) {
        let Some(kept) = self.rows.iter_mut().rfind(|kept| kept.row.id == id) else { return };
        let before = kept.row.clone();
        change(kept);
        if kept.row != before {
            self.rows_changed();
        }
    }

    fn rows_changed(&mut self) {
        self.activity.recent = self.rows.iter().rev().map(|kept| kept.row.clone()).collect();
        self.count_speeds();
    }

    /// Counts the averages anew: of all models, and of each. They are over the answers that were
    /// passed on whole and whose figures are the engine's own. Members are told them as the speeds
    /// of this machine, so what others have answered is left out.
    fn count_speeds(&mut self) {
        let mut all = Average::default();
        let mut by_model = HashMap::<String, Average>::new();
        let is_whole = |row: &RequestRow| {
            row.state == RequestState::Done && row.served_by == Some(ServedBy::ThisMachine)
        };
        for kept in self.rows.iter().filter(|kept| is_whole(&kept.row)) {
            if let (Some(speed), Some(generation)) = (kept.row.tokens_per_sec, kept.generation) {
                all.add(speed, generation);
                if let Some(model) = &kept.row.model {
                    by_model.entry(key_of(model)).or_default().add(speed, generation);
                }
            }
        }
        self.activity.average_tokens_per_sec = all.speed();
        let speeds = by_model.into_iter().filter_map(|(model, one)| Some((model, one.speed()?)));
        self.averages = speeds.collect();
    }
}

/// The mean of the rows' own speeds, weighted by generation time. Not tokens over time: the
/// engine's speed is not exactly that, and one row's average must be the speed it shows.
#[derive(Default)]
struct Average {
    weighted: f64,
    seconds: f64,
}

impl Average {
    fn add(&mut self, speed: f32, generation: Duration) {
        let seconds = generation.as_secs_f64();
        self.weighted += f64::from(speed) * seconds;
        self.seconds += seconds;
    }

    fn speed(&self) -> Option<f32> {
        (self.seconds > 0.0).then(|| (self.weighted / self.seconds) as f32)
    }
}

/// What the rows of a model are found by. They have only the beginning of a long name.
fn key_of(model: &str) -> String {
    compared(shortened(model))
}

impl Kept {
    /// Without `figures`, the tokens counted so far stay.
    fn end(&mut self, outcome: Outcome, figures: Option<Figures>, duration: Duration) {
        self.row.state = match outcome {
            Outcome::Done => RequestState::Done,
            Outcome::Cancelled => RequestState::Cancelled,
            Outcome::Refused { status } => RequestState::Refused { status },
            Outcome::Failed { status } => RequestState::Failed { status },
            Outcome::CutOff => RequestState::CutOff,
        };
        self.row.duration = Some(duration);
        if let Some(figures) = figures {
            self.row.tokens = Some(figures.tokens);
            self.row.tokens_exact = figures.exact;
            self.row.tokens_per_sec = figures.per_sec;
            self.generation = figures.generation.filter(|_| figures.exact);
        }
    }
}

/// How the row of a request says that it waits: for its turn here, or for a member.
fn waiting(with: &With) -> (RequestState, ServedBy) {
    match with {
        With::Engine(_) => (RequestState::Queued, ServedBy::ThisMachine),
        With::Member(known) => (RequestState::Waiting, ServedBy::Machine(known.name.clone())),
    }
}

/// The row of a request that has just arrived, and that nobody serves so far.
fn new_row(
    id: RequestId,
    at: TimeOfDay,
    model: Option<String>,
    asked_by: AskedBy,
    state: RequestState,
) -> RequestRow {
    RequestRow {
        id,
        at,
        model,
        asked_by,
        served_by: None,
        also_sent_to: Vec::new(),
        state,
        tokens: None,
        tokens_exact: false,
        tokens_per_sec: None,
        duration: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERE: Server = Server::Here(EngineId(1));
    const NOON: TimeOfDay = TimeOfDay { hour: 12, minute: 0, second: 0 };

    fn queued(model: &str) -> EventKind {
        EventKind::Queued { model: model.into(), asker: Asker::You, server: HERE }
    }

    fn refused(model: Option<String>, status: u16) -> EventKind {
        EventKind::Refused { model, status, asker: Asker::You }
    }

    fn peer(number: u8) -> PeerId {
        PeerId::from_bytes(&[0, 1, number]).unwrap()
    }

    /// `m1` is what the member `peer(1)` is called.
    fn name_of(peer: PeerId) -> MachineName {
        format!("m{}", peer.to_bytes()[2]).as_str().into()
    }

    fn machine(number: u8) -> ServedBy {
        ServedBy::Machine(name_of(peer(number)))
    }

    /// Feeds events to `Requests`, on a time line of its own.
    struct Feed {
        requests: Requests,
        start: Instant,
    }

    impl Feed {
        fn new() -> Self {
            Self { requests: Requests::default(), start: Instant::now() }
        }

        /// Something that happens `ms` after the start to a request that has arrived.
        fn at(&mut self, ms: u64, id: RequestId, kind: EventKind) {
            let at = self.start + Duration::from_millis(ms);
            let no_name = |_| panic!("a name was asked for");
            self.requests.apply(Event { id, at, kind }, || panic!("the clock was read"), no_name);
        }

        fn say(&mut self, id: RequestId, kind: EventKind) {
            self.at(0, id, kind);
        }

        fn arrive(&mut self, ms: u64, id: RequestId, kind: EventKind, now: TimeOfDay) {
            let at = self.start + Duration::from_millis(ms);
            self.requests.apply(Event { id, at, kind }, || now, name_of);
        }

        fn queue(&mut self, id: RequestId) {
            self.arrive(0, id, queued("m"), NOON);
        }

        /// A request of this machine's own that the member `peer(number)` is to answer.
        fn send_to(&mut self, number: u8, id: RequestId) {
            let server = Server::Member(peer(number));
            let kind = EventKind::Queued { model: "m".into(), asker: Asker::You, server };
            self.arrive(0, id, kind, NOON);
        }

        fn move_to(&mut self, server: Server, id: RequestId) {
            self.move_as(server, id, name_of);
        }

        /// `name_of` is what members are called by now.
        fn move_as(
            &mut self,
            server: Server,
            id: RequestId,
            name_of: impl Fn(PeerId) -> MachineName,
        ) {
            let event = Event { id, at: self.start, kind: EventKind::Moved { server } };
            self.requests.apply(event, || panic!("the clock was read"), name_of);
        }

        /// Who serves it, and who else got it.
        fn who(&self, id: RequestId) -> (Option<ServedBy>, Vec<MachineName>) {
            let row = self.row(id);
            (row.served_by, row.also_sent_to)
        }

        /// Requests in flight, those queued, and those running and waiting at the engine here.
        fn all_counters(&self) -> [u32; 4] {
            let Activity { in_flight, queued, engine_running, engine_waiting, .. } =
                self.requests.activity();
            [in_flight, queued, engine_running, engine_waiting]
        }

        fn refuse(&mut self, id: RequestId) {
            self.arrive(0, id, refused(None, 429), NOON);
        }

        /// A request that runs to its end.
        fn whole(&mut self, id: RequestId, outcome: Outcome, figures: Option<Figures>) {
            self.queue(id);
            self.say(id, EventKind::Started);
            self.say(id, EventKind::Ended { outcome, figures });
        }

        fn row(&self, id: RequestId) -> RequestRow {
            let recent = self.requests.activity().recent;
            recent.iter().find(|row| row.id == id).expect("the request has a row").clone()
        }

        fn ids(&self) -> Vec<RequestId> {
            self.requests.activity().recent.iter().map(|row| row.id).collect()
        }

        /// How many are in flight, and how many are queued.
        fn counters(&self) -> (u32, u32) {
            let activity = self.requests.activity();
            (activity.in_flight, activity.queued)
        }

        fn average(&self) -> Option<f32> {
            self.requests.activity().average_tokens_per_sec
        }
    }

    fn exact(tokens: u32, seconds: u64) -> Option<Figures> {
        Some(Figures {
            tokens,
            exact: true,
            per_sec: Some(tokens as f32 / seconds as f32),
            generation: Some(Duration::from_secs(seconds)),
        })
    }

    fn approximate(tokens: u32) -> Option<Figures> {
        Some(Figures { tokens, exact: false, per_sec: Some(4.5), generation: None })
    }

    fn done(figures: Option<Figures>) -> EventKind {
        EventKind::Ended { outcome: Outcome::Done, figures }
    }

    #[test]
    fn a_request_is_queued_generates_and_is_done() {
        let mut feed = Feed::new();
        assert_eq!(feed.requests.activity(), Activity::default());

        let morning = TimeOfDay { hour: 9, minute: 41, second: 7 };
        feed.arrive(1_000, 1, queued("gpt-4o"), morning);
        let queued = RequestRow {
            id: 1,
            at: morning,
            model: Some("gpt-4o".into()),
            asked_by: AskedBy::You,
            served_by: Some(ServedBy::ThisMachine),
            also_sent_to: Vec::new(),
            state: RequestState::Queued,
            tokens: None,
            tokens_exact: false,
            tokens_per_sec: None,
            duration: None,
        };
        assert_eq!(feed.row(1), queued);
        assert_eq!(feed.counters(), (0, 1));

        feed.at(3_000, 1, EventKind::Started);
        assert_eq!(feed.row(1), RequestRow { state: RequestState::Generating, ..queued.clone() });
        assert_eq!(feed.counters(), (1, 0));

        feed.at(13_400, 1, done(exact(52, 10)));
        let done = RequestRow {
            state: RequestState::Done,
            tokens: Some(52),
            tokens_exact: true,
            tokens_per_sec: Some(5.2),
            duration: Some(Duration::from_millis(12_400)),
            ..queued
        };
        assert_eq!(feed.row(1), done);
        assert_eq!(feed.counters(), (0, 0));
        assert_eq!(feed.average(), Some(5.2));
    }

    #[test]
    fn progress_shows_an_approximate_count() {
        let mut feed = Feed::new();
        feed.queue(1);
        feed.say(1, EventKind::Started);
        for tokens in [3, 37] {
            feed.say(1, EventKind::Progress { tokens });
            let row = feed.row(1);
            assert_eq!((row.tokens, row.tokens_exact), (Some(tokens), false));
            assert_eq!((row.state, row.tokens_per_sec), (RequestState::Generating, None));
        }
        // It ends without figures: what was counted stays.
        feed.say(1, EventKind::Ended { outcome: Outcome::Cancelled, figures: None });
        assert_eq!((feed.row(1).tokens, feed.row(1).tokens_exact), (Some(37), false));
    }

    #[test]
    fn exact_figures_replace_the_approximate_ones() {
        let mut feed = Feed::new();
        feed.queue(1);
        feed.say(1, EventKind::Started);
        feed.say(1, EventKind::Progress { tokens: 37 });
        feed.say(1, done(exact(40, 8)));
        let row = feed.row(1);
        assert_eq!((row.tokens, row.tokens_exact, row.tokens_per_sec), (Some(40), true, Some(5.0)));
    }

    #[test]
    fn a_cancelled_request_leaves_the_queue_or_the_engine() {
        let mut feed = Feed::new();
        for id in 1..=3 {
            feed.queue(id);
        }
        feed.say(1, EventKind::Started);
        assert_eq!(feed.counters(), (1, 2));

        let cancelled = EventKind::Ended { outcome: Outcome::Cancelled, figures: None };
        feed.say(2, cancelled.clone());
        assert_eq!(feed.counters(), (1, 1));
        assert_eq!(feed.row(2).state, RequestState::Cancelled);

        feed.say(1, cancelled);
        assert_eq!(feed.counters(), (0, 1));
        assert_eq!(feed.row(1).state, RequestState::Cancelled);
        assert_eq!(feed.row(3).state, RequestState::Queued);
    }

    #[test]
    fn a_refused_request_is_a_row_born_ended() {
        let mut feed = Feed::new();
        feed.queue(1);
        let evening = TimeOfDay { hour: 21, minute: 5, second: 0 };
        for (id, model, status) in [(2, Some("gpt-4o".to_string()), 404), (3, None, 413)] {
            feed.arrive(5_000, id, refused(model.clone(), status), evening);
            let expected = RequestRow {
                id,
                at: evening,
                model,
                asked_by: AskedBy::You,
                served_by: None,
                also_sent_to: Vec::new(),
                state: RequestState::Refused { status },
                tokens: None,
                tokens_exact: false,
                tokens_per_sec: None,
                duration: Some(Duration::ZERO),
            };
            assert_eq!(feed.row(id), expected);
            assert_eq!(feed.counters(), (0, 1));
        }
    }

    #[test]
    fn failed_and_cut_off_are_told_apart() {
        let mut feed = Feed::new();
        feed.whole(1, Outcome::Failed { status: 502 }, None);
        feed.whole(2, Outcome::CutOff, approximate(9));
        feed.whole(3, Outcome::Refused { status: 503 }, None);
        assert_eq!(feed.row(1).state, RequestState::Failed { status: 502 });
        assert_eq!(feed.row(2).state, RequestState::CutOff);
        assert_eq!(feed.row(3).state, RequestState::Refused { status: 503 });
        assert_eq!(feed.counters(), (0, 0));
    }

    #[test]
    fn figures_are_counted_for_each_engine_and_each_model() {
        let [one, two] = [1, 2].map(EngineId);
        let mut feed = Feed::new();
        // Both have the model `a`, and the second one has another, with a long name.
        let long = format!("{}b", "c".repeat(80));
        let mut answered = |id, engine, model: &str, figures| {
            let (model, server) = (shortened(model).to_string(), Server::Here(engine));
            feed.arrive(0, id, EventKind::Queued { model, asker: Asker::You, server }, NOON);
            feed.say(id, EventKind::Started);
            feed.say(id, done(figures));
        };
        answered(1, one, "a", exact(10, 1));
        answered(2, two, "A", exact(90, 3));
        answered(3, two, &long, exact(7, 1));
        assert_eq!(feed.requests.average_of(" a"), Some(25.0), "100 tokens in 4 s");
        assert_eq!(feed.requests.average_of(&long), Some(7.0), "its rows have its beginning");
        assert_eq!(feed.requests.average_of("d"), None);

        let queue = |feed: &mut Feed, id, engine| {
            let (model, server) = ("a".into(), Server::Here(engine));
            feed.arrive(0, id, EventKind::Queued { model, asker: Asker::You, server }, NOON);
        };
        for (id, engine) in [(4, one), (5, one), (6, one), (7, two)] {
            queue(&mut feed, id, engine);
        }
        feed.say(4, EventKind::Started);
        feed.say(7, EventKind::Started);
        assert_eq!((feed.requests.at(one), feed.requests.at(two)), ((1, 2), (1, 0)));
        assert_eq!(feed.requests.at(EngineId(3)), (0, 0));
        assert_eq!(feed.all_counters(), [2, 2, 2, 2], "the machine's are the totals");

        // One that a member has counts at no engine, until it is back.
        feed.send_to(1, 8);
        assert_eq!((feed.requests.at(one), feed.requests.at(two)), ((1, 2), (1, 0)));
        feed.move_to(Server::Here(two), 8);
        assert_eq!(feed.requests.at(two), (1, 1));
        feed.say(4, done(None));
        assert_eq!(feed.requests.at(one), (0, 2));
    }

    #[test]
    fn rows_are_newest_first() {
        let mut feed = Feed::new();
        feed.queue(1);
        feed.refuse(2);
        feed.queue(3);
        feed.say(1, EventKind::Started); // changes no place
        assert_eq!(feed.ids(), [3, 2, 1]);
    }

    #[test]
    fn the_201st_row_pushes_out_the_oldest_ended_one() {
        let mut feed = Feed::new();
        feed.queue(1);
        feed.queue(2);
        for id in 3..=200 {
            feed.refuse(id);
        }
        feed.say(2, done(None));
        assert_eq!(feed.ids().len(), 200);

        feed.refuse(201);
        let expected: Vec<_> = (3..=201).rev().chain([1]).collect();
        assert_eq!(feed.ids(), expected);
        feed.queue(202);
        let expected: Vec<_> = (4..=202).rev().chain([1]).collect();
        assert_eq!(feed.ids(), expected);
    }

    #[test]
    fn a_request_still_waiting_keeps_its_row() {
        let mut feed = Feed::new();
        feed.queue(1);
        for id in 2..=201 {
            feed.refuse(id);
        }
        assert_eq!(feed.ids().len(), 200);
        assert_eq!(feed.row(1).state, RequestState::Queued);
        feed.say(1, EventKind::Started);
        assert_eq!(feed.row(1).state, RequestState::Generating);
        assert_eq!(feed.counters(), (1, 0));
    }

    #[test]
    fn an_event_for_a_row_that_is_gone_is_ignored() {
        let mut feed = Feed::new();
        feed.whole(1, Outcome::Done, exact(10, 1));
        assert_eq!(feed.average(), Some(10.0));
        for id in 2..=201 {
            feed.refuse(id);
        }
        assert_eq!(feed.average(), None, "only kept rows count");
        let before = feed.requests.activity();
        feed.say(1, EventKind::Started);
        feed.say(1, EventKind::Progress { tokens: 5 });
        feed.say(1, done(exact(10, 1)));
        assert_eq!(feed.requests.activity(), before);
    }

    #[test]
    fn a_request_without_a_row_is_still_counted() {
        let mut feed = Feed::new();
        for id in 1..=201 {
            feed.queue(id);
        }
        let rows = feed.ids();
        assert_eq!(rows, (1..=200).rev().collect::<Vec<_>>());
        assert_eq!(feed.counters(), (0, 201));
        feed.say(201, EventKind::Started);
        assert_eq!(feed.counters(), (1, 200));
        feed.say(201, done(exact(10, 1)));
        assert_eq!(feed.counters(), (0, 200));
        assert_eq!((feed.ids(), feed.average()), (rows, None));
    }

    #[test]
    fn an_unknown_id_is_ignored() {
        let mut feed = Feed::new();
        feed.queue(1);
        let before = feed.requests.activity();
        feed.say(7, EventKind::Started);
        feed.say(7, EventKind::Progress { tokens: 5 });
        feed.say(7, done(exact(10, 1)));
        assert_eq!(feed.requests.activity(), before);
    }

    #[test]
    fn counters_never_go_below_zero() {
        let mut feed = Feed::new();
        feed.queue(1);
        for _ in 0..2 {
            feed.say(1, done(None));
            assert_eq!(feed.counters(), (0, 0));
        }
        feed.queue(2);
        assert_eq!(feed.counters(), (0, 1));
    }

    #[test]
    fn the_average_weighs_long_answers_more() {
        let mut feed = Feed::new();
        feed.whole(1, Outcome::Done, exact(10, 1));
        feed.whole(2, Outcome::Done, exact(90, 3));
        assert_eq!(feed.average(), Some(25.0));
    }

    #[test]
    fn the_average_of_one_row_is_that_rows_speed() {
        let mut feed = Feed::new();
        // The engine's own speed is not its tokens over its time.
        let figures = Figures {
            tokens: 60,
            exact: true,
            per_sec: Some(16.9),
            generation: Some(Duration::from_millis(3_500)),
        };
        feed.whole(1, Outcome::Done, Some(figures));
        let average = feed.average().expect("the row counts");
        assert!((average - 16.9).abs() < 0.001, "{average}");
    }

    #[test]
    fn approximate_rows_and_refusals_do_not_count() {
        let mut feed = Feed::new();
        feed.whole(1, Outcome::Done, exact(10, 1));
        let timed = Figures { exact: false, ..exact(500, 1).unwrap() };
        feed.whole(2, Outcome::Done, approximate(500));
        feed.whole(3, Outcome::Done, Some(timed));
        feed.whole(4, Outcome::Cancelled, exact(500, 1));
        feed.whole(5, Outcome::CutOff, exact(500, 1));
        // An exact number of tokens without a speed, or without the time they took.
        let usage_only = Figures { tokens: 500, exact: true, per_sec: None, generation: None };
        feed.whole(6, Outcome::Done, Some(usage_only));
        let generation = Some(Duration::from_secs(1));
        feed.whole(7, Outcome::Done, Some(Figures { generation, ..usage_only }));
        feed.whole(8, Outcome::Done, Some(Figures { per_sec: Some(500.0), ..usage_only }));
        feed.refuse(9);
        assert_eq!(feed.average(), Some(10.0));
    }

    #[test]
    fn a_request_to_a_member_waits_generates_and_is_done() {
        let mut feed = Feed::new();
        feed.send_to(3, 1);
        let row = feed.row(1);
        assert_eq!((row.state, row.asked_by), (RequestState::Waiting, AskedBy::You));
        assert_eq!(row.served_by, Some(machine(3)));
        assert_eq!(feed.all_counters(), [1, 0, 0, 0]);
        // Beside one that is with the engine here and one that waits for it.
        feed.queue(2);
        feed.say(2, EventKind::Started);
        feed.queue(3);
        assert_eq!(feed.all_counters(), [2, 1, 1, 1]);

        feed.say(1, EventKind::Started);
        assert_eq!(feed.row(1).state, RequestState::Generating);
        assert_eq!(feed.all_counters(), [2, 1, 1, 1]);
        feed.say(1, done(exact(50, 1)));
        let row = feed.row(1);
        assert_eq!((row.state, row.served_by), (RequestState::Done, Some(machine(3))));
        assert_eq!(row.tokens_per_sec, Some(50.0));
        assert_eq!(feed.all_counters(), [1, 1, 1, 1]);
        assert_eq!(feed.average(), None, "that is the speed of another machine");
        feed.say(2, done(exact(10, 1)));
        assert_eq!(feed.average(), Some(10.0));
    }

    #[test]
    fn a_member_s_request_is_one_of_the_engine_s() {
        let mut feed = Feed::new();
        let asker = Asker::Member(peer(7));
        let kind = EventKind::Queued { model: "m".into(), asker, server: HERE };
        feed.arrive(0, 1, kind, NOON);
        let row = feed.row(1);
        assert_eq!(row.asked_by, AskedBy::Machine("m7".into()));
        assert_eq!((row.state, row.served_by), (RequestState::Queued, Some(ServedBy::ThisMachine)));
        feed.say(1, EventKind::Started);
        let activity = feed.requests.activity();
        assert_eq!((activity.engine_running, activity.engine_waiting), (1, 0));
        feed.say(1, done(exact(10, 1)));
        assert_eq!(feed.average(), Some(10.0));
        feed.arrive(0, 2, EventKind::Refused { model: None, status: 429, asker }, NOON);
        assert_eq!(feed.row(2).asked_by, AskedBy::Machine("m7".into()));
    }

    #[test]
    fn a_request_that_ended_before_it_began_was_served_by_nobody() {
        let ended = |outcome| EventKind::Ended { outcome, figures: None };
        let outcomes = [
            Outcome::Cancelled,
            Outcome::Failed { status: 502 },
            Outcome::Refused { status: 503 },
        ];
        for outcome in outcomes {
            let mut feed = Feed::new();
            feed.queue(1);
            feed.send_to(3, 2);
            for id in [1, 2] {
                feed.say(id, ended(outcome));
                assert_eq!(feed.row(id).served_by, None, "{outcome:?}");
            }
            // Once it has begun, only a refusal takes that back.
            feed.queue(3);
            feed.send_to(3, 4);
            for (id, server) in [(3, ServedBy::ThisMachine), (4, machine(3))] {
                feed.say(id, EventKind::Started);
                feed.say(id, ended(outcome));
                let is_refused = matches!(outcome, Outcome::Refused { .. });
                assert_eq!(feed.row(id).served_by, (!is_refused).then_some(server), "{outcome:?}");
            }
        }
    }

    fn member(number: u8) -> Server {
        Server::Member(peer(number))
    }

    fn names(numbers: &[u8]) -> Vec<MachineName> {
        numbers.iter().map(|number| name_of(peer(*number))).collect()
    }

    #[test]
    fn a_request_that_moves_names_who_has_it_and_who_got_it() {
        let mut feed = Feed::new();
        feed.send_to(1, 1);
        assert_eq!(feed.who(1), (Some(machine(1)), vec![]));
        for _ in 0..2 {
            feed.say(1, EventKind::Reached);
            assert_eq!(feed.who(1), (Some(machine(1)), vec![]), "it is with that one");
        }
        feed.move_to(member(2), 1); // is not reached
        assert_eq!(feed.who(1), (Some(machine(2)), names(&[1])));
        assert_eq!(feed.row(1).state, RequestState::Waiting);
        feed.move_to(member(3), 1);
        feed.say(1, EventKind::Reached);
        assert_eq!(feed.who(1), (Some(machine(3)), names(&[1])));
        assert_eq!(feed.all_counters(), [1, 0, 0, 0]);
        feed.say(1, EventKind::Started);
        assert_eq!(feed.row(1).state, RequestState::Generating);
        feed.at(700, 1, done(exact(50, 1)));
        let row = feed.row(1);
        assert_eq!(row.state, RequestState::Done);
        assert_eq!(row.duration, Some(Duration::from_millis(700)), "from its arrival");
        assert_eq!(feed.who(1), (Some(machine(3)), names(&[1])));
        assert_eq!((feed.all_counters(), feed.average()), ([0; 4], None));
    }

    #[test]
    fn those_who_got_it_are_in_that_order() {
        let mut feed = Feed::new();
        feed.send_to(3, 1);
        feed.say(1, EventKind::Reached);
        for number in [1, 2] {
            feed.move_to(member(number), 1);
            feed.say(1, EventKind::Reached);
        }
        assert_eq!(feed.who(1), (Some(machine(2)), names(&[3, 1])));
    }

    #[test]
    fn one_that_goes_back_names_the_one_it_is_with_once() {
        let mut feed = Feed::new();
        feed.send_to(1, 1);
        feed.say(1, EventKind::Reached);
        feed.move_to(member(2), 1);
        assert_eq!(feed.who(1), (Some(machine(2)), names(&[1])));
        feed.move_to(member(1), 1);
        assert_eq!(feed.who(1), (Some(machine(1)), vec![]));
        assert_eq!(feed.row(1).state, RequestState::Waiting);
        feed.say(1, EventKind::Started);
        feed.say(1, EventKind::Ended { outcome: Outcome::Failed { status: 429 }, figures: None });
        assert_eq!(feed.who(1), (Some(machine(1)), vec![]));
    }

    #[test]
    fn one_that_nobody_answered_names_all_who_got_it() {
        let outcomes = [
            Outcome::Cancelled,
            Outcome::Failed { status: 502 },
            Outcome::Refused { status: 503 },
        ];
        for outcome in outcomes {
            let mut feed = Feed::new();
            feed.send_to(1, 1);
            feed.say(1, EventKind::Reached);
            feed.move_to(member(2), 1);
            feed.say(1, EventKind::Reached);
            feed.say(1, EventKind::Ended { outcome, figures: None });
            assert_eq!(feed.who(1), (None, names(&[1, 2])), "{outcome:?}");
            // The last one was not reached.
            feed.send_to(1, 2);
            feed.say(2, EventKind::Reached);
            feed.move_to(member(2), 2);
            feed.say(2, EventKind::Ended { outcome, figures: None });
            assert_eq!(feed.who(2), (None, names(&[1])), "{outcome:?}");
        }
    }

    #[test]
    fn one_that_comes_home_counts_here() {
        let mut feed = Feed::new();
        feed.send_to(1, 1);
        feed.say(1, EventKind::Reached);
        assert_eq!(feed.all_counters(), [1, 0, 0, 0]);
        feed.move_to(HERE, 1);
        assert_eq!(feed.all_counters(), [0, 1, 0, 1]);
        assert_eq!(feed.row(1).state, RequestState::Queued);
        assert_eq!(feed.who(1), (Some(ServedBy::ThisMachine), names(&[1])));
        feed.say(1, EventKind::Started);
        assert_eq!(feed.all_counters(), [1, 0, 1, 0]);
        feed.say(1, done(exact(10, 1)));
        assert_eq!(feed.who(1), (Some(ServedBy::ThisMachine), names(&[1])));
        assert_eq!(feed.average(), Some(10.0));
    }

    #[test]
    fn one_that_came_home_and_ends_before_its_turn_was_served_by_nobody() {
        let outcomes = [Outcome::Refused { status: 429 }, Outcome::Cancelled];
        for outcome in outcomes {
            let mut feed = Feed::new();
            feed.send_to(1, 1);
            feed.say(1, EventKind::Reached);
            feed.move_to(member(2), 1); // is not reached
            feed.move_to(member(3), 1);
            feed.say(1, EventKind::Reached);
            feed.move_to(HERE, 1);
            assert_eq!(feed.all_counters(), [0, 1, 0, 1]);
            feed.say(1, EventKind::Ended { outcome, figures: None });
            assert_eq!(feed.who(1), (None, names(&[1, 3])), "{outcome:?}");
            assert_eq!(feed.all_counters(), [0; 4], "{outcome:?}");
        }
    }

    #[test]
    fn a_name_is_kept_as_it_was() {
        let renamed = |_| MachineName::from("new");
        let mut feed = Feed::new();
        feed.send_to(1, 1);
        feed.say(1, EventKind::Reached);
        feed.move_as(member(2), 1, renamed);
        assert_eq!(feed.who(1), (Some(ServedBy::Machine("new".into())), names(&[1])));
        // Back with the first one, which has another name by now.
        feed.move_as(member(1), 1, renamed);
        assert_eq!(feed.who(1), (Some(machine(1)), vec![]));
    }

    #[test]
    fn members_with_one_name_are_told_apart() {
        let anna = |_| MachineName::from("Anna");
        let mut feed = Feed::new();
        feed.send_to(9, 1);
        for number in [1, 2] {
            feed.move_as(member(number), 1, anna);
            feed.say(1, EventKind::Reached);
        }
        let served_by = Some(ServedBy::Machine("Anna".into()));
        assert_eq!(feed.who(1), (served_by, vec!["Anna".into()]));
        feed.say(1, EventKind::Ended { outcome: Outcome::Cancelled, figures: None });
        assert_eq!(feed.who(1), (None, vec!["Anna".into(), "Anna".into()]));
    }

    #[test]
    fn a_move_that_does_not_fit_is_ignored() {
        let mut feed = Feed::new();
        feed.send_to(1, 1);
        feed.say(1, EventKind::Started);
        feed.queue(2);
        feed.whole(3, Outcome::Done, None);
        let before = feed.requests.activity();
        // Begun, with the engine here, ended, and never heard of.
        for id in [1, 3, 7] {
            feed.move_to(member(2), id);
            feed.move_to(HERE, id);
        }
        for id in [1, 2, 3, 7] {
            feed.say(id, EventKind::Reached);
        }
        assert_eq!(feed.requests.activity(), before);
        // Nor does it come out later.
        let outcome = Outcome::Refused { status: 503 };
        for id in [1, 2] {
            feed.say(id, EventKind::Ended { outcome, figures: None });
            assert_eq!(feed.who(id), (None, vec![]));
        }
    }

    #[test]
    fn a_request_without_a_row_moves_too() {
        let mut feed = Feed::new();
        for id in 1..=200 {
            feed.queue(id);
        }
        feed.send_to(1, 201);
        assert_eq!(feed.all_counters(), [1, 200, 0, 200]);
        feed.say(201, EventKind::Reached);
        feed.move_to(HERE, 201);
        assert_eq!(feed.all_counters(), [0, 201, 0, 201]);
    }

    #[test]
    fn no_done_row_no_average() {
        let mut feed = Feed::new();
        assert_eq!(feed.average(), None);
        feed.refuse(1);
        feed.whole(2, Outcome::Cancelled, exact(10, 1));
        assert_eq!(feed.average(), None);
        feed.whole(3, Outcome::Done, exact(0, 0).map(|f| Figures { per_sec: Some(4.5), ..f }));
        assert_eq!(feed.average(), None, "no time to divide by");
    }
}
