//! `answer`: a member that says it has a model, and answers with a fixed text. The peer protocol from
//! the side that is asked, as far as a machine that has the model has to know it: names, headers and
//! limits are those of `wire`.

use std::cell::Cell;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::fmt;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Body, Bytes, Frame, Incoming as RequestBody};
use hyper::header::{CONTENT_TYPE, HeaderMap, HeaderValue, RETRY_AFTER};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode, Version};
use hyper_util::rt::{TokioIo, TokioTimer};
use mesh_net::wire::{self, PeerModel, PeerStatus};
use mesh_net::{Holder, Incoming, MemberStream, PeerId};
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::value::RawValue;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, sleep_until, timeout, timeout_at};

use crate::report::{Lines, Report, quoted};
use crate::session::Session;

/// The one path that is answered. The others that a machine with a model has want answers of other
/// shapes.
pub const CHAT: &str = wire::GENERATION_PATHS[0];

/// Requests that wait while one is answered. One more is refused.
const MOST_WAITING: u32 = 4;
/// Streams that are open at once, and how many of those may be one member's.
const MOST_STREAMS: usize = 64;
const MOST_OF_ONE: usize = 8;
/// What all requests that are being read may take, in bytes: four of the longest.
const MAX_BODIES: usize = 4 * wire::MAX_BODY;
/// How long a request may take to arrive whole.
const BODY_WITHIN: Duration = Duration::from_secs(120);
/// How long an asker may take none of the answer before it loses its turn.
const STALL: Duration = Duration::from_secs(60);
/// Between two pieces.
const GAP: Duration = Duration::from_millis(50);
const SLOW_GAP: Duration = Duration::from_secs(1);

/// What to answer for.
#[derive(Debug)]
pub struct Answer {
    pub model: String,
    /// One piece a second, for a minute.
    pub slow: bool,
}

/// The fixed text, as it is sent.
pub fn pieces(slow: bool) -> Vec<String> {
    if slow {
        return (1..=60).map(|number| format!("{number} ")).collect();
    }
    let text = "This is the fixed answer of a “probe”:\nno model has written it.";
    text.split_inclusive(' ').map(String::from).collect()
}

/// Answers until it is told to stop. Returns whether that was why it stopped.
pub fn run(session: &Session, report: &mut Report, answer: Answer) -> bool {
    let desk = Desk::new(session.name, Some(answer), session.lines);
    let incoming = session.node.take_incoming();
    let work = || async { desk.serve(incoming.expect("nobody else takes them")).await };
    let (reason, _) = session.beside(report, work);
    matches!(reason, "signal" | "hold")
}

type Reply = Response<UnsyncBoxBody<Bytes, Infallible>>;

/// What this end has for the members of its network.
pub struct Desk {
    /// `None` if it only has a status, and answers nobody.
    offer: Option<Answer>,
    status: watch::Sender<PeerStatus>,
    /// One is answered at a time, in the order in which they came.
    turn: Arc<Semaphore>,
    /// One permit for each byte that a request may still take.
    room: Semaphore,
    /// Those that have been told a status.
    told: watch::Sender<HashSet<PeerId>>,
    lines: Lines,
    /// It is told to stop: nobody has left who is still here.
    stops: AtomicBool,
}

impl Desk {
    pub fn new(name: &str, offer: Option<Answer>, lines: &Lines) -> Arc<Self> {
        let model = offer.as_ref().map(|offer| PeerModel {
            name: offer.model.clone(),
            running: 0,
            waiting: 0,
            tokens_per_sec: None,
        });
        let status = PeerStatus {
            name: name.into(),
            sharing: offer.is_some(),
            models: model.into_iter().collect(),
            running: 0,
            waiting: 0,
        };
        Arc::new(Self {
            offer,
            status: watch::Sender::new(status),
            turn: Arc::new(Semaphore::new(1)),
            room: Semaphore::new(MAX_BODIES),
            told: watch::Sender::default(),
            lines: lines.clone(),
            stops: AtomicBool::new(false),
        })
    }

    /// Answers on each stream that comes in. Returns when the node has ended.
    pub async fn serve(self: &Arc<Self>, mut incoming: Incoming) {
        /// Dropped before the streams are.
        struct Stops<'a>(&'a Desk);

        impl Drop for Stops<'_> {
            fn drop(&mut self) {
                self.0.stops.store(true, Ordering::Relaxed);
            }
        }

        let mut open = JoinSet::new();
        // Of each member that has a stream open, how many.
        let mut of_member = HashMap::<PeerId, usize>::new();
        let _stops = Stops(self);
        loop {
            tokio::select! {
                stream = incoming.next() => {
                    let Some(stream) = stream else { return };
                    let peer = stream.peer();
                    let own = of_member.get(&peer).copied().unwrap_or(0);
                    // One too many is dropped here.
                    if open.len() < MOST_STREAMS && own < MOST_OF_ONE {
                        of_member.insert(peer, own + 1);
                        let served = serve_one(stream, self.clone());
                        open.spawn(async move {
                            served.await;
                            peer
                        });
                    }
                }
                Some(ended) = open.join_next() => {
                    // One that panicked keeps its place.
                    if let Ok(peer) = ended
                        && let Entry::Occupied(mut own) = of_member.entry(peer)
                    {
                        *own.get_mut() -= 1;
                        if *own.get() == 0 {
                            own.remove();
                        }
                    }
                }
            }
        }
    }

    /// Counts a request that comes, begins or ends. `change` returns whether it changed
    /// anything, and so does this. There is one model at most, so every request is for it.
    fn count(&self, change: impl FnOnce(&mut PeerStatus) -> bool) -> bool {
        self.status.send_if_modified(|status| {
            let has_changed = change(status);
            for model in &mut status.models {
                (model.running, model.waiting) = (status.running, status.waiting);
            }
            has_changed
        })
    }

    /// Returns once `peer` has been told a status.
    pub async fn has_told(&self, peer: PeerId) {
        let mut told = self.told.subscribe();
        // Fails only without a sender, and that is here.
        let _ = told.wait_for(|told| told.contains(&peer)).await;
    }

    /// `cut` is told if the stream is to end although the answer has not.
    async fn reply(
        self: Arc<Self>,
        peer: PeerId,
        request: Request<RequestBody>,
        cut: Arc<Notify>,
    ) -> Reply {
        // For an older version, an answer without a length would look whole when it is cut off.
        let is_known = request.version() == Version::HTTP_11;
        let answered = match (request.method(), request.uri().path()) {
            (&Method::GET, wire::STATUS_PATH) if is_known => return self.tell_status(peer),
            (&Method::POST, CHAT) if is_known => self.clone().chat(peer, request, cut).await,
            _ => Err(NOT_FOUND),
        };
        answered.unwrap_or_else(|refusal| {
            let status = refusal.status.as_u16();
            let what = format!("REFUSED status={status} peer={peer}");
            self.lines.say(&what);
            refusal.reply()
        })
    }

    /// A line at once, one for each change, and one now and then without a change.
    fn tell_status(self: Arc<Self>, peer: PeerId) -> Reply {
        let (sender, lines) = mpsc::channel(1);
        let mut status = self.status.subscribe();
        tokio::spawn(async move {
            loop {
                let line = status.borrow_and_update().to_line();
                let at = Instant::now();
                if sender.send(line.into()).await.is_err() {
                    return;
                }
                self.told.send_if_modified(|told| told.insert(peer));
                sleep_until(at + wire::STATUS_GAP).await;
                tokio::select! {
                    () = sender.closed() => return,
                    _ = timeout_at(at + wire::STATUS_EVERY, status.changed()) => {}
                }
            }
        });
        reply(StatusCode::OK, "application/x-ndjson", Told(lines))
    }

    async fn chat(
        self: Arc<Self>,
        peer: PeerId,
        request: Request<RequestBody>,
        cut: Arc<Notify>,
    ) -> Result<Reply, Refusal> {
        let offer = self.offer.as_ref().ok_or(NOT_SHARING)?;
        let named = named_model(request.headers()).ok_or(MODEL_REQUIRED)?;
        if !is_same(&named, &offer.model) {
            return Err(MODEL_NOT_FOUND);
        }
        let is_streamed = self.read(request, offer).await?;
        let mut visit = Visit::begin(self.clone(), peer, cut).ok_or(QUEUE_FULL)?;
        visit.turn().await;
        let (sender, answer) = mpsc::channel(1);
        let (kind, pieces) = if is_streamed {
            ("text/event-stream", events(offer))
        } else {
            ("application/json", whole(offer))
        };
        tokio::spawn(visit.answer(pieces, sender));
        Ok(reply(StatusCode::OK, kind, Told(answer)))
    }

    /// Reads a request, and keeps none of it. Returns whether the answer is to be streamed.
    async fn read(&self, request: Request<RequestBody>, offer: &Answer) -> Result<bool, Refusal> {
        // One that says so itself is refused before it is read.
        if request.body().size_hint().lower() > wire::MAX_BODY as u64 {
            return Err(TOO_LARGE);
        }
        // Set aside for all that it may become, so that no request ends for want of room half way.
        let size = request.body().size_hint().upper();
        let size = size.map_or(wire::MAX_BODY, |size| {
            size.min(wire::MAX_BODY as u64) as usize
        });
        let _room = self.room.try_acquire_many(size as u32).map_err(|_| BUSY)?;
        let body = Limited::new(request.into_body(), wire::MAX_BODY).collect();
        let body = timeout(BODY_WITHIN, body).await.map_err(|_| INCOMPLETE)?;
        let body = body.map_err(|error| {
            let is_long = error.is::<http_body_util::LengthLimitError>();
            if is_long { TOO_LARGE } else { INCOMPLETE }
        })?;
        let body = body.to_bytes();
        let body = str::from_utf8(&body).map_err(|_| INVALID_JSON)?;
        let field = |name| field(body, name).map_err(|_| INVALID_JSON);
        if let Some(asked) = field("model")?.filter(|model| *model != "null") {
            let asked: String = serde_json::from_str(asked).map_err(|_| INVALID_MODEL)?;
            if !asked.trim().is_empty() && !is_same(&asked, &offer.model) {
                return Err(MODEL_NOT_FOUND);
            }
        }
        Ok(field("stream")? == Some("true"))
    }
}

/// Answers the one request of a stream, then closes it. Ends as soon as the other end is gone.
async fn serve_one(stream: MemberStream, desk: Arc<Desk>) {
    let peer = stream.peer();
    let hold = Cell::new(Some(stream.holder()));
    let cut = Arc::<Notify>::default();
    let is_cut = cut.clone();
    let service = service_fn(move |request: Request<RequestBody>| {
        // At once: until then a better connection can take the place of the one that carries this.
        // The status is only asked for again on that one.
        if request.method() == Method::POST {
            hold.take().map(Holder::hold);
        }
        let (desk, cut) = (desk.clone(), cut.clone());
        async move { Ok::<_, Infallible>(desk.reply(peer, request, cut).await) }
    });
    let mut http = http1::Builder::new();
    http.keep_alive(false).timer(TokioTimer::new());
    tokio::select! {
        // First, or an answer that is cut could get the end of a whole one.
        biased;
        () = is_cut.notified() => {}
        // Why it failed does not matter: the other end has gone, or speaks no HTTP.
        _ = http.serve_connection(TokioIo::new(stream), service) => {}
    }
}

/// The model that is to answer, if the request names one by a name that can be read.
fn named_model(headers: &HeaderMap) -> Option<String> {
    let mut values = headers.get_all(wire::MODEL_HEADER).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return None;
    };
    let name = str::from_utf8(value.as_bytes()).ok()?.trim();
    (!name.is_empty()).then(|| name.into())
}

/// Whether two names are of one model: neither letter case nor the space around them matters.
pub fn is_same(one: &str, other: &str) -> bool {
    one.trim().to_lowercase() == other.trim().to_lowercase()
}

/// The value of a field of an object, as it is written there. The last one if the field is there more
/// than once. Fails if `json` is anything but one object.
///
/// It comes from another machine. Built as a `serde_json::Value`, it can take a hundred times its
/// size, so all else is only passed over.
pub fn field<'a>(json: &'a str, name: &str) -> serde_json::Result<Option<&'a str>> {
    struct Field<'n>(&'n str);

    impl<'de> DeserializeSeed<'de> for Field<'_> {
        type Value = Option<&'de str>;

        fn deserialize<D: Deserializer<'de>>(self, json: D) -> Result<Self::Value, D::Error> {
            json.deserialize_map(self)
        }
    }

    impl<'de> Visitor<'de> for Field<'_> {
        type Value = Option<&'de str>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an object")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Self::Value, A::Error> {
            let mut found = None;
            while let Some(name) = fields.next_key::<String>()? {
                if name == self.0 {
                    found = Some(fields.next_value::<&RawValue>()?.get());
                } else {
                    fields.next_value::<IgnoredAny>()?;
                }
            }
            Ok(found)
        }
    }

    let mut json = serde_json::Deserializer::from_str(json);
    let found = Field(name).deserialize(&mut json)?;
    json.end()?;
    Ok(found)
}

/// A request for the model, from its arrival to its end, however that comes about.
struct Visit {
    desk: Arc<Desk>,
    peer: PeerId,
    /// Its turn, once it has it.
    turn: Option<OwnedSemaphorePermit>,
    /// Told if the stream is to end before its answer.
    cut: Arc<Notify>,
    /// How it ended, if that was not the end of the other side or of this one.
    outcome: Option<&'static str>,
}

impl Visit {
    /// `None` if too many wait already.
    fn begin(desk: Arc<Desk>, peer: PeerId, cut: Arc<Notify>) -> Option<Self> {
        let is_let_in = desk.count(|status| {
            let has_room = status.running == 0 || status.waiting < MOST_WAITING;
            status.waiting += u32::from(has_room);
            has_room
        });
        if !is_let_in {
            return None;
        }
        desk.lines.say(&format!("REQUEST peer={peer}"));
        Some(Self {
            desk,
            peer,
            turn: None,
            cut,
            outcome: None,
        })
    }

    async fn turn(&mut self) {
        let turn = self.desk.turn.clone().acquire_owned().await;
        self.turn = Some(turn.expect("it is never closed"));
        self.desk.count(|status| {
            status.waiting -= 1;
            status.running += 1;
            true
        });
    }

    /// Sends the pieces, each after its pause, for as long as there is somebody to take them.
    async fn answer(mut self, pieces: Vec<(Duration, String)>, sender: mpsc::Sender<Bytes>) {
        let sending = async {
            for (pause, piece) in pieces {
                sleep(pause).await;
                let place = timeout(STALL, sender.reserve()).await;
                let Ok(place) = place else {
                    return Some("stalled");
                };
                place.ok()?.send(piece.into());
            }
            // There is room again once the last one has been taken.
            match timeout(STALL, sender.reserve()).await {
                Ok(place) => place.ok().map(|_| "done"),
                Err(_) => Some("stalled"),
            }
        };
        self.outcome = tokio::select! {
            () = sender.closed() => None,
            outcome = sending => outcome,
        };
        if self.outcome == Some("stalled") {
            self.cut.notify_one();
        }
    }
}

impl Drop for Visit {
    fn drop(&mut self) {
        let outcome = if let Some(outcome) = self.outcome {
            outcome
        } else if self.desk.stops.load(Ordering::Relaxed) {
            "stopped"
        } else {
            "left"
        };
        let what = format!("ENDED outcome={outcome} peer={}", self.peer);
        self.desk.lines.say(&what);
        let has_turn = self.turn.is_some();
        self.desk.count(|status| {
            match has_turn {
                true => status.running -= 1,
                false => status.waiting -= 1,
            }
            true
        });
        // The next one has its turn from here on.
    }
}

/// The answer as a program gets it that asks for a stream: each event and the pause before it.
fn events(offer: &Answer) -> Vec<(Duration, String)> {
    let event = |delta: &str, reason: &str| {
        let choice = format!(r#"{{"index":0,"delta":{delta},"finish_reason":{reason}}}"#);
        let answer = completion(offer, "chat.completion.chunk", &choice);
        format!("data: {answer}\n\n")
    };
    let mut events = vec![(
        Duration::ZERO,
        event(r#"{"role":"assistant","content":null}"#, "null"),
    )];
    for piece in pieces(offer.slow) {
        let delta = format!(r#"{{"content":{}}}"#, quoted(&piece));
        events.push((gap(offer), event(&delta, "null")));
    }
    events.push((Duration::ZERO, event("{}", r#""stop""#)));
    events.push((Duration::ZERO, "data: [DONE]\n\n".into()));
    events
}

/// The same for one that wants it whole, after as long as the pieces take.
fn whole(offer: &Answer) -> Vec<(Duration, String)> {
    let pieces = pieces(offer.slow);
    let text = quoted(&pieces.concat());
    let choice = format!(
        r#"{{"index":0,"message":{{"role":"assistant","content":{text}}},"finish_reason":"stop"}}"#
    );
    let answer = completion(offer, "chat.completion", &choice);
    vec![(gap(offer) * pieces.len() as u32, answer)]
}

fn gap(offer: &Answer) -> Duration {
    if offer.slow { SLOW_GAP } else { GAP }
}

fn completion(offer: &Answer, kind: &str, choice: &str) -> String {
    let model = quoted(&offer.model);
    format!(
        r#"{{"id":"chatcmpl-1","object":"{kind}","created":1,"model":{model},"choices":[{choice}]}}"#
    )
}

/// A body whose pieces are made elsewhere. Dropping it, as hyper does when the other end has gone, is
/// seen there at once.
struct Told(mpsc::Receiver<Bytes>);

impl Body for Told {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let piece = self.0.poll_recv(cx);
        piece.map(|piece| piece.map(|piece| Ok(Frame::data(piece))))
    }
}

fn reply(
    status: StatusCode,
    kind: &'static str,
    body: impl Body<Data = Bytes, Error = Infallible> + Send + 'static,
) -> Reply {
    let mut reply = Response::new(body.boxed_unsync());
    *reply.status_mut() = status;
    let headers = reply.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(kind));
    reply
}

/// Why a request is not answered, in the words of the app.
struct Refusal {
    status: StatusCode,
    message: &'static str,
    kind: &'static str,
    code: &'static str,
}

impl Refusal {
    const fn invalid(status: StatusCode, message: &'static str, code: &'static str) -> Self {
        Self {
            status,
            message,
            kind: "invalid_request_error",
            code,
        }
    }

    fn reply(self) -> Reply {
        let Self {
            status,
            message,
            kind,
            code,
        } = self;
        let error = format!(r#"{{"message":"{message}","type":"{kind}","code":"{code}"}}"#);
        let body = Full::from(format!(r#"{{"error":{error}}}"#));
        let mut reply = reply(status, "application/json", body);
        if matches!(code, "queue_full" | "busy") {
            let headers = reply.headers_mut();
            headers.insert(RETRY_AFTER, HeaderValue::from_static("5"));
        }
        reply
    }
}

const NOT_FOUND: Refusal = Refusal::invalid(
    StatusCode::NOT_FOUND,
    "There is nothing at this address",
    "not_found",
);
const NOT_SHARING: Refusal = Refusal {
    status: StatusCode::SERVICE_UNAVAILABLE,
    message: "This machine does not answer for its networks now",
    kind: "service_unavailable",
    code: "not_sharing",
};
const MODEL_REQUIRED: Refusal = Refusal::invalid(
    StatusCode::BAD_REQUEST,
    "The header 'mesh-model' must name a model",
    "model_required",
);
const MODEL_NOT_FOUND: Refusal = Refusal::invalid(
    StatusCode::NOT_FOUND,
    "That model is not served here",
    "model_not_found",
);
const TOO_LARGE: Refusal = Refusal::invalid(
    StatusCode::PAYLOAD_TOO_LARGE,
    "The request is too large",
    "request_too_large",
);
const INCOMPLETE: Refusal = Refusal::invalid(
    StatusCode::BAD_REQUEST,
    "The request did not arrive whole",
    "incomplete_body",
);
const INVALID_JSON: Refusal = Refusal::invalid(
    StatusCode::BAD_REQUEST,
    "The request must be a JSON object",
    "invalid_json",
);
const INVALID_MODEL: Refusal = Refusal::invalid(
    StatusCode::BAD_REQUEST,
    "'model' must be a string",
    "invalid_model",
);
const BUSY: Refusal = Refusal {
    status: StatusCode::SERVICE_UNAVAILABLE,
    message: "The requests under way already take all the memory they may",
    kind: "service_unavailable",
    code: "busy",
};
const QUEUE_FULL: Refusal = Refusal {
    status: StatusCode::TOO_MANY_REQUESTS,
    message: "Too many requests are waiting",
    kind: "rate_limit_error",
    code: "queue_full",
};

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// The one that is answered takes nothing, and does not go either. Another has waited behind it.
    #[tokio::test(start_paused = true)]
    async fn who_takes_nothing_for_a_minute_loses_its_turn() {
        let written = Arc::<Mutex<Vec<String>>>::default();
        let lines = written.clone();
        let lines = Lines::new(std::time::Instant::now(), move |line| {
            lines.lock().unwrap().push(line.into());
            true
        });
        let offer = Answer {
            model: "x".into(),
            slow: false,
        };
        let pieces = events(&offer);
        let desk = Desk::new("a tool", Some(offer), &lines);
        let visit =
            |cut: &Arc<Notify>| Visit::begin(desk.clone(), PeerId::random(), cut.clone()).unwrap();
        let cuts = [(); 2].map(|()| Arc::<Notify>::default());
        let [mut first, mut second] = cuts.each_ref().map(visit);
        first.turn().await;
        let (sender, mut answer) = mpsc::channel(1);
        let begun = Instant::now();
        let first = tokio::spawn(first.answer(pieces, sender));
        // As long as it takes some now and then, it keeps its turn.
        for _ in 0..3 {
            sleep(STALL - Duration::from_secs(1)).await;
            answer.recv().await.unwrap();
        }
        assert!(!first.is_finished());
        second.turn().await;
        let took = begun.elapsed();
        let expected = 3 * (STALL - Duration::from_secs(1)) + STALL;
        assert!(took >= expected && took < expected + 2 * GAP, "{took:?}");
        first.await.unwrap();
        assert!(timeout(GAP, cuts[0].notified()).await.is_ok());
        assert!(timeout(GAP, cuts[1].notified()).await.is_err());
        let last = written.lock().unwrap().last().unwrap().clone();
        assert!(last.contains(" ENDED outcome=stalled "), "{last}");
        let status = desk.status.borrow().clone();
        assert_eq!((status.running, status.waiting), (1, 0));
        let model = &status.models[0];
        assert_eq!((model.running, model.waiting), (1, 0));
    }
}
