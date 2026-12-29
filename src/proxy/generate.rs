//! A generation request: its body is read, its model checked, and it is settled who answers. Then it
//! waits for its turn at an engine here, or a member is asked, and the answer is passed on.

use std::fmt;
use std::future::{pending, poll_fn};
use std::pin::pin;
use std::sync::atomic::Ordering;
use std::task::Poll;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes, HttpBody};
use axum::extract::{Request, State};
use axum::http::uri::PathAndQuery;
use axum::http::{
    HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header, request, response,
};
use axum::response::Response;
use futures::StreamExt;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use mesh_net::{PeerId, wire};
use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use tokio::net::TcpStream;
use tokio::task::spawn_blocking;
use tokio::time::timeout;

use super::answer::{AnswerBody, Connection, Pieces, Taken};
use super::bodies::{Bodies, NoRoom};
use super::body::{BadBody, remade, with_model};
use super::choose::{Own, for_member, is_same, names};
use super::contract::{Asker, Event, EventKind, Outcome, RequestId, ServedEngine, Server};
use super::elsewhere::{Went, elsewhere};
use super::errors;
use super::gate::{Kept, hold_response};
use super::members::{answer_member, look_again};
use super::report::Report;
use super::server::{App, closing, json, not_found};
use super::socket::{Io, Written};
use crate::engines::{ASKED, Listed};
use crate::names::made_fit;

/// The longest model name told to the core or repeated to the client, in characters.
const NAME_LIMIT: usize = 80;
/// The most bytes that are worked on in place: longer ones would hold up all the other answers.
const IN_PLACE: usize = 256 * 1024;
/// What a page may use: the generation paths, and two that generate nothing. For each of them there
/// are rules by which its body is made anew.
const PATHS_OF_PAGES: [&str; 6] = {
    let [chat, completions, responses, messages] = wire::GENERATION_PATHS;
    [chat, completions, responses, messages, "/v1/messages/count_tokens", "/v1/embeddings"]
};
/// The headers of a request that go on with the body that came: they are about its content, and
/// about that of the answer.
pub const OF_REQUESTS: [HeaderName; 2] = [header::CONTENT_TYPE, header::ACCEPT];
/// The headers of a member's answer that go on to the client here: what it takes to read it, or to
/// know when to come back after a refusal.
pub const BETWEEN_MACHINES: [HeaderName; 2] = [header::CONTENT_TYPE, header::RETRY_AFTER];

/// Whose request it is, and on what terms it is answered.
pub enum Terms {
    /// A program's on this machine, or a web page's, if it has an `Origin`.
    Own { by_page: bool },
    /// A member's. `named` is the model it wants, as the head of its request says.
    Member { peer: PeerId, named: Option<String> },
}

impl Terms {
    fn asker(&self) -> Asker {
        match self {
            Self::Own { .. } => Asker::You,
            Self::Member { peer, .. } => Asker::Member(*peer),
        }
    }

    /// The model that the head of the request names.
    fn named(&self) -> Option<&str> {
        match self {
            Self::Own { .. } => None,
            Self::Member { named, .. } => named.as_deref(),
        }
    }

    /// Whether space around a model's name does not matter. Without a link the names that this
    /// machine's programs give are compared as they always were. Asked once for a request: the link
    /// can go while it waits.
    fn trims_names(&self, app: &App) -> bool {
        match self {
            Self::Own { .. } => app.link.get().is_some(),
            Self::Member { .. } => true,
        }
    }

    /// The engine that the request waited for, now that its turn has come. That one may be gone, or
    /// have other models by now.
    fn engine_at_turn<'a>(
        &self,
        app: &App,
        here: &'a [ServedEngine],
        own: &Own,
    ) -> Result<&'a ServedEngine, Refusal> {
        if matches!(self, Self::Member { .. }) && !app.own.is_sharing() {
            return Err(not_sharing());
        }
        let engine = here.iter().find(|engine| engine.id == own.engine);
        let engine = engine.ok_or_else(no_model_loaded)?;
        let model = engine.models.iter().find(|model| model.id == own.id);
        match self {
            Self::Own { .. } if model.is_none() => Err(no_model_loaded()),
            Self::Member { .. } if !model.is_some_and(Listed::is_offered) => {
                Err(not_offered(here, self.named().unwrap_or_default()))
            }
            _ => Ok(engine),
        }
    }

    /// How an engine gets a request for this path. `None`: not at all.
    fn way(&self, path: &str) -> Option<Way> {
        let known: &[&'static str] = match self {
            Self::Own { by_page: false } => return Some(Way::AsItCame),
            Self::Own { by_page: true } => &PATHS_OF_PAGES,
            Self::Member { .. } => &wire::GENERATION_PATHS,
        };
        known_spelling(path, known).map(Way::Remade)
    }

    fn bad_body(&self, error: BadBody) -> Refusal {
        let from = match self {
            Self::Own { .. } => "a web page",
            Self::Member { .. } => "another machine",
        };
        match error {
            BadBody::NotJson => not_json(),
            BadBody::NotAllowed(field) => {
                let message = format!("'{field}' can't be used from {from}");
                Refusal::invalid(StatusCode::BAD_REQUEST, &message, "field_not_allowed")
            }
        }
    }

    /// Returns once the request may not wait any longer.
    async fn withdrawn(&self, app: &App) {
        match self {
            Self::Own { .. } => pending().await,
            Self::Member { .. } => app.own.not_sharing().await,
        }
    }
}

/// How an engine gets a request.
#[derive(Clone, Copy)]
enum Way {
    /// The user's own programs may use every path, as they write it, and say what they like.
    AsItCame,
    /// On this path, with a body that is made anew by its rules: a page reaches no further than a
    /// friend.
    Remade(&'static str),
}

/// Those of `headers` that have one of these names.
pub fn only(headers: &HeaderMap, names: [HeaderName; 2]) -> HeaderMap {
    let mut kept = HeaderMap::new();
    for name in names {
        for value in headers.get_all(&name) {
            kept.append(&name, value.clone());
        }
    }
    kept
}

/// The same, but of several with one name only the first.
pub fn first_of_each(headers: &HeaderMap, names: [HeaderName; 2]) -> HeaderMap {
    let first = |name| headers.get(&name).cloned().map(|value| (name, value));
    names.into_iter().filter_map(first).collect()
}

/// The one of the `known` paths that this one is. Capitals and a `/` at the end do not matter, as
/// they do not to some engines, which have other paths that generate text or change what is loaded.
pub fn known_spelling(path: &str, known: &[&'static str]) -> Option<&'static str> {
    let path = path.strip_suffix('/').unwrap_or(path);
    known.iter().copied().find(|known| known.eq_ignore_ascii_case(path))
}

pub async fn generate(State(app): State<App>, request: Request) -> Response {
    // Whoever may call has been settled: with an origin it is a page of this machine.
    let by_page = request.headers().contains_key(header::ORIGIN);
    generate_on(Terms::Own { by_page }, app, request).await
}

pub async fn generate_on(terms: Terms, app: App, request: Request) -> Response {
    let Some(way) = terms.way(request.uri().path()) else { return not_found(request).await };
    let asker = terms.asker();
    let id = new_id(&app);
    // A member's new request is refused before it gets a pass, so that one that keeps its end
    // open cannot hold up the closing for `drain` and the linger after it.
    if matches!(terms, Terms::Member { .. }) && app.own.is_leaving() {
        let refusal = Refusal { unread: true, ..not_sharing() };
        return refuse(&app, id, asker, terms.named().map(cleaned), refusal);
    }
    // Nothing gets in once the gate is closed; one that does keeps it from closing until its
    // answer has left this program.
    let Some(pass) = app.gate.enter() else {
        return refuse(&app, id, asker, None, restarting());
    };
    let written = request.extensions().get::<Written>().cloned();
    let kept = request.extensions().get::<Kept>().cloned();
    let response = generate_passed(terms, way, app, request, id, asker).await;
    if let Some(kept) = kept {
        kept.put(pass);
        response
    } else if let Some(written) = written {
        hold_response(response, pass, written)
    } else {
        drop(pass);
        response
    }
}

async fn generate_passed(
    terms: Terms,
    way: Way,
    app: App,
    request: Request,
    id: RequestId,
    asker: Asker,
) -> Response {
    let refuse = |model, refusal| refuse(&app, id, asker, model, refusal);
    let named = || terms.named().map(cleaned);

    let (head, body) = request.into_parts();
    let (most, bodies, time) = match terms {
        Terms::Own { .. } => (app.limits.body, &app.bodies, Duration::MAX),
        Terms::Member { .. } => {
            // What its head rules out is refused before its body is read.
            if let Err(refusal) = find_offered(&app, terms.named(), None) {
                return refuse(named(), refusal);
            }
            (app.limits.member_body, &app.members_bodies, app.limits.member_body_time)
        }
    };
    let reading = read_body(body, most, bodies, app.limits.body_silence);
    let body = match timeout(time, reading).await.unwrap_or_else(|_| Err(incomplete_body())) {
        Ok(body) => body,
        Err(refusal) => return refuse(named(), refusal),
    };
    let is_trimmed = terms.trims_names(&app);
    let asked = match asked_model(&body, is_trimmed) {
        Ok(asked) => asked,
        Err(refusal) => return refuse(named(), refusal),
    };
    let asked = asked.as_deref();
    let mut home = None;
    let own = match terms {
        Terms::Own { .. } => match elsewhere(id, &app, &head, &body, asked, !is_trimmed).await {
            Ok(Went::Here(own)) => own,
            Ok(Went::Home(report, own, place)) => {
                home = Some((report, place));
                own
            }
            Ok(Went::Answered(answer)) => return answer,
            Err((model, refusal)) => return refuse(model, refusal),
        },
        Terms::Member { .. } => match find_offered(&app, terms.named(), asked) {
            Ok(own) => own,
            Err(refusal) => return refuse(asked.map(cleaned).or_else(named), refusal),
        },
    };
    // Made anew before it waits, so that only this one is held, nobody waits for a turn to hear
    // that it will not do, and nothing comes between an engine's word that the model is loaded and
    // the request. The model's id is settled: what has another one at the turn is another model.
    let body = match way {
        Way::AsItCame => body,
        Way::Remade(path) => match made_anew(path, body, &own.id, bodies).await {
            Ok(body) => body,
            Err(error) => {
                let refusal = terms.bad_body(error);
                return match home {
                    Some((report, _)) => refused(report, refusal),
                    None => refuse(Some(shortened(&own.name).into()), refusal),
                };
            }
        },
    };
    // The report ends by itself if this future is dropped.
    let (place, report) = match home {
        Some((report, Some(place))) => (place, report),
        Some((report, None)) => return refused(report, queue_full()),
        None => {
            let model = shortened(&own.name).to_string(); // whatever case the client used
            let queue = app.queues.of(own.engine, &app.serving.get());
            let Some(place) = queue.enter(&asker) else {
                return refuse(Some(model), queue_full());
            };
            let server = Server::Here(own.engine);
            (place, Report::queued(id, app.events.clone(), model, asker, server))
        }
    };
    let turn = tokio::select! {
        biased;
        () = terms.withdrawn(&app) => return refused(report, not_sharing()),
        turn = place.turn() => turn,
    };
    report.started();
    let here = app.serving.get();
    let engine = match terms.engine_at_turn(&app, &here, &own) {
        Ok(engine) => engine,
        Err(refusal) => return refused(report, refusal),
    };
    let body = match way {
        Way::Remade(_) => body,
        Way::AsItCame => match asking_for(body, &own.id, bodies) {
            Ok(body) => body,
            Err(refusal) => return refused(report, refusal),
        },
    };
    if let Terms::Member { .. } = terms {
        let named = terms.named().unwrap_or_default();
        let looked = tokio::select! {
            biased;
            () = terms.withdrawn(&app) => Err(not_sharing()),
            looked = look_again(engine, &own.id, named, &here, app.limits.second_look) => looked,
        };
        if let Err(refusal) = looked {
            return refused(report, refusal);
        }
    }

    let written = head.extensions.get::<Written>().cloned().unwrap_or_default();
    let request = engine_request(way, &head, engine, body);
    match ask_engine(engine, request).await {
        Ok(answer) => match terms {
            Terms::Own { .. } => {
                pass_on(answer, written, report, Some(Taken::Turn { _turn: turn }))
            }
            Terms::Member { .. } => {
                answer_member(turn, report, written, &own.name, &app.limits, answer).await
            }
        },
        Err(Unreachable) => {
            let refusal = Refusal::new(
                StatusCode::BAD_GATEWAY,
                "The engine did not answer",
                "server_error",
                "engine_unreachable",
            );
            report.ended(Outcome::Failed { status: refusal.status.as_u16() }, None);
            refusal.answer()
        }
    }
}

fn new_id(app: &App) -> RequestId {
    app.last_id.fetch_add(1, Ordering::Relaxed) + 1
}

/// Refuses a request that has yet to wait.
fn refuse(
    app: &App,
    id: RequestId,
    asker: Asker,
    model: Option<String>,
    refusal: Refusal,
) -> Response {
    let kind = EventKind::Refused { model, status: refusal.status.as_u16(), asker };
    (app.events)(Event { id, at: Instant::now(), kind });
    refusal.answer()
}

/// The answer to a request of the app's own, if this is one: an engine has sent it back here, and
/// it would go round for ever. One that asks for text is told to the core, as others are.
pub fn came_back(app: &App, request: &Request) -> Option<Response> {
    request.headers().get(ASKED)?;
    let message = "This request came from here, and an engine has sent it back";
    let refusal = Refusal::new(StatusCode::LOOP_DETECTED, message, "server_error", "came_back");
    let refusal = Refusal { unread: true, ..refusal };
    let is_told = request.method() == Method::POST && request.uri().path().starts_with("/v1/");
    Some(if is_told {
        refuse(app, new_id(app), Asker::You, None, refusal)
    } else {
        refusal.answer()
    })
}

/// Refuses a request that has waited.
fn refused(report: Report, refusal: Refusal) -> Response {
    report.ended(Outcome::Refused { status: refusal.status.as_u16() }, None);
    refusal.answer()
}

/// An error the proxy answers with itself.
pub struct Refusal {
    pub status: StatusCode,
    body: String,
    /// How long the client may wait before trying again, if it should.
    retry: Option<&'static str>,
    /// The request's body was not read to its end.
    unread: bool,
}

impl Refusal {
    pub fn new(status: StatusCode, message: &str, kind: &str, code: &str) -> Self {
        let body = errors::error_body(message, kind, code);
        Self { status, body, retry: None, unread: false }
    }

    fn invalid(status: StatusCode, message: &str, code: &str) -> Self {
        Self::new(status, message, "invalid_request_error", code)
    }

    fn unavailable(message: &str, code: &str) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, message, "service_unavailable", code)
    }

    pub fn answer(self) -> Response {
        let mut answer = json(self.status, self.body);
        if let Some(after) = self.retry {
            answer.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static(after));
        }
        if self.unread { closing(answer) } else { answer }
    }
}

fn queue_full() -> Refusal {
    let message = "Too many requests are waiting";
    let status = StatusCode::TOO_MANY_REQUESTS;
    Refusal {
        retry: Some("5"),
        ..Refusal::new(status, message, "rate_limit_error", "queue_full")
    }
}

/// Refused by a closed gate: the endpoint is about to close.
fn restarting() -> Refusal {
    let message = "The app is restarting. Try again in a moment.";
    let refusal = Refusal::unavailable(message, "restarting");
    Refusal { retry: Some("10"), unread: true, ..refusal }
}

fn not_sharing() -> Refusal {
    Refusal::unavailable("This machine does not answer for its networks now", "not_sharing")
}

fn model_required() -> Refusal {
    let message = format!("The header '{}' must name a model", wire::MODEL_HEADER);
    Refusal::invalid(StatusCode::BAD_REQUEST, &message, "model_required")
}

/// Which of them is served here is not said: both may be.
fn two_models() -> Refusal {
    let message =
        format!("'model' and the header '{}' name two different models", wire::MODEL_HEADER);
    Refusal::invalid(StatusCode::BAD_REQUEST, &message, "model_mismatch")
}

/// As `model_required`, for a client of this machine: it names none, and there are several.
pub fn several_models(served: &[String]) -> Refusal {
    Refusal {
        status: StatusCode::BAD_REQUEST,
        body: errors::several_models(served),
        retry: None,
        unread: false,
    }
}

pub fn no_model_loaded() -> Refusal {
    Refusal::unavailable("No model is loaded", "no_model_loaded")
}

/// `served`: the names that would do.
pub fn model_not_found(asked: &str, served: &[String]) -> Refusal {
    Refusal {
        status: StatusCode::NOT_FOUND,
        body: errors::model_not_found(&repeated(asked), served),
        retry: None,
        unread: false,
    }
}

/// The same for a member. The list has only what is offered: whether there is more here is not for
/// it. If another engine has a model of that name, it would say that this one is served: no list.
pub fn not_offered(here: &[ServedEngine], asked: &str) -> Refusal {
    let offered: Vec<_> = names(here, Listed::is_offered).into_iter().map(Into::into).collect();
    if offered.iter().any(|name: &String| is_same(name, asked)) {
        let message = format!("The model '{}' is not served here", repeated(asked));
        return Refusal::invalid(StatusCode::NOT_FOUND, &message, "model_not_found");
    }
    model_not_found(asked, &offered)
}

/// The name that was asked for, as it is told to whoever asked. It shows if it was shortened.
fn repeated(asked: &str) -> String {
    let mut name = cleaned(asked);
    if shortened(asked).len() < asked.len() {
        name.push('…');
    }
    name
}

fn not_json() -> Refusal {
    let message = "The request must be a JSON object";
    Refusal::invalid(StatusCode::BAD_REQUEST, message, "invalid_json")
}

/// All bodies together are as large as they may be.
fn busy() -> Refusal {
    let message = "The requests under way already take all the memory they may";
    Refusal { retry: Some("5"), unread: true, ..Refusal::unavailable(message, "busy") }
}

const TOO_LARGE: &str = "request_too_large";

fn too_large() -> Refusal {
    let message = "The request is too large";
    let refusal = Refusal::invalid(StatusCode::PAYLOAD_TOO_LARGE, message, TOO_LARGE);
    Refusal { unread: true, ..refusal }
}

pub fn too_large_for_a_member() -> Refusal {
    let message = "The request is too large for the machine that has the model";
    Refusal::invalid(StatusCode::PAYLOAD_TOO_LARGE, message, TOO_LARGE)
}

fn incomplete_body() -> Refusal {
    let message = "The request did not arrive whole";
    let refusal = Refusal::invalid(StatusCode::BAD_REQUEST, message, "incomplete_body");
    Refusal { unread: true, ..refusal }
}

/// Reads the whole body, unless it is longer than `most` bytes, does not fit beside the other
/// `bodies`, breaks off or is silent for longer than `silence`.
async fn read_body(
    body: Body,
    most: usize,
    bodies: &Bodies,
    silence: Duration,
) -> Result<Bytes, Refusal> {
    // One that says itself that it is too long need not be sent.
    let announced = body.size_hint().lower();
    if announced > most as u64 {
        return Err(too_large());
    }
    if !bodies.have_room_for(announced) {
        return Err(busy());
    }
    let mut pieces = body.into_data_stream();
    let mut read = bodies.start();
    loop {
        match timeout(silence, pieces.next()).await {
            Ok(Some(Ok(piece))) if read.len() + piece.len() > most => return Err(too_large()),
            Ok(Some(Ok(piece))) => read.push(&piece).map_err(|NoRoom| busy())?,
            Ok(None) => return Ok(read.finish()),
            Ok(Some(Err(_))) | Err(_) => return Err(incomplete_body()),
        }
    }
}

/// The one field of a request that is looked at.
struct Asked {
    model: AskedModel,
}

enum AskedModel {
    /// Not there, or `null`.
    Open,
    Named(String),
    /// Something else, which was skipped: built, a long list would take many times the memory
    /// of the body.
    NotAString,
}

impl<'de> Deserialize<'de> for AskedModel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct AnyValue;

        impl<'de> Visitor<'de> for AnyValue {
            type Value = AskedModel;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any value")
            }

            fn visit_unit<E>(self) -> Result<AskedModel, E> {
                Ok(AskedModel::Open)
            }

            fn visit_str<E>(self, name: &str) -> Result<AskedModel, E> {
                Ok(AskedModel::Named(name.into()))
            }

            fn visit_bool<E>(self, _: bool) -> Result<AskedModel, E> {
                Ok(AskedModel::NotAString)
            }

            fn visit_i64<E>(self, _: i64) -> Result<AskedModel, E> {
                Ok(AskedModel::NotAString)
            }

            fn visit_u64<E>(self, _: u64) -> Result<AskedModel, E> {
                Ok(AskedModel::NotAString)
            }

            fn visit_f64<E>(self, _: f64) -> Result<AskedModel, E> {
                Ok(AskedModel::NotAString)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<AskedModel, A::Error> {
                while items.next_element::<IgnoredAny>()?.is_some() {}
                Ok(AskedModel::NotAString)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<AskedModel, A::Error> {
                while fields.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(AskedModel::NotAString)
            }
        }

        deserializer.deserialize_any(AnyValue)
    }
}

/// By hand, because a derived one would take a list for an object, and refuse a field that is
/// there twice, which the engine does not. Nor does an engine written in Go mind the capitals of
/// its name; the last one counts.
impl<'de> Deserialize<'de> for Asked {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Fields;

        impl<'de> Visitor<'de> for Fields {
            type Value = Asked;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Asked, A::Error> {
                let mut asked = Asked { model: AskedModel::Open };
                while let Some(name) = fields.next_key::<String>()? {
                    if name.eq_ignore_ascii_case("model") {
                        asked.model = fields.next_value()?;
                    } else {
                        fields.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(asked)
            }
        }

        deserializer.deserialize_map(Fields)
    }
}

/// The model a request names; `None` if it leaves the choice open. With `is_trimmed`, without the
/// space around it: that can be as long as the body, and nobody counts what is kept of it while the
/// request waits.
fn asked_model(body: &[u8], is_trimmed: bool) -> Result<Option<String>, Refusal> {
    let invalid = |message, code| Refusal::invalid(StatusCode::BAD_REQUEST, message, code);
    let asked: Asked = serde_json::from_slice(body).map_err(|_| not_json())?;
    match asked.model {
        AskedModel::Open => Ok(None),
        AskedModel::Named(name) if name.is_empty() => Ok(None),
        // A copy, for cutting the text would keep all of its memory.
        AskedModel::Named(name) if is_trimmed => Ok(Some(name.trim().into())),
        AskedModel::Named(name) => Ok(Some(name)),
        AskedModel::NotAString => Err(invalid("'model' must be a string", "invalid_model")),
    }
}

/// What a member's request may have. It must have named the model in the head of its request, and
/// one that is `asked` for in the body has to be that one too. Space around a name does not matter:
/// a header cannot keep it.
fn find_offered(app: &App, named: Option<&str>, asked: Option<&str>) -> Result<Own, Refusal> {
    if !app.own.is_sharing() || app.own.is_leaving() {
        return Err(not_sharing());
    }
    let named = named.ok_or_else(model_required)?;
    let here = app.serving.get();
    let own = for_member(&here, &|engine| app.queues.standing(engine), named);
    let own = own.ok_or_else(|| not_offered(&here, named))?;
    let asked = asked.filter(|asked| !asked.trim().is_empty());
    if asked.is_some_and(|asked| !is_same(asked, named)) { Err(two_models()) } else { Ok(own) }
}

/// The body with the name that the engine has for the model. It is one of `bodies` still.
fn asking_for(body: Bytes, id: &str, bodies: &Bodies) -> Result<Bytes, Refusal> {
    let changed = with_model(&body, id).map_err(|_| not_json())?;
    // It is the same one if there was nothing to change.
    let is_same = changed.as_ptr() == body.as_ptr();
    Ok(if is_same { body } else { bodies.instead(body, changed.into()) })
}

/// The same for a friend or a page: only what is known, by the rules of `path`.
async fn made_anew(
    path: &'static str,
    body: Bytes,
    id: &str,
    bodies: &Bodies,
) -> Result<Bytes, BadBody> {
    let (came, id) = (body.clone(), id.to_string());
    let made = work_on(body.len(), move || remade(path, &came, &id)).await?;
    Ok(bodies.instead(body, made))
}

/// Does work on so many bytes: beside the thread that passes on every answer, if it takes long.
pub async fn work_on<T: Send + 'static>(
    bytes: usize,
    work: impl FnOnce() -> T + Send + 'static,
) -> T {
    if bytes <= IN_PLACE {
        return work();
    }
    spawn_blocking(work).await.expect("it does not panic")
}

/// At most the first `NAME_LIMIT` characters of a model name, as events have it.
pub fn shortened(name: &str) -> &str {
    name.char_indices().nth(NAME_LIMIT).map_or(name, |(end, _)| &name[..end])
}

/// A name as a client asked for it, fit to be shown: shortened, and without the characters that
/// break a line or turn the direction of the text around them.
pub fn cleaned(asked: &str) -> String {
    made_fit(shortened(asked).chars())
}

/// The request as the engine gets it: with the mark by which it is known if it comes back, and the
/// engine's own key, if it has one. Its length is set by hyper, from the body.
///
/// If the body was made anew, nothing else of the client's goes on, neither its query nor a header:
/// it could make the engine read something else in that body. Else the path and the two headers
/// about content do.
fn engine_request(
    way: Way,
    client: &request::Parts,
    engine: &ServedEngine,
    body: Bytes,
) -> Request {
    let (path, content) = match way {
        Way::Remade(path) => {
            let json = HeaderValue::from_static("application/json");
            let content = HeaderMap::from_iter([(header::CONTENT_TYPE, json)]);
            (PathAndQuery::from_static(path), content)
        }
        Way::AsItCame => {
            let path = client.uri.path_and_query().cloned();
            let path = path.unwrap_or_else(|| PathAndQuery::from_static("/"));
            (path, only(&client.headers, OF_REQUESTS))
        }
    };
    let mut request = Request::new(Body::from(body));
    *request.method_mut() = Method::POST;
    *request.uri_mut() = Uri::from(path);
    let headers = request.headers_mut();
    let host = HeaderValue::try_from(engine.address.to_string()).expect("a host and a port");
    headers.insert(header::HOST, host);
    headers.insert(ASKED, HeaderValue::from_static("1"));
    if let Some(key) = &engine.key {
        headers.insert(header::AUTHORIZATION, key.header());
    }
    headers.extend(content);
    request
}

/// The start of an answer, and what the rest of it comes from.
pub type Answered<S> = (response::Parts, Pieces<S>);

/// The answer to the client, made from the one that `ask` got. `taken` is kept until its end.
pub fn pass_on<S: Io>(
    (head, pieces): Answered<S>,
    written: Written,
    report: Report,
    taken: Option<Taken>,
) -> Response {
    let mut answer = Response::new(());
    *answer.status_mut() = head.status;
    *answer.headers_mut() = passed_on(head.headers);
    let headers = answer.headers();
    let body = AnswerBody::new(pieces, head.status, headers, written, report, taken);
    answer.map(|()| Body::new(body))
}

/// There is no engine at the address, or it closed the connection before its status, or it does not
/// take our key, which is no business of the client's.
struct Unreachable;

/// Sends the request to the engine, on a connection of its own.
async fn ask_engine(
    engine: &ServedEngine,
    request: Request,
) -> Result<Answered<TcpStream>, Unreachable> {
    let stream = engine.address.connect().await.map_err(|_| Unreachable)?;
    stream.set_nodelay(true).ok();
    let answer = ask(stream, request).await.map_err(|_| Unreachable)?;
    if answer.0.status == StatusCode::UNAUTHORIZED {
        return Err(Unreachable);
    }
    Ok(answer)
}

/// Sends a request over `stream`, which is for this one alone, and waits for the start of the
/// answer, however long that takes. Dropping the future closes the stream.
pub async fn ask<S: Io>(stream: S, request: Request) -> hyper::Result<Answered<S>> {
    // `writev`, so that hyper sends the body from where it is. For a stream that takes one piece at
    // a time it would else copy all of it first, and nobody would count the copy.
    ask_by(http1::Builder::new().writev(true), stream, request).await
}

/// The same with the settings of `http`.
pub async fn ask_by<S: Io>(
    http: &http1::Builder,
    stream: S,
    request: Request,
) -> hyper::Result<Answered<S>> {
    let (mut sender, connection) = http.handshake(TokioIo::new(stream)).await?;
    let mut connection = Connection::new(connection);
    let mut answer = pin!(sender.send_request(request));
    let answer = poll_fn(|cx| match answer.as_mut().poll(cx) {
        Poll::Ready(answer) => Poll::Ready(answer),
        Poll::Pending => {
            connection.drive(cx);
            answer.as_mut().poll(cx)
        }
    });
    let (head, body) = answer.await?.into_parts();
    Ok((head, Pieces::new(connection, body)))
}

/// The engine's headers without those that are about its connection, and those that say who
/// may call, which is not for the engine to say.
fn passed_on(mut headers: HeaderMap) -> HeaderMap {
    const DROPPED: [&str; 5] =
        ["server", "keep-alive", "connection", "transfer-encoding", "content-length"];
    let dropped: Vec<_> = headers
        .keys()
        .filter(|name| {
            DROPPED.contains(&name.as_str()) || name.as_str().starts_with("access-control-")
        })
        .cloned()
        .collect();
    for name in dropped {
        headers.remove(name);
    }
    headers
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(name: &str, is_trimmed: bool) -> String {
        let body = serde_json::json!({ "model": name }).to_string();
        let Ok(Some(asked)) = asked_model(body.as_bytes(), is_trimmed) else {
            panic!("no name in {} bytes", body.len());
        };
        asked
    }

    #[test]
    fn the_space_around_a_name_is_not_kept_where_it_does_not_matter() {
        let space = " \n\u{A0}".repeat(100_000);
        let padded = format!("{space}Qwen 2B{space}");
        let name = asked(&padded, true);
        assert!((name.as_str(), name.capacity()) == ("Qwen 2B", 7), "{} bytes", name.len());
        // A name of nothing else is still one that nothing has.
        let name = asked(&space, true);
        assert!((name.as_str(), name.capacity()) == ("", 0), "{} bytes", name.len());
        assert!(asked(&padded, false) == padded);
    }
}
