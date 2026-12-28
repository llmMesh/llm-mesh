//! The way to the members of this machine's networks: keeps a status stream open to each, and knows
//! from what comes on them who could answer a request now.

use std::collections::HashMap;
use std::convert::Infallible;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use futures::FutureExt;
use futures::future::BoxFuture;
use hyper::client::conn::http1;
use mesh_net::PeerId;
use mesh_net::wire::{self, PeerModel, PeerStatus, StatusLines};
use tokio::sync::Notify;
use tokio::time::{Instant, sleep, sleep_until, timeout, timeout_at};

use super::answer::Pieces;
use super::choose::{Offer, can_be_asked_for};
use super::contract::{Member, MembersCell, NewsSink, NotReached, PeerNews, Peers};
use super::generate::ask_by;
use super::socket::{GivesWay, Io};

/// How long after its end a status stream is opened again. Each time that no status came the wait is
/// twice as long, up to the longest.
const FIRST_WAIT: Duration = Duration::from_secs(2);
const LONGEST_WAIT: Duration = Duration::from_secs(30);
/// For how long a member that has failed a request comes last.
const FAILED_FOR: Duration = Duration::from_secs(30);
/// The most that is read of a status stream at once, in bytes. The head of the answer has to fit in
/// it, and two of the longest lines do.
const STATUS_BUFFER: usize = 128 * 1024;

/// The link that there is now, if there is one. Clones share it.
#[derive(Clone, Default)]
pub struct LinkCell(Arc<Mutex<Option<Arc<Link>>>>);

impl LinkCell {
    pub fn set(&self, link: Option<Arc<Link>>) {
        *self.lock() = link;
    }

    pub fn get(&self) -> Option<Arc<Link>> {
        self.lock().clone()
    }

    /// The value is replaced whole, so it is sound even if a holder of the lock panicked.
    fn lock(&self) -> MutexGuard<'_, Option<Arc<Link>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The networks, and what their members have said since this link to them was made.
pub struct Link {
    peers: Arc<dyn Peers>,
    known: Mutex<Known>,
}

#[derive(Default)]
struct Known {
    /// Of members only: one that leaves is forgotten.
    heard: HashMap<PeerId, Heard>,
    /// When each of them last failed a request. A new status does not change that.
    failed: HashMap<PeerId, Instant>,
    /// The number of the newest status, whoever sent it.
    last_number: u64,
}

/// The newest status of a member.
struct Heard {
    status: PeerStatus,
    at: Instant,
    /// Never given twice.
    number: u64,
    /// Requests that it was chosen for since then, and that have not ended.
    sent: u32,
}

impl Link {
    pub fn new(peers: Arc<dyn Peers>) -> Self {
        Self { peers, known: Mutex::default() }
    }

    /// What those of `members` have that could answer a request now.
    pub fn offers(&self, members: &[Member]) -> Vec<Offer> {
        let known = self.lock();
        let of_member = |member: &Member| {
            let failed = known.failed.get(&member.peer);
            let has_failed = failed.is_some_and(|at| at.elapsed() < FAILED_FOR);
            let heard = known.heard.get(&member.peer);
            heard.map(|heard| heard.offers(member, has_failed)).unwrap_or_default()
        };
        members.iter().flat_map(of_member).collect()
    }

    /// Counts a request that `peer` has been chosen for.
    pub fn send_to(self: Arc<Self>, peer: PeerId) -> Sent {
        let after = self.lock().heard.get_mut(&peer).map(|heard| {
            heard.sent += 1;
            heard.number
        });
        Sent { link: self, peer, after }
    }

    /// `peer` has failed a request just now.
    pub fn mark_failed(&self, peer: PeerId) {
        let mut known = self.lock();
        // It may have left since it was asked, and be forgotten.
        if known.heard.contains_key(&peer) {
            known.failed.insert(peer, Instant::now());
        }
    }

    fn hear(&self, peer: PeerId, status: PeerStatus, at: Instant) {
        let mut known = self.lock();
        known.last_number += 1;
        let number = known.last_number;
        known.heard.insert(peer, Heard { status, at, number, sent: 0 });
    }

    fn forget_all_but(&self, members: &[Member]) {
        let mut known = self.lock();
        known.heard.retain(|peer, _| is_in(members, peer));
        known.failed.retain(|peer, _| is_in(members, peer));
    }

    /// Nothing panics while it holds the lock, so what is known is sound.
    fn lock(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn is_in(members: &[Member], peer: &PeerId) -> bool {
    members.iter().any(|member| member.peer == *peer)
}

impl Heard {
    /// One for each model. None if the member that said this could not answer now.
    fn offers(&self, member: &Member, failed: bool) -> Vec<Offer> {
        let is_stale = self.at.elapsed() > wire::STATUS_STALE;
        if !self.status.sharing || !member.direct || is_stale {
            return Vec::new();
        }
        let offer = |model: &PeerModel| Offer {
            peer: member.peer,
            model: model.name.clone(),
            // Which engine has what was sent, it has yet to say.
            load: model.running.saturating_add(model.waiting).saturating_add(self.sent),
            rtt: member.rtt,
            failed,
        };
        let models = self.status.models.iter();
        models.filter(|model| can_be_asked_for(&model.name)).map(offer).collect()
    }
}

/// A request that a member was chosen for. Until this is dropped, or the member says how busy it is
/// after it was chosen, it counts as one more that keeps it busy.
pub struct Sent {
    link: Arc<Link>,
    peer: PeerId,
    /// The number of its newest status when it was chosen.
    after: Option<u64>,
}

impl Sent {
    pub fn peer(&self) -> PeerId {
        self.peer
    }

    /// The member has failed the request just now.
    pub fn mark_failed(&self) {
        self.link.mark_failed(self.peer);
    }

    /// Opens the stream for the request.
    pub async fn open(&self) -> Result<GivesWay<Box<dyn Io>>, NotReached> {
        self.link.peers.open(self.peer, true).await.map(GivesWay::new)
    }
}

impl Drop for Sent {
    fn drop(&mut self) {
        if let Some(heard) = self.link.lock().heard.get_mut(&self.peer)
            && Some(heard.number) == self.after
        {
            heard.sent -= 1;
        }
    }
}

/// A member whose statuses are heard.
struct Followed {
    direct: bool,
    /// Told when there is a direct connection where there was none.
    better: Arc<Notify>,
    hearing: BoxFuture<'static, Infallible>,
}

/// Hears the statuses of all members, whoever they are at the time. Dropping the future closes the
/// streams.
pub async fn keep(link: Arc<Link>, members: MembersCell, news: NewsSink) {
    let mut changes = members.watch();
    let mut followed: HashMap<PeerId, Followed> = HashMap::new();
    loop {
        // A copy, so that no lock is held while the core is told that one has gone.
        let now = changes.borrow_and_update().clone();
        link.forget_all_but(&now);
        followed.retain(|peer, _| is_in(&now, peer));
        for Member { peer, direct, .. } in now {
            let one = followed.entry(peer).or_insert_with(|| {
                let better = Arc::new(Notify::new());
                let hearing = follow(link.clone(), peer, news.clone(), better.clone()).boxed();
                Followed { direct, better, hearing }
            });
            if direct && !one.direct {
                one.better.notify_one();
            }
            one.direct = direct;
        }
        let mut change = pin!(changes.changed());
        poll_fn(|cx| {
            // None of these ever ends.
            for one in followed.values_mut() {
                let _ = one.hearing.poll_unpin(cx);
            }
            change.as_mut().poll(cx)
        })
        .await
        .expect("the other end is here");
    }
}

/// Hears one member's statuses for as long as it is one, on one stream after the other.
async fn follow(
    link: Arc<Link>,
    peer: PeerId,
    news: NewsSink,
    better: Arc<Notify>,
) -> Infallible {
    let mut wait = FIRST_WAIT;
    loop {
        if hear(&link, peer, &news).await {
            wait = FIRST_WAIT;
        }
        // A better connection counts too if it came while the last stream was there: that one was
        // closed for it.
        tokio::select! {
            () = better.notified() => {}
            () = sleep(wait) => {}
        }
        wait = (wait * 2).min(LONGEST_WAIT);
    }
}

/// Hears a member's statuses until their stream ends, or until none has come for too long. Returns
/// whether there was one.
async fn hear(link: &Link, peer: PeerId, news: &NewsSink) -> bool {
    let Ok(Ok(stream)) = timeout(wire::STATUS_STALE, link.peers.open(peer, false)).await else {
        return false;
    };
    let _silent = SilentAtTheEnd { peer, news };
    let mut last = Instant::now();
    let mut has_heard = false;
    let begin = Statuses::begin(GivesWay::new(stream));
    let Ok(Some(mut statuses)) = timeout(wire::STATUS_STALE, begin).await else { return false };
    while let Ok(Some(status)) = timeout_at(last + wire::STATUS_STALE, statuses.next()).await {
        last = Instant::now();
        has_heard = true;
        link.hear(peer, status.clone(), last);
        news(PeerNews::Status { peer, status, at: last.into_std() });
        // Until then nothing is read, so one that sends without end is kept waiting.
        sleep_until(last + wire::STATUS_GAP).await;
    }
    has_heard
}

/// Tells the core that a status stream has ended, however that came about.
struct SilentAtTheEnd<'a> {
    peer: PeerId,
    news: &'a NewsSink,
}

impl Drop for SilentAtTheEnd<'_> {
    fn drop(&mut self) {
        (self.news)(PeerNews::Silent { peer: self.peer });
    }
}

/// A status stream that has begun. It is read only while the next status is asked for.
struct Statuses<S: Io> {
    pieces: Pieces<S>,
    lines: StatusLines,
    has_ended: bool,
}

impl<S: Io> Statuses<S> {
    /// Asks for the statuses. `None` if there will be none.
    async fn begin(stream: S) -> Option<Self> {
        let request = Request::get(wire::STATUS_PATH).body(Body::empty()).ok()?;
        let mut http = http1::Builder::new();
        http.max_buf_size(STATUS_BUFFER);
        let (head, pieces) = ask_by(&http, stream, request).await.ok()?;
        let lines = StatusLines::default();
        (head.status == StatusCode::OK).then_some(Self { pieces, lines, has_ended: false })
    }

    /// The newest status of those that have come, once there is one. `None` at the end.
    async fn next(&mut self) -> Option<PeerStatus> {
        poll_fn(|cx| self.poll_next(cx)).await
    }

    /// Reads all that is there. That is not without end, for the stream gives way.
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<PeerStatus>> {
        let mut newest = None;
        while !self.has_ended {
            match self.pieces.poll_next(cx) {
                Poll::Ready(Some(Ok(piece))) => match self.lines.push(&piece) {
                    Ok(mut statuses) => newest = statuses.pop().or(newest),
                    // What it said before that is not believed either.
                    Err(_) => return Poll::Ready(None),
                },
                Poll::Ready(Some(Err(_)) | None) => self.has_ended = true,
                Poll::Pending if newest.is_none() => return Poll::Pending,
                Poll::Pending => break,
            }
        }
        Poll::Ready(newest)
    }
}
