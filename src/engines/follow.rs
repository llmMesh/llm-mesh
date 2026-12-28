//! Follows the engines in use and looks for others, on a thread of its own, and tells what changed.

use std::cell::RefCell;
use std::convert::Infallible;
use std::future::{pending, poll_fn};
use std::io;
use std::mem;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::Arc;
use std::task::Poll;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use futures::FutureExt;
use futures::future::{LocalBoxFuture, join_all};
use tokio::runtime;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::time::{Instant, sleep_until};

use super::address::{Address, Leads};
use super::ask::{Key, Silent, list, list_again, list_of_unknown};
use super::listing::{Kind, Listed};
use crate::run_out::run_out;

/// How often each engine in use is asked, how often the ports are looked at, and how often an
/// engine of no known kind is asked whether it is of one by now.
#[derive(Clone, Copy)]
pub struct Pace {
    pub follow: Duration,
    pub look: Duration,
    pub kind: Duration,
}

const PACE: Pace = Pace {
    follow: Duration::from_secs(5),
    look: Duration::from_secs(10),
    kind: Duration::from_secs(60),
};
/// So many misses in a row, and an engine that did answer counts as gone.
const SLOW_LIMIT: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EngineId(pub u32);

/// One time that somebody wants to know where an address leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LookupId(pub u32);

/// Told only when it is not what was told before.
#[derive(Clone, Debug, PartialEq)]
pub enum News {
    /// What an engine in use has, or why nobody can say.
    Heard { id: EngineId, result: Listing },
    /// The engines at the ports that are not in use, each with how many models it lists. At first
    /// there are none, which is not told.
    Found(Found),
    /// Where the address of this lookup leads. Told each time that somebody wants to know.
    Traced { lookup: LookupId, leads: Leads },
}

pub type Listing = Result<(Kind, Vec<Listed>), Silent>;
pub type Found = Vec<(Address, Kind, usize)>;
/// An engine to follow, with what it wants to see before it answers.
pub type Engine = (EngineId, Address, Option<Key>);
/// Whether a request is with that engine now.
type Busy = Arc<dyn Fn(EngineId) -> bool + Send + Sync>;
/// Called on the follower's thread, which waits for it.
pub type NewsSink = Arc<dyn Fn(News) + Send + Sync>;

enum Order {
    Follow(Vec<Engine>),
    Trace(LookupId, Address),
    OwnPort(u16),
    Look { always: bool },
    StopLooking,
    End,
}

/// What the core tells the follower to do. Nothing here blocks.
pub trait EngineControl: Send + Sync {
    /// Follows these from now on, in place of those before. One that is new, or has another address
    /// or key, is asked at once, and what comes of that is told in any case. One with another key
    /// is taken for what it was until then. News of one that is no longer among them can be on its
    /// way already, and still arrives.
    fn follow(&self, engines: Vec<Engine>);

    /// Looks up where an address leads, within 3 s, and tells it. Another one takes the place of
    /// one that is not done yet, of which nothing is told then. What was told before that can still
    /// be on its way.
    fn trace(&self, lookup: LookupId, address: Address);

    /// The port of this computer that the app itself has. Nobody looks there from now on.
    fn set_own_port(&self, port: u16);

    /// Looks for engines at the ports once now, and then again and again if `always`.
    fn look(&self, always: bool);

    /// Looks no more. What a look under way finds is still told.
    fn stop_looking(&self);
}

/// Dropping it ends its thread and what is being asked, and waits for that. No news comes after.
pub struct Follower {
    orders: UnboundedSender<Order>,
    /// `None` once it has been waited for.
    thread: Option<JoinHandle<()>>,
}

/// Starts the thread `engines`. It asks nobody until it is told to. `ports` are those of this
/// computer that [`EngineControl::look`] looks at.
pub fn start(ports: Vec<u16>, busy: Busy, news: NewsSink) -> io::Result<Follower> {
    start_at(PACE, ports, busy, news)
}

pub fn start_at(pace: Pace, ports: Vec<u16>, busy: Busy, news: NewsSink) -> io::Result<Follower> {
    let runtime = runtime::Builder::new_current_thread().enable_io().enable_time().build()?;
    let (orders, received) = mpsc::unbounded_channel();
    let thread = thread::Builder::new()
        .name("engines".into())
        .spawn(move || run_out(runtime, work(received, pace, ports, busy, news)))?;
    Ok(Follower { orders, thread: Some(thread) })
}

impl EngineControl for Follower {
    fn follow(&self, engines: Vec<Engine>) {
        self.order(Order::Follow(engines));
    }

    fn trace(&self, lookup: LookupId, address: Address) {
        self.order(Order::Trace(lookup, address));
    }

    fn set_own_port(&self, port: u16) {
        self.order(Order::OwnPort(port));
    }

    fn look(&self, always: bool) {
        self.order(Order::Look { always });
    }

    fn stop_looking(&self) {
        self.order(Order::StopLooking);
    }
}

impl Follower {
    fn order(&self, order: Order) {
        self.orders.send(order).ok(); // fails only if the thread is already gone
    }
}

impl Drop for Follower {
    fn drop(&mut self) {
        self.order(Order::End);
        if let Some(thread) = self.thread.take() {
            thread.join().ok();
        }
    }
}

/// An engine in use.
struct Followed {
    engine: Engine,
    known: Rc<RefCell<Known>>,
    /// Asks it, for as long as this is polled.
    following: LocalBoxFuture<'static, Infallible>,
}

impl Followed {
    fn new(engine: Engine, known: Known, pace: Pace, busy: &Busy, news: &NewsSink) -> Self {
        let known = Rc::new(RefCell::new(known));
        let following = follow(engine.clone(), known.clone(), pace, busy.clone(), news.clone());
        Self { engine, known, following: following.boxed_local() }
    }
}

/// Does what it is told until it is told to end.
async fn work(
    mut orders: UnboundedReceiver<Order>,
    pace: Pace,
    ports: Vec<u16>,
    busy: Busy,
    news: NewsSink,
) {
    let mut followed: Vec<Followed> = Vec::new();
    let mut found = Found::new();
    let mut own_port = None;
    let (mut looking, mut tracing) = (nothing(), nothing());
    let (mut is_always, mut next_look) = (false, None);
    let mut last_look = Instant::now();
    loop {
        tokio::select! {
            // Orders first: nothing is told of an engine that was to be left alone by then.
            biased;
            order = orders.recv() => match order {
                Some(Order::Follow(engines)) => {
                    let mut before = mem::take(&mut followed);
                    let kept_or_new = |engine: Engine| {
                        let (id, address, _) = &engine;
                        let mut places = before.iter().map(|one| (&one.engine.0, &one.engine.1));
                        let known = match places.position(|place| place == (id, address)) {
                            Some(place) if before[place].engine == engine => {
                                return before.swap_remove(place);
                            }
                            Some(place) => before[place].known.take().with_another_key(),
                            None => Known::default(),
                        };
                        Followed::new(engine, known, pace, &busy, &news)
                    };
                    followed = engines.into_iter().map(kept_or_new).collect();
                    let left = others(found.clone(), &followed, own_port);
                    tell(&mut found, left, &news);
                }
                Some(Order::OwnPort(port)) => {
                    own_port = Some(port);
                    let left = others(found.clone(), &followed, own_port);
                    tell(&mut found, left, &news);
                }
                Some(Order::Trace(lookup, address)) => {
                    tracing =
                        async move { (lookup, or_nowhere(address.leads()).await) }.boxed_local();
                }
                Some(Order::Look { always }) => {
                    is_always = always;
                    next_look = Some(Instant::now());
                }
                Some(Order::StopLooking) => (is_always, next_look) = (false, None),
                Some(Order::End) | None => return,
            },
            () = at(next_look) => {
                (next_look, last_look) = (None, Instant::now());
                let mut places: Vec<_> = ports.iter().map(|port| Address::here(*port)).collect();
                places.retain(|place| is_other(place, &followed, own_port));
                looking = look(places).boxed_local(); // in place of one that is not done yet
            }
            new = &mut looking => {
                looking = nothing();
                // There can be an order for another one by now.
                next_look = next_look.or(is_always.then(|| last_look + pace.look));
                if let Some(new) = new {
                    // Some may have come into use since it began, also by the app itself.
                    tell(&mut found, others(new, &followed, own_port), &news);
                }
            }
            (lookup, leads) = &mut tracing => {
                tracing = nothing();
                hand_out(&news, News::Traced { lookup, leads });
            }
            never = follow_all(&mut followed) => match never {},
        }
    }
}

/// What never comes to an end, while there is nothing to do.
fn nothing<T: 'static>() -> LocalBoxFuture<'static, T> {
    pending().boxed_local()
}

/// Waits until then; without a time, for ever.
async fn at(time: Option<Instant>) {
    match time {
        Some(time) => sleep_until(time).await,
        None => pending().await,
    }
}

/// Whether it is for the look: a place of this computer that neither an engine in use nor the app
/// has.
fn is_other(place: &Address, followed: &[Followed], own_port: Option<u16>) -> bool {
    let is_followed = followed.iter().any(|one| one.engine.1.is_same_place(place));
    !is_followed && Some(place.port()) != own_port
}

fn others(mut found: Found, followed: &[Followed], own_port: Option<u16>) -> Found {
    found.retain(|(place, ..)| is_other(place, followed, own_port));
    found
}

fn tell(told: &mut Found, found: Found, news: &NewsSink) {
    if *told != found && hand_out(news, News::Found(found.clone())) {
        *told = found;
    }
}

/// Whether it was taken. A panic over it is not the end of the thread.
fn hand_out(news: &NewsSink, one: News) -> bool {
    let is_taken = catch_unwind(AssertUnwindSafe(|| news(one))).is_ok();
    if !is_taken {
        eprintln!("engines: cannot tell what is new");
    }
    is_taken
}

/// After a panic nobody knows where the address leads. That is told too: somebody waits for it.
pub async fn or_nowhere(leads: impl Future<Output = Leads>) -> Leads {
    let leads = AssertUnwindSafe(leads).catch_unwind().await;
    let leads = leads.inspect_err(|_| eprintln!("engines: cannot look up where a name leads"));
    leads.unwrap_or(Leads::Nowhere)
}

/// Asks all of these places at the same time, and gives those that are engines, in their order.
/// `None` after a panic, which is not the end of the thread.
async fn look(places: Vec<Address>) -> Option<Found> {
    let asked = places.into_iter().map(async |place| {
        let (kind, models) = list(&place, None).await.ok()?;
        Some((place, kind, models.len()))
    });
    let found = AssertUnwindSafe(join_all(asked)).catch_unwind().await;
    let found = found.inspect_err(|_| eprintln!("engines: cannot look for engines"));
    Some(found.ok()?.into_iter().flatten().collect())
}

async fn follow_all(followed: &mut [Followed]) -> Infallible {
    poll_fn(|cx| {
        for one in followed.iter_mut() {
            let _ = one.following.poll_unpin(cx); // none of these ever ends
        }
        Poll::Pending
    })
    .await
}

/// Asks an engine again and again, and tells what changed. A panic ends one round of it.
async fn follow(
    engine: Engine,
    known: Rc<RefCell<Known>>,
    pace: Pace,
    busy: Busy,
    news: NewsSink,
) -> Infallible {
    loop {
        let next = Instant::now() + pace.follow;
        let round = AssertUnwindSafe(ask_once(&engine, &known, pace.kind, &busy, &news));
        if round.catch_unwind().await.is_err() {
            eprintln!("engines: cannot follow the engine at {}", engine.1);
        }
        sleep_until(next).await;
    }
}

/// What is known of an engine that is followed.
#[derive(Default)]
struct Known {
    told: Option<Listing>,
    /// Misses in a row since it answered.
    missed: u32,
    /// The next news is told also if it says the same as before.
    is_awaited: bool,
    /// Until then one that is of no known kind is not asked again whether it is. `None`: it has
    /// said nothing since, and another one can have taken its place.
    is_sure_until: Option<Instant>,
}

impl Known {
    fn with_another_key(self) -> Self {
        Self { missed: 0, is_awaited: true, is_sure_until: None, ..self }
    }
}

/// `sure_for`: how long one of no known kind is taken to be of none.
async fn ask_once(
    engine: &Engine,
    known: &RefCell<Known>,
    sure_for: Duration,
    busy: &Busy,
    news: &NewsSink,
) {
    let (id, address, key) = engine;
    let was_busy = busy(*id);
    let last = known.borrow().told.clone().and_then(Result::ok);
    let was_good = last.is_some();
    let is_sure = known.borrow().is_sure_until.is_some_and(|until| Instant::now() < until);
    let result = ask(address, key.as_ref(), last, is_sure).await;
    let mut known = known.borrow_mut();
    if result.is_err() {
        known.is_sure_until = None;
    } else if !is_sure {
        known.is_sure_until = Some(Instant::now() + sure_for);
    }
    let is_silent = matches!(result, Err(Silent::Slow | Silent::Refused));
    if was_good && is_silent && (was_busy || busy(*id)) {
        // It says nothing because it works. On Windows one whose queue of connections is full looks
        // as if nobody listened there.
        return;
    }
    known.missed = if was_good && result == Err(Silent::Slow) { known.missed + 1 } else { 0 };
    let is_believed = known.missed == 0 || known.missed >= SLOW_LIMIT;
    if is_believed && (known.is_awaited || known.told.as_ref() != Some(&result)) {
        news(News::Heard { id: *id, result: result.clone() });
        known.told = Some(result);
        known.is_awaited = false;
    }
}

/// Asks an engine only what its kind needs, if it is still of the kind that it was.
///
/// One of no known kind has to deny being an Ollama and an LM Studio, and may write each of these
/// questions into its log as an error. So it is spared them while `is_sure` and as long as it lists
/// the same. If one of the two takes its place without a silence and with the very same list, that
/// goes unnoticed for so long, but gives nothing away: an engine of no known kind has only that
/// loaded of which it says so itself, which neither of the two does, and just before a friend's
/// request is sent the engine is asked everything again, whatever is known here.
async fn ask(
    address: &Address,
    key: Option<&Key>,
    last: Option<(Kind, Vec<Listed>)>,
    is_sure: bool,
) -> Listing {
    match last {
        Some((Kind::Other, before)) if is_sure => match list_of_unknown(address, key).await {
            Ok(models) if models == before => return Ok((Kind::Other, models)),
            Ok(_) | Err(Silent::NoEngine) => {} // it can be one of another kind
            Err(silent) => return Err(silent),
        },
        Some((Kind::Other, _)) | None => {}
        Some((kind, _)) => match list_again(address, key, kind).await {
            Err(Silent::NoEngine) => {}
            result => return result.map(|models| (kind, models)),
        },
    }
    list(address, key).await
}
