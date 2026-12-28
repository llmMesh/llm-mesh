//! The questions that an engine is asked about its models. Each goes over a connection of its own,
//! and none makes the engine load anything.

use std::fmt;
use std::io;
use std::pin::pin;
use std::time::Duration;

use axum::body::{Body, Bytes, to_bytes};
use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, header};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout};

use super::Address;
use super::listing::{Answers, Kind, Listed, Ollama, read_listing};

/// How long an engine may take for all its answers together. Connecting is not part of it.
const ANSWER_WITHIN: Duration = Duration::from_secs(2);
/// The longest answer that is read, in bytes.
pub const ANSWER_LIMIT: usize = 1024 * 1024;
/// Marks what the app sends to an engine, so that it knows its own request if that comes back.
pub const ASKED: &str = "mesh-net-asked";
/// The longest key, in characters.
const KEY_LIMIT: usize = 512;

/// What an engine wants to see before it answers. It goes to that engine and nowhere else.
#[derive(Clone, PartialEq)]
pub struct Key(String);

impl Key {
    /// `None` if it could not stand in a header as it is.
    pub fn new(key: &str) -> Option<Self> {
        let is_fit = key.bytes().all(|b| b.is_ascii_graphic());
        (is_fit && (1..=KEY_LIMIT).contains(&key.len())).then(|| Self(key.into()))
    }

    /// For the file that it is kept in.
    pub(super) fn reveal(&self) -> &str {
        &self.0
    }

    /// What stands in the `Authorization` header.
    pub fn header(&self) -> HeaderValue {
        let mut header =
            HeaderValue::try_from(format!("Bearer {}", self.0)).expect("visible characters");
        header.set_sensitive(true); // so that it is not printed with the headers
        header
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("…")
    }
}

/// Why there is no list of an engine's models.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Silent {
    /// Nothing listens there.
    Refused,
    /// A question got no answer that could be used, so nobody knows. It can be otherwise next time.
    Slow,
    /// It wants a key, and none was sent.
    NeedsKey,
    /// It wants another key than the one that was sent.
    KeyRefused,
    /// Something answers, but no engine, or not one of the kind that was asked for. Also: the
    /// address leads out of the home network.
    NoEngine,
}

/// What the engine is, and which models it has.
pub async fn list(address: &Address, key: Option<&Key>) -> Result<(Kind, Vec<Listed>), Silent> {
    list_within(address, key, None, ANSWER_WITHIN).await
}

/// The same with only the questions that this kind needs. If another kind answers by now, that is
/// `NoEngine`: what is read as loaded is so.
pub async fn list_again(
    address: &Address,
    key: Option<&Key>,
    kind: Kind,
) -> Result<Vec<Listed>, Silent> {
    let (_, models) = list_within(address, key, Some(kind), ANSWER_WITHIN).await?;
    Ok(models)
}

/// The models of an engine that is of no known kind, by the one question that every engine knows.
/// `NoEngine`: it is of another kind by now, or none. An Ollama or an LM Studio is not told apart.
pub async fn list_of_unknown(
    address: &Address,
    key: Option<&Key>,
) -> Result<Vec<Listed>, Silent> {
    let models = Asked { address, key }.ask("/v1/models", &mut { ANSWER_WITHIN }).await?;
    let server = models.server.as_deref();
    let answers = Answers { models: models.said(), server, ollama: None, lm_studio: None };
    match read_listing(&answers) {
        Some((Kind::Other, models)) => Ok(models),
        _ => Err(Silent::NoEngine),
    }
}

/// `known`: the kind that it was, and has to be still.
pub async fn list_within(
    address: &Address,
    key: Option<&Key>,
    known: Option<Kind>,
    mut left: Duration,
) -> Result<(Kind, Vec<Listed>), Silent> {
    let engine = Asked { address, key };
    let models = engine.ask("/v1/models", &mut left).await?;
    let read = |ollama, lm_studio| {
        let server = models.server.as_deref();
        let answers = Answers { models: models.said(), server, ollama, lm_studio };
        read_listing(&answers).ok_or(Silent::NoEngine)
    };
    let first = read(None, None)?;
    // These two are known by that answer alone. Any other has to deny being one of those that list
    // what they have not loaded, for there may be one of these by now.
    let is_enough =
        first.0 == Kind::LlamaCpp || matches!(known, Some(Kind::LlamaCpp | Kind::Vllm));
    let listing = if is_enough {
        first
    } else if is_ollama(&engine, known, &mut left).await? {
        let tags = engine.ask("/api/tags", &mut left).await?;
        // Last, for this is what may have changed when a request follows.
        let running = engine.ask("/api/ps", &mut left).await?;
        read(Some(Ollama { tags: tags.said(), running: running.said() }), None)?
    } else {
        let lm_studio = engine.ask("/api/v1/models", &mut left).await?;
        read(None, Some(lm_studio.said()))?
    };
    let is_as_known = known.is_none_or(|kind| kind == listing.0);
    if is_as_known { Ok(listing) } else { Err(Silent::NoEngine) }
}

/// Whether to go on as with an Ollama. One that was an Ollama shows by its next answers whether it
/// still is.
async fn is_ollama(
    engine: &Asked<'_>,
    known: Option<Kind>,
    left: &mut Duration,
) -> Result<bool, Silent> {
    match known {
        Some(Kind::Ollama) => Ok(true),
        Some(Kind::LmStudio) => Ok(false),
        _ => Ok(tells_a_version(engine.ask("/api/version", left).await?.said())),
    }
}

/// Whether this is how Ollama tells its version.
fn tells_a_version(answer: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Version {
        #[serde(rename = "version")]
        _text: String,
    }
    // serde takes a list for an object too.
    answer.trim_ascii_start().starts_with(b"{") && serde_json::from_slice::<Version>(answer).is_ok()
}

struct Asked<'a> {
    address: &'a Address,
    key: Option<&'a Key>,
}

struct Answer {
    status: StatusCode,
    server: Option<String>,
    body: Bytes,
}

impl Answer {
    /// What it says to the question. Any status but 200 says that there is no such thing, and a
    /// redirect is not followed.
    fn said(&self) -> &[u8] {
        if self.status == StatusCode::OK { &self.body } else { &[] }
    }
}

impl Asked<'_> {
    /// Asks one question, and takes from `left` the time that the answer took. An error means that
    /// it is not answered, which says nothing about what is there.
    async fn ask(&self, path: &'static str, left: &mut Duration) -> Result<Answer, Silent> {
        let stream = self.address.connect().await.map_err(|error| why_silent(&error))?;
        let started = Instant::now();
        let answer = timeout(*left, exchange(stream, self.request(path))).await;
        *left = left.saturating_sub(started.elapsed());
        let answer = answer.ok().flatten().ok_or(Silent::Slow)?;
        match answer.status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(match self.key {
                None => Silent::NeedsKey,
                Some(_) => Silent::KeyRefused,
            }),
            StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS => Err(Silent::Slow),
            status if status.is_server_error() => Err(Silent::Slow),
            _ => Ok(answer),
        }
    }

    fn request(&self, path: &'static str) -> Request {
        let host = HeaderValue::try_from(self.address.to_string()).expect("a host and a port");
        let request = Request::get(path)
            .header(header::HOST, host)
            .header(header::CONNECTION, "close")
            .header(ASKED, "1");
        let mut request = request.body(Body::empty()).expect("a path and headers");
        if let Some(key) = self.key {
            request.headers_mut().insert(header::AUTHORIZATION, key.header());
        }
        request
    }
}

pub fn why_silent(error: &io::Error) -> Silent {
    match error.kind() {
        io::ErrorKind::ConnectionRefused => Silent::Refused,
        io::ErrorKind::PermissionDenied => Silent::NoEngine, // so `connect` says "not at home"
        _ => Silent::Slow,
    }
}

/// Sends the request and reads the whole answer. `None` if the connection breaks before its end,
/// or if it is too long.
async fn exchange(stream: TcpStream, request: Request) -> Option<Answer> {
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await.ok()?;
    let mut answer = pin!(async {
        let (head, body) = sender.send_request(request).await.ok()?.into_parts();
        let body = to_bytes(Body::new(body), ANSWER_LIMIT).await.ok()?;
        let server = head.headers.get(header::SERVER).and_then(|server| server.to_str().ok());
        Some(Answer { status: head.status, server: server.map(Into::into), body })
    });
    // The connection moves only while it is polled, and can end before all of the answer is taken.
    tokio::select! {
        answer = &mut answer => answer,
        _ = connection => answer.await,
    }
}
