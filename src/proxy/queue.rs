//! Whose turn it is: one request at a time is with an engine, the others wait for it in two lines.
//! Those of this machine's own programs go first, and members' never take their places. One that is
//! being tried elsewhere keeps its place aside: the others pass it until it is back. Each engine
//! has a queue of its own, and does not wait for another.

use std::collections::{HashMap, VecDeque};
use std::future::poll_fn;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

use super::contract::{Asker, ServedEngine};
use crate::engines::EngineId;

/// What a new request would find at an engine. The least comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Standing {
    /// Nobody is there.
    Free,
    /// It has nothing to do, but a request that is being tried elsewhere may come back to it.
    Kept,
    /// A request is with it.
    Busy,
}

/// The queue of each engine of this machine. Clones share them.
#[derive(Clone)]
pub struct Queues {
    /// How many may wait at each engine: see [`Queue::new`].
    own: usize,
    members: usize,
    per_member: usize,
    by_engine: Arc<Mutex<HashMap<EngineId, Queue>>>,
}

impl Queues {
    pub fn new(own: usize, members: usize, per_member: usize) -> Self {
        Self { own, members, per_member, by_engine: Arc::default() }
    }

    /// The queue of an engine, to be entered at once: one that nobody is in goes when its engine is
    /// not `here` any more. So whoever was at an engine that is gone keeps the turn or the place.
    pub fn of(&self, engine: EngineId, here: &[ServedEngine]) -> Queue {
        let mut queues = self.lock();
        queues.retain(|id, queue| {
            let is_here = here.iter().any(|engine| engine.id == *id);
            is_here || queue.standing() != Standing::Free
        });
        let new = || Queue::new(self.own, self.members, self.per_member);
        queues.entry(engine).or_insert_with(new).clone()
    }

    pub fn standing(&self, engine: EngineId) -> Standing {
        self.lock().get(&engine).map_or(Standing::Free, Queue::standing)
    }

    /// Nothing panics while it holds the lock, so the map is sound.
    fn lock(&self) -> MutexGuard<'_, HashMap<EngineId, Queue>> {
        self.by_engine.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The queue of one engine. Clones share it.
#[derive(Clone)]
pub struct Queue(Arc<Shared>);

struct Shared {
    /// How many may wait: of this machine's own, of all members', and of one member's.
    own: usize,
    members: usize,
    per_member: usize,
    lines: Mutex<Lines>,
}

/// Says which request is meant. Never given twice.
type Ticket = u64;

#[derive(Default)]
struct Lines {
    /// The request with the engine, or one that has been given the turn and has yet to take it.
    /// While there is none, nobody waits but those that are aside.
    turn: Option<Ticket>,
    /// Both lines in one, in the order they came. Those that have the turn are not in it.
    waiting: VecDeque<Waiting>,
    last_ticket: Ticket,
}

struct Waiting {
    ticket: Ticket,
    asker: Asker,
    /// The turn is not for it, however long the engine is free.
    is_aside: bool,
    /// Set once it has asked for its turn.
    waker: Option<Waker>,
}

/// A place in the queue. Dropping it, or the future it waits in, gives it up.
pub struct Place {
    queue: Queue,
    ticket: Ticket,
}

/// The right to use the engine. Dropping it lets the next request start.
pub struct Turn {
    _place: Place,
}

impl Queue {
    /// The numbers are of requests that wait; the one with the engine is not counted.
    pub fn new(own: usize, members: usize, per_member: usize) -> Self {
        Self(Arc::new(Shared { own, members, per_member, lines: Mutex::default() }))
    }

    pub fn standing(&self) -> Standing {
        self.lock().standing(None)
    }

    /// `None` if it would have to wait and as many as may are waiting.
    pub fn enter(&self, asker: &Asker) -> Option<Place> {
        self.enter_as(asker, false)
    }

    /// A place that lets others pass until `back` is called. It counts towards those that may wait,
    /// and there is none when `enter` would give none.
    pub fn enter_aside(&self, asker: &Asker) -> Option<Place> {
        self.enter_as(asker, true)
    }

    fn enter_as(&self, asker: &Asker, is_aside: bool) -> Option<Place> {
        let mut lines = self.lock();
        let ticket = lines.last_ticket + 1;
        let is_free = lines.turn.is_none();
        if is_free && !is_aside {
            lines.turn = Some(ticket);
        } else {
            let count = |of: &dyn Fn(&Asker) -> bool| {
                lines.waiting.iter().filter(|waiting| of(&waiting.asker)).count()
            };
            let has_room = match asker {
                Asker::You => count(&is_own) < self.0.own,
                Asker::Member(_) => {
                    count(&|waiting| !is_own(waiting)) < self.0.members
                        && count(&|waiting| waiting == asker) < self.0.per_member
                }
            };
            if !has_room && !is_free {
                return None;
            }
            lines.waiting.push_back(Waiting { ticket, asker: *asker, is_aside, waker: None });
        }
        lines.last_ticket = ticket;
        Some(Place { queue: self.clone(), ticket })
    }

    /// Takes a request out, whether it waits or has the turn, which then goes to the next.
    fn leave(&self, ticket: Ticket) {
        let mut lines = self.lock();
        let next = if lines.turn == Some(ticket) {
            // The oldest of this machine's own, or else the oldest.
            let first = |of: &dyn Fn(&Asker) -> bool| {
                lines.waiting.iter().position(|waiting| !waiting.is_aside && of(&waiting.asker))
            };
            let next = first(&is_own).or_else(|| first(&|_| true));
            let next = next.and_then(|at| lines.waiting.remove(at));
            lines.turn = next.as_ref().map(|next| next.ticket);
            next
        } else {
            lines.waiting.retain(|waiting| waiting.ticket != ticket);
            None
        };
        drop(lines);
        if let Some(waker) = next.and_then(|next| next.waker) {
            waker.wake();
        }
    }

    /// Nothing panics while it holds the lock, so the lines are sound.
    fn lock(&self) -> MutexGuard<'_, Lines> {
        self.0.lines.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn is_own(asker: &Asker) -> bool {
    *asker == Asker::You
}

impl Lines {
    /// What there is `beside` one that is aside.
    fn standing(&self, beside: Option<Ticket>) -> Standing {
        if self.turn.is_some() {
            Standing::Busy
        } else if self.waiting.iter().any(|waiting| Some(waiting.ticket) != beside) {
            Standing::Kept
        } else {
            Standing::Free
        }
    }
}

impl Place {
    /// How the engine stands for this one, which is aside.
    pub fn standing(&self) -> Standing {
        self.queue.lock().standing(Some(self.ticket))
    }

    /// It waits like the others from now on, in the order in which it entered. If the engine is
    /// free, it has the turn at once. Does nothing to one that is not aside.
    pub fn back(&self) {
        let mut lines = self.queue.lock();
        let at = lines.waiting.iter().position(|waiting| waiting.ticket == self.ticket);
        let Some(at) = at else { return };
        if lines.turn.is_none() {
            lines.waiting.remove(at);
            lines.turn = Some(self.ticket);
        } else {
            lines.waiting[at].is_aside = false;
        }
    }

    /// Waits for its turn, which does not come while it is aside. The order within a line is that of
    /// entering.
    pub async fn turn(self) -> Turn {
        poll_fn(|cx| self.poll_turn(cx)).await;
        Turn { _place: self }
    }

    fn poll_turn(&self, cx: &mut Context<'_>) -> Poll<()> {
        let mut lines = self.queue.lock();
        if lines.turn == Some(self.ticket) {
            return Poll::Ready(());
        }
        let mut waiting = lines.waiting.iter_mut();
        if let Some(waiting) = waiting.find(|waiting| waiting.ticket == self.ticket) {
            waiting.waker = Some(cx.waker().clone());
        }
        Poll::Pending
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.queue.leave(self.ticket);
    }
}

#[cfg(test)]
mod tests {
    use std::pin::{Pin, pin};
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::task::Wake;

    use mesh_net::PeerId;

    use super::*;
    use crate::engines::{Address, Kind};

    const YOU: Asker = Asker::You;

    fn member(number: u8) -> Asker {
        // The shortest ids there are: a number in place of a key.
        Asker::Member(PeerId::from_bytes(&[0, 1, number]).unwrap())
    }

    fn poll<T>(future: Pin<&mut impl Future<Output = T>>) -> Poll<T> {
        future.poll(&mut Context::from_waker(Waker::noop()))
    }

    fn is_busy(queue: &Queue) -> bool {
        queue.standing() == Standing::Busy
    }

    /// The turn of a request that enters while the engine is free.
    fn starts(queue: &Queue, asker: Asker) -> Turn {
        let Poll::Ready(turn) = poll(pin!(queue.enter(&asker).unwrap().turn())) else {
            panic!("nobody is before it")
        };
        turn
    }

    /// Lets `waiting` run one after the other, and returns their names in the order of their turns.
    fn order_of(turn: Turn, waiting: Vec<(&'static str, Place)>) -> Vec<&'static str> {
        let mut waiting: Vec<_> =
            waiting.into_iter().map(|(name, place)| (name, Box::pin(place.turn()))).collect();
        let mut order = Vec::new();
        let mut running = Some(turn);
        while !waiting.is_empty() {
            assert!(waiting.iter_mut().all(|(_, place)| poll(place.as_mut()).is_pending()));
            drop(running.take());
            let mut started = Vec::new();
            for (at, (name, place)) in waiting.iter_mut().enumerate() {
                if let Poll::Ready(turn) = poll(place.as_mut()) {
                    started.push((at, *name, turn));
                }
            }
            assert_eq!(started.len(), 1, "one at a time, after {order:?}");
            let (at, name, turn) = started.pop().unwrap();
            order.push(name);
            running = Some(turn);
            drop(waiting.remove(at));
        }
        order
    }

    #[test]
    fn turns_come_in_order_and_one_at_a_time() {
        let queue = Queue::new(2, 0, 0);
        let mut first = pin!(queue.enter(&YOU).unwrap().turn());
        let mut second = pin!(queue.enter(&YOU).unwrap().turn());
        let mut third = pin!(queue.enter(&YOU).unwrap().turn());
        let Poll::Ready(turn) = poll(first.as_mut()) else { panic!("nobody is before it") };
        assert!(poll(second.as_mut()).is_pending());
        assert!(poll(third.as_mut()).is_pending());

        drop(turn);
        assert!(poll(third.as_mut()).is_pending(), "it is not its turn");
        let Poll::Ready(turn) = poll(second.as_mut()) else { panic!("its turn has come") };
        assert!(poll(third.as_mut()).is_pending());
        drop(turn);
        assert!(poll(third.as_mut()).is_ready());
    }

    #[test]
    fn one_more_than_may_wait_is_refused_until_there_is_room() {
        let queue = Queue::new(1, 0, 0);
        let mut first = pin!(queue.enter(&YOU).unwrap().turn());
        let turn = poll(first.as_mut());
        let waiting = queue.enter(&YOU).unwrap();
        assert!(queue.enter(&YOU).is_none());
        drop(waiting);
        let _waiting = queue.enter(&YOU).unwrap();
        assert!(queue.enter(&YOU).is_none());
        drop(turn);
        assert!(queue.enter(&YOU).is_some());
    }

    #[test]
    fn one_that_leaves_does_not_hold_up_the_next() {
        let queue = Queue::new(2, 0, 0);
        let mut first = pin!(queue.enter(&YOU).unwrap().turn());
        let turn = poll(first.as_mut());
        let mut leaves = Box::pin(queue.enter(&YOU).unwrap().turn());
        let mut stays = pin!(queue.enter(&YOU).unwrap().turn());
        assert!(poll(leaves.as_mut()).is_pending());
        assert!(poll(stays.as_mut()).is_pending());

        drop(turn); // it is given the turn, and leaves without having taken it
        drop(leaves);
        assert!(poll(stays.as_mut()).is_ready());
    }

    #[test]
    fn own_goes_before_members() {
        let queue = Queue::new(2, 2, 1);
        let turn = starts(&queue, member(1));
        let waiting = [("A", member(1)), ("B", member(2)), ("You", YOU)]
            .map(|(name, asker)| (name, queue.enter(&asker).unwrap()));
        assert_eq!(order_of(turn, waiting.into()), ["You", "A", "B"]);
    }

    #[test]
    fn first_come_first_served_within_a_line() {
        let queue = Queue::new(3, 4, 2);
        let turn = starts(&queue, YOU);
        let waiting = [
            ("A1", member(1)),
            ("You1", YOU),
            ("B1", member(2)),
            ("A2", member(1)),
            ("You2", YOU),
            ("B2", member(2)),
            ("You3", YOU),
        ]
        .map(|(name, asker)| (name, queue.enter(&asker).unwrap()));
        // The order is that of entering, whoever asks for its turn first.
        let waiting = waiting.into_iter().rev().collect();
        assert_eq!(order_of(turn, waiting), ["You1", "You2", "You3", "A1", "B1", "A2", "B2"]);
    }

    #[test]
    fn a_fifth_of_one_member_and_a_seventeenth_of_all_are_refused() {
        let queue = Queue::new(32, 16, 4);
        let _turn = starts(&queue, member(1)); // takes none of its four places
        let mut waiting = Vec::new();
        for number in 1..=4 {
            for _ in 0..4 {
                waiting.push(queue.enter(&member(number)).expect("a place"));
            }
            assert!(queue.enter(&member(number)).is_none(), "a fifth of {number}");
        }
        assert!(queue.enter(&member(5)).is_none(), "a seventeenth of all");
        let _own = queue.enter(&YOU).expect("a place of your own");

        // One that leaves makes room: for its member, and for anyone but the other three.
        waiting.remove(0);
        for number in 2..=4 {
            assert!(queue.enter(&member(number)).is_none(), "a fifth of {number}");
        }
        waiting.push(queue.enter(&member(1)).expect("room for its member"));
        waiting.remove(0);
        waiting.push(queue.enter(&member(5)).expect("room for another"));
        assert!(queue.enter(&member(1)).is_none());
    }

    #[test]
    fn members_do_not_take_own_places() {
        let queue = Queue::new(2, 2, 2);
        let _turn = starts(&queue, member(1));
        let _members = [1, 2].map(|number| queue.enter(&member(number)).expect("a place"));
        assert!(queue.enter(&member(3)).is_none());
        let _own = [(); 2].map(|()| queue.enter(&YOU).expect("a place of your own"));
        assert!(queue.enter(&YOU).is_none());
    }

    #[test]
    fn own_ones_do_not_take_members_places() {
        let queue = Queue::new(2, 2, 2);
        let _turn = starts(&queue, YOU);
        let _own = [(); 2].map(|()| queue.enter(&YOU).expect("a place of your own"));
        assert!(queue.enter(&YOU).is_none());
        let _members = [1, 2].map(|number| queue.enter(&member(number)).expect("a place"));
        assert!(queue.enter(&member(3)).is_none());
    }

    #[test]
    fn one_that_can_start_at_once_is_never_refused() {
        let queue = Queue::new(0, 0, 0);
        for asker in [YOU, member(1), YOU] {
            let turn = starts(&queue, asker);
            assert!(queue.enter(&YOU).is_none());
            assert!(queue.enter(&member(1)).is_none());
            drop(turn);
        }
    }

    #[test]
    fn it_is_busy_while_somebody_has_the_turn() {
        let queue = Queue::new(2, 2, 2);
        assert!(!is_busy(&queue));
        for asker in [YOU, member(1)] {
            let turn = starts(&queue, asker);
            assert!(is_busy(&queue));
            drop(turn);
            assert!(!is_busy(&queue));
        }
        // Also if it has yet to take it, but not if all that wait are aside.
        let place = queue.enter(&YOU).unwrap();
        assert!(is_busy(&queue));
        let _aside = queue.enter_aside(&YOU).unwrap();
        drop(place);
        assert_eq!(queue.standing(), Standing::Kept);
    }

    #[test]
    fn an_engine_is_free_if_nobody_else_is_there() {
        let queue = Queue::new(2, 0, 0);
        assert_eq!(queue.standing(), Standing::Free);
        let one = queue.enter_aside(&YOU).unwrap();
        // Its own place is in the way of others only.
        assert_eq!((queue.standing(), one.standing()), (Standing::Kept, Standing::Free));
        let other = queue.enter_aside(&YOU).unwrap();
        assert_eq!((one.standing(), other.standing()), (Standing::Kept, Standing::Kept));
        let turn = starts(&queue, YOU);
        assert_eq!((queue.standing(), one.standing()), (Standing::Busy, Standing::Busy));
        drop((turn, other));
        assert_eq!(one.standing(), Standing::Free);
        drop(one);
        assert_eq!(queue.standing(), Standing::Free);
    }

    #[test]
    fn each_engine_has_a_queue_that_goes_when_nobody_needs_it() {
        let [one, two] = [1, 2].map(EngineId);
        let engine = |id| ServedEngine {
            id,
            address: Address::here(1),
            key: None,
            kind: Kind::Other,
            models: Vec::new(),
        };
        let here = [one, two].map(engine);
        let queues = Queues::new(1, 0, 0);
        assert_eq!(queues.standing(one), Standing::Free);
        let turn = starts(&queues.of(one, &here), YOU);
        let waits = queues.of(one, &here).enter(&YOU).unwrap();
        assert!(queues.of(one, &here).enter(&YOU).is_none(), "one may wait at each");
        assert_eq!((queues.standing(one), queues.standing(two)), (Standing::Busy, Standing::Free));
        drop(starts(&queues.of(two, &here), YOU));
        let kept = || {
            let mut kept: Vec<_> = queues.lock().keys().map(|id| id.0).collect();
            kept.sort();
            kept
        };
        assert_eq!(kept(), [1, 2]);

        // It goes on for those that are there when its engine has gone.
        queues.of(two, &here[1..]);
        assert_eq!(kept(), [1, 2]);
        drop(turn);
        assert!(poll(pin!(waits.turn())).is_ready());
        queues.of(two, &here[1..]);
        assert_eq!(kept(), [2]);
    }

    #[test]
    fn others_pass_one_that_is_aside() {
        let queue = Queue::new(3, 1, 1);
        let turn = starts(&queue, YOU);
        let aside = queue.enter_aside(&YOU).unwrap();
        let waiting = [("You", YOU), ("A", member(1))]
            .map(|(name, asker)| (name, queue.enter(&asker).unwrap()));
        assert_eq!(order_of(turn, waiting.into()), ["You", "A"]);
        // The engine is free then, for whoever comes next.
        let mut aside = Box::pin(aside.turn());
        assert!(poll(aside.as_mut()).is_pending(), "it is aside");
        drop(starts(&queue, member(1)));
        drop(starts(&queue, YOU));
        assert!(poll(aside.as_mut()).is_pending());
    }

    /// The engine can have become free since it was asked whether it is.
    #[test]
    fn one_that_goes_aside_leaves_a_free_engine_to_others() {
        let queue = Queue::new(0, 0, 0);
        let aside = queue.enter_aside(&YOU).expect("nobody is before it");
        assert!(!is_busy(&queue));
        let turn = starts(&queue, member(1));
        aside.back();
        let mut aside = pin!(aside.turn());
        assert!(poll(aside.as_mut()).is_pending());
        drop(turn);
        assert!(poll(aside.as_mut()).is_ready());
    }

    #[test]
    fn one_that_comes_back_is_before_those_that_came_later() {
        let queue = Queue::new(4, 0, 0);
        let turn = starts(&queue, YOU);
        let first = queue.enter(&YOU).unwrap();
        let [one, other] = [(); 2].map(|()| queue.enter_aside(&YOU).unwrap());
        let last = queue.enter(&YOU).unwrap();
        // Among those that come back it does not matter who does first.
        other.back();
        one.back();
        one.back();
        let waiting = vec![("last", last), ("other", other), ("one", one), ("first", first)];
        assert_eq!(order_of(turn, waiting), ["first", "one", "other", "last"]);
    }

    #[test]
    fn one_that_comes_back_to_a_free_engine_has_the_turn() {
        let queue = Queue::new(3, 1, 1);
        let turn = starts(&queue, YOU);
        let [one, other] = [(); 2].map(|()| queue.enter_aside(&YOU).unwrap());
        drop(turn);
        one.back();
        assert!(is_busy(&queue));
        let own = queue.enter(&YOU).unwrap();
        let Poll::Ready(turn) = poll(pin!(one.turn())) else { panic!("nobody is before it") };
        other.back();
        assert_eq!(order_of(turn, vec![("own", own), ("other", other)]), ["other", "own"]);
        assert!(!is_busy(&queue));
    }

    #[test]
    fn one_that_comes_back_while_it_waits_is_woken() {
        let queue = Queue::new(2, 0, 0);
        for is_free in [false, true] {
            let mut turn = Some(starts(&queue, YOU));
            let aside = queue.enter_aside(&YOU).unwrap();
            if is_free {
                turn = None;
            }
            aside.back();
            let woken = Arc::<Woken>::default();
            let mut waits = Box::pin(aside.turn());
            let polled =
                waits.as_mut().poll(&mut Context::from_waker(&Waker::from(woken.clone())));
            assert_eq!(polled.is_ready(), is_free);
            drop(turn);
            assert_eq!(woken.0.load(SeqCst), usize::from(!is_free));
        }
    }

    #[test]
    fn aside_counts_towards_those_that_may_wait() {
        let queue = Queue::new(2, 1, 1);
        let turn = starts(&queue, YOU);
        let aside = queue.enter_aside(&YOU).unwrap();
        let waits = queue.enter(&YOU).unwrap();
        assert!(queue.enter(&YOU).is_none());
        assert!(queue.enter_aside(&YOU).is_none());
        let _member = queue.enter(&member(1)).expect("a place of its own");
        // Back or aside, it is one.
        aside.back();
        assert!(queue.enter(&YOU).is_none());
        drop(aside);
        let _aside = queue.enter_aside(&YOU).expect("room");
        assert!(queue.enter_aside(&YOU).is_none());
        drop((turn, waits));
    }

    #[test]
    fn an_aside_place_that_is_dropped_leaves_nothing() {
        let queue = Queue::new(1, 0, 0);
        for is_free in [false, true] {
            let turn = starts(&queue, YOU);
            let aside = queue.enter_aside(&YOU).unwrap();
            if is_free {
                drop(turn);
                drop(aside);
            } else {
                drop(aside);
                assert!(is_busy(&queue), "the turn is another's");
                drop(queue.enter(&YOU).expect("room"));
                drop(turn);
            }
            let lines = queue.lock();
            assert_eq!((lines.turn, lines.waiting.len()), (None, 0), "{is_free}");
        }
    }

    #[test]
    fn members_do_not_pass_an_own_one_that_is_back() {
        let queue = Queue::new(2, 2, 1);
        let turn = starts(&queue, member(3));
        let members = [("A", member(1)), ("B", member(2))]
            .map(|(name, asker)| (name, queue.enter(&asker).unwrap()));
        let aside = queue.enter_aside(&YOU).unwrap();
        aside.back();
        let waiting = members.into_iter().chain([("You", aside)]).collect();
        assert_eq!(order_of(turn, waiting), ["You", "A", "B"]);
    }

    /// Counts how often it is woken.
    #[derive(Default)]
    struct Woken(AtomicUsize);

    impl Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, SeqCst);
        }
    }

    #[test]
    fn a_place_given_up_while_waiting_wakes_nobody_twice() {
        let queue = Queue::new(2, 2, 2);
        let turn = starts(&queue, YOU);
        let woken: [Arc<Woken>; 4] = Default::default();
        let mut waiting = Vec::new();
        for (asker, woken) in [YOU, YOU, member(1), member(2)].iter().zip(&woken) {
            let mut place = Box::pin(queue.enter(asker).unwrap().turn());
            let waker = Waker::from(woken.clone());
            assert!(place.as_mut().poll(&mut Context::from_waker(&waker)).is_pending());
            waiting.push(Some(place));
        }
        let counts = || woken.each_ref().map(|woken| woken.0.load(SeqCst));

        drop(waiting[0].take()); // it only waited
        assert_eq!(counts(), [0, 0, 0, 0]);
        drop(turn);
        assert_eq!(counts(), [0, 1, 0, 0]);
        drop(waiting[1].take()); // it had been given the turn, which goes on to the next
        assert_eq!(counts(), [0, 1, 1, 0]);
        let mut third = waiting[2].take().unwrap();
        let turn = poll(third.as_mut());
        assert!(turn.is_ready());
        drop(third); // the turn is out of it, and stays
        assert_eq!(counts(), [0, 1, 1, 0]);
        drop(turn);
        assert_eq!(counts(), [0, 1, 1, 1]);
    }

    #[test]
    fn nothing_is_kept_of_those_that_have_gone() {
        let queue = Queue::new(1, 2, 1);
        let turn = starts(&queue, member(1));
        let waits = queue.enter(&member(2)).unwrap();
        let mut leaves = Box::pin(queue.enter(&member(3)).unwrap().turn());
        assert!(poll(leaves.as_mut()).is_pending());
        drop((leaves, turn, waits));
        let lines = queue.lock();
        assert_eq!((lines.turn, lines.waiting.len()), (None, 0));
    }
}
