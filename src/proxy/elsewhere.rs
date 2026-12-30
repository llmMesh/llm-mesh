//! A request of this machine's own that is for members: which one is asked, and who is next when
//! that one fails before its answer has begun. The client notices nothing of it but time. One that
//! this machine could answer itself keeps its place in the queue here meanwhile.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, request, response};
use axum::response::Response;
use mesh_net::{PeerId, wire};
use tokio::task::yield_now;
use tokio::time::{Instant, timeout};

use super::answer::{Pieces, Taken};
use super::body::with_model;
use super::choose::{Choice, NoChoice, Own, Wish, at_home, choose};
use super::contract::{Asker, NotReached, Outcome, RequestId, Server};
use super::conversation::Fingerprint;
use super::generate::{
    Answered, BETWEEN_MACHINES, OF_REQUESTS, Refusal, ask, cleaned, first_of_each, model_not_found,
    known_spelling, no_model_loaded, only, pass_on, several_models, too_large_for_a_member,
};
use super::queue::{Place, Standing};
use super::remembered::Remembered;
use super::report::Report;
use super::server::App;
use super::socket::{GivesWay, Io, Written};
use super::statuses::Sent;
use crate::engines::EngineId;

/// The longest refusal that is kept to be passed on, in bytes.
const REFUSAL_LIMIT: usize = 64 * 1024;
/// How long one may take to come, so that it does not hold up the next try.
const REFUSAL_TIME: Duration = Duration::from_secs(5);

/// What has become of a request of this machine's own.
pub enum Went {
    /// Nowhere: this model here is to answer it.
    Here(Own),
    /// To members that failed, and back to this model here. Beside it the request's place, where it
    /// waits like any other; `None` if as many as may are waiting.
    Home(Report, Own, Option<Place>),
    Answered(Response),
}

/// Settles who answers the request, and has members do it, one after the other, if it is for them.
/// `is_untrimmed`: as in [`Wish`]. An error is a refusal, and the model to be named with it.
pub async fn elsewhere(
    id: RequestId,
    app: &App,
    head: &request::Parts,
    body: &Bytes,
    asked: Option<&str>,
    is_untrimmed: bool,
) -> Result<Went, (Option<String>, Refusal)> {
    // Members answer on these paths only, each in one spelling.
    let path = known_spelling(head.uri.path(), &wire::GENERATION_PATHS);
    // One that is too long for members just stays.
    let may_leave = body.len() <= wire::MAX_BODY;
    let wish = Wish { model: asked, is_untrimmed, may_leave, ..Wish::default() };
    // A model is settled here once, for all tries, if the request leaves the choice open.
    let model = match settle(app, path.is_some(), &wish) {
        Ok(Choice::Here(own)) => return Ok(Went::Here(own)),
        Ok(Choice::Member { model, .. }) => model,
        Err(refusal) => return Err((asked.map(cleaned), refusal)),
    };
    let path = path.expect("no member is chosen for another path");
    if body.len() > wire::MAX_BODY {
        return Err((Some(cleaned(&model)), too_large_for_a_member()));
    }
    let fingerprint = Fingerprint::of(path, body, &model);
    let conversation = Conversation { remembered: app.remembered.clone(), fingerprint };
    let mut tries = Tries {
        app,
        head,
        path,
        body,
        // What was asked for, not the first member's name for it: by that one, a model here that
        // is not loaded could look closer than it is, and be loaded for nothing.
        model: asked.map_or(model, Into::into),
        named: asked.is_some(),
        conversation,
        kept: None,
        tried: Vec::new(),
        suspect: None,
        last_refusal: None,
    };
    let (sent, model) = match tries.next() {
        Some(Next::Member(sent, model)) => (sent, model),
        Some(Next::Here(own)) => return Ok(Went::Here(own)),
        // Whoever had it has gone in this moment.
        None => return Err((Some(cleaned(&tries.model)), no_model_loaded())),
    };
    let server = Server::Member(sent.peer());
    let report = Report::queued(id, app.events.clone(), cleaned(&model), Asker::You, server);
    Ok(tries.run(sent, model, report).await)
}

/// Who is to answer as things are now. `is_for_members`: whether they answer on its path.
fn settle(app: &App, is_for_members: bool, wish: &Wish) -> Result<Choice, Refusal> {
    let offers = if is_for_members { app.offers() } else { Vec::new() };
    let standing = |engine| app.queues.standing(engine);
    choose(&app.serving.get(), &standing, &offers, wish).map_err(|nobody| match nobody {
        NoChoice::NotFound { served } => model_not_found(wish.model.unwrap_or_default(), &served),
        NoChoice::SeveralModels { served } => several_models(&served),
        NoChoice::Nothing => no_model_loaded(),
    })
}

/// A request on its way from one machine to the next.
struct Tries<'a> {
    app: &'a App,
    head: &'a request::Parts,
    /// One of `wire::GENERATION_PATHS`.
    path: &'static str,
    /// Every try sends this one, or a copy with the member's own name for the model.
    body: &'a Bytes,
    model: String,
    /// The request named a model, so a member's own name is written into its body too.
    named: bool,
    conversation: Conversation,
    /// Where it waits here if the members fail, from the moment at which it goes to one instead of
    /// waiting here. It is aside, and given up when a member's answer has begun.
    kept: Option<Kept>,
    /// The members that were chosen, whether they could be reached or not.
    tried: Vec<PeerId>,
    /// The member asked last, if it gave this error and nothing has shown yet whose fault it is.
    suspect: Option<(PeerId, StatusCode)>,
    /// Of those that came whole.
    last_refusal: Option<Refused>,
}

/// A place at the engine that was chosen here.
struct Kept {
    own: Own,
    place: Place,
}

/// The machine that a request goes to next.
enum Next {
    Here(Own),
    /// Beside it the name of its model, as it gave it.
    Member(Sent, String),
}

/// Why the next machine gets the request.
#[derive(Default)]
struct Failure {
    fault: Fault,
    /// What it says is about the request itself. Another member would most likely say the same, and
    /// the engine here is the one that counts.
    is_for_here: bool,
    refusal: Option<Refused>,
}

/// What has failed when a member does not answer.
#[derive(Default)]
enum Fault {
    #[default]
    Member,
    /// Nothing: it only has no place or no model just then, or does not take the request.
    Nothing,
    /// The member or the request, which the engine answers with such an error too, for example if
    /// it has a picture and the model takes none. The next member shows which it was.
    Unclear(StatusCode),
}

/// A member's refusal, whole. Of its head there is only what the client may be told: hyper would
/// repeat the version and the words beside the status, too.
struct Refused {
    by: PeerId,
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

type Stream = GivesWay<Box<dyn Io>>;

impl Tries<'_> {
    async fn run(mut self, mut sent: Sent, mut model: String, report: Report) -> Went {
        loop {
            self.tried.push(sent.peer());
            let failure = match self.ask(&sent, &model, &report).await {
                Ok(answer) => {
                    self.blame_suspect();
                    return Went::Answered(self.pass_on(answer, sent, report));
                }
                Err(failure) => failure,
            };
            // Whoever watches the client drops this future if that one has left, but gets to look
            // only when the future waits. All that comes next can be ready at once, the end of
            // another try included. So it waits here, once: nobody else gets the request of
            // someone who has gone, and the member is not taken to have failed.
            yield_now().await;
            self.conversation.forget(sent.peer());
            let is_the_request =
                matches!(failure.fault, Fault::Unclear(error) if self.has_been_said(error));
            if is_the_request {
                self.suspect = None;
            } else {
                self.blame_suspect();
                match failure.fault {
                    Fault::Member => sent.mark_failed(),
                    Fault::Nothing => {}
                    Fault::Unclear(error) => self.suspect = Some((sent.peer(), error)),
                }
            }
            self.last_refusal = failure.refusal.or(self.last_refusal);
            let next = if failure.is_for_here {
                self.at_home().map(Next::Here)
            } else if is_the_request {
                None
            } else {
                self.next()
            };
            if !matches!(next, Some(Next::Member(..))) {
                // No other member will show anything.
                self.blame_suspect();
            }
            (sent, model) = match next {
                Some(Next::Member(sent, model)) => (sent, model),
                Some(Next::Here(own)) => {
                    let (own, place) = self.come_home(own);
                    report.moved(Server::Here(own.engine));
                    return Went::Home(report, own, place);
                }
                None => return Went::Answered(self.nobody_is_left(report)),
            };
            report.moved(Server::Member(sent.peer()));
        }
    }

    /// Who is next, as things are now. `None`: nobody, whatever the reason.
    fn next(&mut self) -> Option<Next> {
        let here = self.app.serving.get();
        let link = self.app.link.get();
        let members = self.app.members.get();
        let offers = link.as_ref().map(|link| link.offers(&members)).unwrap_or_default();
        let wish = Wish {
            model: Some(&self.model),
            conversation: self.conversation.fingerprint.as_ref(),
            remembered: self.conversation.member(),
            tried: &self.tried,
            is_untrimmed: false,
            may_leave: true,
        };
        let standing = |engine| self.standing(engine);
        let (peer, model) = match choose(&here, &standing, &offers, &wish).ok()? {
            Choice::Here(own) => return Some(Next::Here(own)),
            Choice::Member { peer, model } => (peer, model),
        };
        if self.kept.is_none()
            && let Some(own) = at_home(&here, &standing, &self.model)
        {
            let queue = self.app.queues.of(own.engine, &here);
            let Some(place) = queue.enter_aside(&Asker::You) else {
                // As many as may are waiting, and this one is refused like any other.
                return Some(Next::Here(own));
            };
            self.kept = Some(Kept { own, place });
        }
        Some(Next::Member(link?.send_to(peer), model))
    }

    /// How an engine here stands for this request, whose own place is not in its way.
    fn standing(&self, engine: EngineId) -> Standing {
        match &self.kept {
            Some(kept) if kept.own.engine == engine => kept.place.standing(),
            _ => self.app.queues.standing(engine),
        }
    }

    /// The engine here that would answer now.
    fn at_home(&self) -> Option<Own> {
        at_home(&self.app.serving.get(), &|engine| self.standing(engine), &self.model)
    }

    /// Its place at `own`, which would answer now. If that one is busy, the place that it has kept
    /// at another is better, for it came there long ago.
    fn come_home(&mut self, own: Own) -> (Own, Option<Place>) {
        let is_busy = self.standing(own.engine) == Standing::Busy;
        let here = self.app.serving.get();
        let is_here = |kept: &Own| {
            let mut engines = here.iter().filter(|engine| engine.id == kept.engine);
            engines.any(|engine| engine.models.iter().any(|model| model.id == kept.id))
        };
        match self.kept.take() {
            Some(Kept { own: before, place })
                if before.engine == own.engine || is_busy && is_here(&before) =>
            {
                place.back();
                (if before.engine == own.engine { own } else { before }, Some(place))
            }
            _ => {
                let place = self.app.queues.of(own.engine, &here).enter(&Asker::You);
                (own, place)
            }
        }
    }

    /// Whether the member asked before this one gave the same error. Two that do have not both
    /// failed: it is about the request.
    fn has_been_said(&self, error: StatusCode) -> bool {
        self.suspect.is_some_and(|(_, said)| said == error)
    }

    /// The error of the member asked last was its own fault, if it gave one.
    fn blame_suspect(&mut self) {
        if let Some((peer, _)) = self.suspect.take()
            && let Some(link) = self.app.link.get()
        {
            link.mark_failed(peer);
        }
    }

    /// Whether it has a place here, and the model is still here.
    fn can_come_home(&self) -> bool {
        self.kept.is_some() && self.at_home().is_some()
    }

    /// Has a member answer. What is returned has begun: its first bytes have come, or it is whole
    /// and has none.
    async fn ask(
        &self,
        sent: &Sent,
        model: &str,
        report: &Report,
    ) -> Result<Answered<Stream>, Failure> {
        let stream = sent.open().await.map_err(|NotReached| Failure::default())?;
        // At once, for at the next `await` the client may have left.
        report.reached();
        // A member, and older versions of the app, compare the model in the header and in the
        // body strictly: both carry this member's own name for it.
        let body = if self.named {
            let changed = with_model(self.body, model).map_err(|_| Failure::default())?;
            if changed.as_ptr() == self.body.as_ptr() {
                changed
            } else {
                self.app.bodies.instead(self.body.clone(), changed.into())
            }
        } else {
            self.body.clone()
        };
        let request = member_request(self.path, &self.head.headers, model, body);
        let answer = ask(stream, request).await;
        let (mut head, mut pieces) = answer.map_err(|_| Failure::default())?;
        // A change of protocol is the only answer of this kind that hyper does not skip. There is
        // none that the client could go along with.
        if head.status.is_informational() {
            return Err(Failure::default());
        }
        head.headers = first_of_each(&head.headers, BETWEEN_MACHINES);
        let has_no_place = matches!(
            head.status,
            StatusCode::NOT_FOUND | StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
        );
        if has_no_place || head.status.is_server_error() {
            let fault = if has_no_place { Fault::Nothing } else { Fault::Unclear(head.status) };
            // The answer comes from here if no member gives one, so nobody waits for the rest.
            if self.can_come_home() {
                let is_for_here = !has_no_place && self.has_been_said(head.status);
                return Err(Failure { fault, is_for_here, refusal: None });
            }
            // It may be all that the client gets.
            let body = timeout(REFUSAL_TIME, read_refusal(&mut pieces)).await.ok().flatten();
            let response::Parts { status, headers, .. } = head;
            let refusal = body.map(|body| Refused { by: sent.peer(), status, headers, body });
            return Err(Failure { fault, is_for_here: false, refusal });
        }
        if !head.status.is_success() && self.can_come_home() {
            return Err(Failure { fault: Fault::Nothing, is_for_here: true, refusal: None });
        }
        // The engine says 200 before it reads the prompt, so the status alone is no answer.
        pieces.begin().await.map_err(|_| Failure::default())?;
        Ok((head, pieces))
    }

    fn pass_on(self, answer: Answered<Stream>, sent: Sent, report: Report) -> Response {
        let (conversation, is_success) = (self.conversation, answer.0.status.is_success());
        if is_success {
            conversation.put(sent.peer());
        }
        let answering = Answering { sent, conversation, is_success, is_broken: false };
        report.started();
        let written = self.head.extensions.get::<Written>().cloned().unwrap_or_default();
        pass_on(answer, written, report, Some(Taken::Member(answering)))
    }

    /// The client gets the last refusal, if there is one.
    fn nobody_is_left(self, report: Report) -> Response {
        let Some(Refused { by, status, headers, body }) = self.last_refusal else {
            let refusal = Refusal::new(
                StatusCode::BAD_GATEWAY,
                "The machine that has the model could not be reached",
                "server_error",
                "peer_unreachable",
            );
            report.ended(Outcome::Failed { status: refusal.status.as_u16() }, None);
            return refusal.answer();
        };
        if self.tried.last() != Some(&by) {
            report.moved(Server::Member(by));
        }
        report.started();
        report.ended(Outcome::Failed { status: status.as_u16() }, None);
        let mut answer = Response::new(Body::from(body));
        *answer.status_mut() = status;
        *answer.headers_mut() = headers;
        answer
    }
}

/// `None` if it breaks off or is too long.
async fn read_refusal(pieces: &mut Pieces<Stream>) -> Option<Bytes> {
    let mut read = Vec::new();
    let is_whole = pieces.read(&mut read, REFUSAL_LIMIT).await;
    is_whole.then(|| read.into())
}

/// What is remembered of the conversation that a request belongs to: nothing, if that is not known.
struct Conversation {
    remembered: Arc<Mutex<Remembered>>,
    fingerprint: Option<Fingerprint>,
}

impl Conversation {
    /// The member that has it.
    fn member(&self) -> Option<PeerId> {
        self.lock().get(self.fingerprint.as_ref()?, now())
    }

    fn put(&self, peer: PeerId) {
        if let Some(fingerprint) = self.fingerprint {
            self.lock().put(fingerprint, peer, now());
        }
    }

    fn renew(&self, peer: PeerId) {
        if let Some(fingerprint) = &self.fingerprint {
            self.lock().renew(fingerprint, peer, now());
        }
    }

    fn forget(&self, peer: PeerId) {
        if let Some(fingerprint) = &self.fingerprint {
            self.lock().forget(fingerprint, peer);
        }
    }

    /// Nothing panics while it holds the lock, so the table is sound.
    fn lock(&self) -> MutexGuard<'_, Remembered> {
        self.remembered.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn now() -> std::time::Instant {
    Instant::now().into_std()
}

/// A member whose answer has begun, until that is over. Dropping it says that it is.
pub struct Answering {
    sent: Sent,
    conversation: Conversation,
    is_success: bool,
    is_broken: bool,
}

impl Answering {
    /// The answer has broken off. That is told apart from its end, and from a client that leaves.
    pub fn broke_off(&mut self) {
        self.is_broken = true;
    }
}

impl Drop for Answering {
    fn drop(&mut self) {
        let peer = self.sent.peer();
        if self.is_broken {
            self.conversation.forget(peer);
            self.sent.mark_failed();
        } else if self.is_success {
            self.conversation.renew(peer);
        }
    }
}

/// The request as a member gets it. It is another person's machine: beside the body there is
/// nothing for it but the path, what the two headers say about content, and which of its models is
/// meant.
fn member_request(path: &'static str, client: &HeaderMap, model: &str, body: Bytes) -> Request {
    let mut request = Request::new(Body::from(body));
    *request.method_mut() = Method::POST;
    *request.uri_mut() = Uri::from_static(path);
    let headers = request.headers_mut();
    headers.extend(only(client, OF_REQUESTS));
    let model = HeaderValue::from_bytes(model.as_bytes()).expect("a name without controls");
    headers.insert(wire::MODEL_HEADER, model);
    request
}
