//! Answers the members of this machine's networks. Each stream that one of them opens carries one
//! request in HTTP/1.1: for this machine's status, or for an answer of a model that is ready here.
//! There is nothing else for them, and nothing they ask leads to a third machine.

use std::cell::Cell;
use std::convert::Infallible;
use std::future::poll_fn;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::Poll;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode, Version, header};
use axum::response::{IntoResponse, Response};
use futures::stream::{BoxStream, StreamExt, unfold};
use mesh_net::PeerId;
use mesh_net::wire::{self, PeerStatus};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, sleep_until, timeout, timeout_at};

use super::answer::{AnswerBody, Pieces, Taken, figures_of_whole, is_event_stream};
use super::contract::{Figures, Outcome, OwnStatus, PeerStream, ServedEngine};
use super::gate::Kept;
use super::generate::{Answered, Refusal, Terms, generate_on, not_offered, work_on};
use super::outgoing::{Outgoing, renamed, told};
use super::queue::Turn;
use super::report::Report;
use super::server::{App, Limits, closing, not_found, serve_connection};
use super::socket::{Socket, Written};
use crate::engines::list_within;

/// How much of an engine's error is looked at, in bytes.
const ERROR_LIMIT: usize = 64 * 1024;

/// Answers on each stream that comes in. Dropping the future drops them all, with what is under
/// way on them.
pub async fn answer(mut incoming: BoxStream<'static, PeerStream>, app: App) {
    let places = Places::default();
    let mut open = JoinSet::new();
    loop {
        tokio::select! {
            stream = incoming.next() => {
                let Some(stream) = stream else { break };
                // One too many is dropped here.
                if let Some(place) = places.take(stream.peer, &app.limits) {
                    open.spawn(answer_one(place, stream, app.clone()));
                }
            }
            Some(_) = open.join_next() => {}
        }
    }
    // No more can come. Those that are open have their own end.
    while open.join_next().await.is_some() {}
}

/// Whose streams are open: each member once for each of its streams. Clones share it.
#[derive(Clone, Default)]
struct Places(Arc<Mutex<Vec<PeerId>>>);

/// Counts one stream until it is dropped.
struct Place {
    places: Places,
    peer: PeerId,
}

impl Places {
    fn take(&self, peer: PeerId, limits: &Limits) -> Option<Place> {
        self.with(|open| {
            let of_peer = open.iter().filter(|other| **other == peer).count();
            let has_room =
                open.len() < limits.members_streams && of_peer < limits.one_member_streams;
            has_room.then(|| {
                open.push(peer);
                Place { places: self.clone(), peer }
            })
        })
    }

    /// Nothing panics while it holds the lock, so the list is sound.
    fn with<T>(&self, change: impl FnOnce(&mut Vec<PeerId>) -> T) -> T {
        change(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.places.with(|open| {
            if let Some(at) = open.iter().position(|peer| *peer == self.peer) {
                open.swap_remove(at);
            }
        });
    }
}

/// What a member can ask for.
enum Asked {
    Status,
    Answer,
    Nothing,
}

impl Asked {
    fn of(request: &Request) -> Self {
        // To an older version an answer without a length could only be ended by closing, and one
        // that was cut off would look whole.
        if request.version() != Version::HTTP_11 {
            return Self::Nothing;
        }
        match (request.method(), request.uri().path()) {
            (&Method::GET, wire::STATUS_PATH) => Self::Status,
            (&Method::POST, path) if wire::GENERATION_PATHS.contains(&path) => Self::Answer,
            _ => Self::Nothing,
        }
    }
}

/// Answers the one request of a stream, then closes it.
async fn answer_one(place: Place, stream: PeerStream, app: App) {
    let PeerStream { peer, io, hold } = stream;
    let (limits, hold) = (app.limits, Cell::new(Some(hold)));
    // The pass of the request that was answered is kept here until the stream is over and the
    // member has closed its end.
    let kept = Kept::default();
    let answer = {
        let kept = kept.clone();
        move |mut request: Request| {
            let asked = Asked::of(&request);
            // At once: until then a better connection can take the place of the one that carries
            // this. The status is only asked for again on that one.
            if let Asked::Answer = asked
                && let Some(hold) = hold.take()
            {
                hold();
            }
            request.extensions_mut().insert(kept.clone());
            let app = app.clone();
            async move {
                let answer = match asked {
                    Asked::Status => status(&app.own, &request),
                    Asked::Answer => {
                        let named = named_model(request.headers());
                        generate_on(Terms::Member { peer, named }, app, request).await
                    }
                    Asked::Nothing => not_found(request).await,
                };
                Ok::<_, Infallible>(closing(answer))
            }
        }
    };
    let socket = Socket::new(io, limits.write_stall, limits.drain);
    let socket = socket.for_one_request(limits.member_stall);
    let watcher = socket.clone();
    serve_connection(socket, limits, answer, None).await;
    drop(place);
    // The stream ends here, but `mesh-net` keeps the connection that an accepter held for
    // `ACCEPTER_LINGERS` after that, so what was sent may still be on its way to the member. If
    // the member has not closed its end, hold the pass that long.
    let still_on_its_way =
        kept.holds() && watcher.is_shutting_down() && !watcher.has_ended();
    drop(watcher);
    if still_on_its_way {
        let linger = limits.linger_after_drain;
        tokio::spawn(async move {
            sleep(linger).await;
            drop(kept);
        });
    } else {
        drop(kept);
    }
}

/// The model that is to answer, if the request names one by a name that can be read.
fn named_model(headers: &HeaderMap) -> Option<String> {
    let mut values = headers.get_all(wire::MODEL_HEADER).iter();
    let (Some(value), None) = (values.next(), values.next()) else { return None };
    let name = str::from_utf8(value.as_bytes()).ok()?.trim();
    (!name.is_empty()).then(|| name.into())
}

/// Asks the engine once more whether it has the model `id` loaded: a request for one that it has
/// not could make it load that. What it says is not for the table: whoever follows the engine sees
/// to that. `named`: how the member asks for it. `within`: how long this may take in all.
pub async fn look_again(
    engine: &ServedEngine,
    id: &str,
    named: &str,
    here: &[ServedEngine],
    within: Duration,
) -> Result<(), Refusal> {
    // Its own limit does not count the time to connect.
    let listed = list_within(&engine.address, engine.key.as_ref(), Some(engine.kind), within);
    let Ok(Ok((_, models))) = timeout(within, listed).await else {
        return Err(told(StatusCode::SERVICE_UNAVAILABLE, b""));
    };
    if models.iter().any(|model| model.id == id && model.is_offered()) {
        return Ok(());
    }
    let mut now = here.to_vec();
    if let Some(engine) = now.iter_mut().find(|other| other.id == engine.id) {
        engine.models = models;
    }
    Err(not_offered(&now, named))
}

/// The answer to a member, made from that of the engine: the model's text, and nothing about this
/// computer. `name`: what everybody calls the model. If the member leaves, these are
/// dropped from the last to the first: the turn goes on after the rest.
pub async fn answer_member(
    turn: Turn,
    report: Report,
    written: Written,
    name: &str,
    limits: &Limits,
    (head, mut pieces): Answered<TcpStream>,
) -> Response {
    let answer = if head.status != StatusCode::OK {
        let mut text = Vec::new();
        // What came by then has to do: the engine is not free before.
        timeout(limits.error_text, pieces.read(&mut text, ERROR_LIMIT)).await.ok();
        Err(told(head.status, &text))
    } else if head.headers.contains_key(header::CONTENT_ENCODING) {
        // Nobody has asked for one, and what it holds cannot be seen.
        Err(told(head.status, b""))
    } else if is_event_stream(&head.headers) {
        let taken = Some(Taken::Turn { _turn: turn });
        let body =
            AnswerBody::new(pieces, head.status, &head.headers, written, report, taken);
        let body = Body::new(body.through(Outgoing::of_stream(name)));
        return ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response();
    } else {
        whole_answer(&mut pieces, name, limits.member_answer).await
    };
    // Whoever answers is let go, the request has its end, and then the turn goes to the next.
    drop(pieces);
    match answer {
        Ok((answer, figures)) => {
            report.ended(Outcome::Done, figures);
            ([(header::CONTENT_TYPE, "application/json")], answer).into_response()
        }
        Err(refusal) => {
            report.ended(Outcome::Failed { status: refusal.status.as_u16() }, None);
            refusal.answer()
        }
    }
}

/// An answer that is not streamed, as a member gets it, with the engine's figures.
async fn whole_answer(
    pieces: &mut Pieces<TcpStream>,
    name: &str,
    most: usize,
) -> Result<(Vec<u8>, Option<Figures>), Refusal> {
    let mut answer = Vec::new();
    if !pieces.read(&mut answer, most).await {
        return Err(told(StatusCode::OK, b""));
    }
    let name = name.to_string();
    work_on(answer.len(), move || match renamed(&answer, &name) {
        Some(renamed) => Ok((renamed, figures_of_whole(&answer))),
        None => Err(told(StatusCode::OK, &answer)),
    })
    .await
}

/// This machine's status, and each later one, for as long as the member stays.
fn status(own: &OwnStatus, request: &Request) -> Response {
    let written = request.extensions().get::<Written>().cloned().unwrap_or_default();
    let lines = Lines { status: own.watch(), written, last: None };
    let lines = unfold(lines, |mut lines| async {
        let line = lines.next().await?;
        Some((Ok::<_, Infallible>(line), lines))
    });
    let kind = [(header::CONTENT_TYPE, "application/x-ndjson")];
    (kind, Body::from_stream(lines)).into_response()
}

/// Makes the lines of a status stream.
struct Lines {
    status: watch::Receiver<PeerStatus>,
    written: Written,
    /// When the last line was made, and how often everything had been written by then.
    last: Option<(Instant, u64)>,
}

impl Lines {
    /// The next line, once it is time for it. Never ends while the proxy runs.
    async fn next(&mut self) -> Option<Bytes> {
        if let Some((at, before)) = self.last {
            // Hyper would gather lines for a member that does not read them. Nobody has to be
            // woken for this: hyper asks again whenever it has written everything.
            let is_written = || self.written.count() > before;
            poll_fn(|_| if is_written() { Poll::Ready(()) } else { Poll::Pending }).await;
            sleep_until(at + wire::STATUS_GAP).await;
            if let Ok(Err(_)) = timeout_at(at + wire::STATUS_EVERY, self.status.changed()).await {
                return None;
            }
        }
        let mut status = self.status.borrow_and_update().clone();
        if !status.sharing {
            status.models.clear();
        }
        self.last = Some((Instant::now(), self.written.count()));
        Some(status.to_line().into())
    }
}
