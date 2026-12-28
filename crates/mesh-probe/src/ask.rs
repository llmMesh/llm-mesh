//! `ask`: has a member's model answer a prompt, and says how that went. The peer protocol from the
//! side that asks: names, headers and limits are those of `wire`.

use std::cell::Cell;
use std::fmt;
use std::num::NonZeroU32;
use std::time::Duration;

use http_body_util::{BodyExt, Empty, Full};
use hyper::body::{Body, Bytes, Incoming as AnswerBody};
use hyper::client::conn::http1;
use hyper::header::{ACCEPT, CONTENT_TYPE, HeaderValue};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use mesh_net::wire::{self, PeerStatus, StatusLines};
use mesh_net::{InviteCode, MemberState, MemberStream, Need, OpenError, PeerId, Streams};
use serde_json::value::RawValue;
use tokio::time::{Instant, sleep, timeout, timeout_at};

use crate::answer::{CHAT, Desk, field, is_same};
use crate::report::{Lines, Report, foreign, quoted, secs};
use crate::session::Session;

/// Between two rounds of looking for a member that has the model.
const LOOK_AGAIN: Duration = Duration::from_millis(500);
/// How long a member may take to say its status.
const STATUS_WITHIN: Duration = Duration::from_secs(5);
/// How long the member has to ask who this is. The app names whoever asks by what it said of itself
/// before, so a request that comes sooner has no name there.
const KNOWN_WITHIN: Duration = Duration::from_secs(2);
/// How long it may take to show that a member is gone whose answer ended early.
const GONE_WITHIN: Duration = Duration::from_secs(1);

/// How much of an answer is shown, in characters.
const SHOWN: usize = 2000;
/// How much more is kept, so that a code that the cut would go through is still seen.
const KEPT: usize = SHOWN + 200;
/// The longest line of a streamed answer that is read, in bytes.
const MAX_LINE: usize = 1024 * 1024;
/// How much of a refusal is read, in bytes. The rest is cut.
const MAX_REFUSAL: usize = 64 * 1024;

#[derive(Debug)]
pub struct Ask {
    pub model: String,
    pub prompt: Prompt,
    /// For how long a member that has the model is looked for.
    pub wait: Duration,
    /// For how long its answer is waited for, all of it.
    pub answer: Duration,
    /// How long the answer may be. Without it, that is up to the model.
    pub max_tokens: Option<NonZeroU32>,
}

/// Is nowhere shown.
pub struct Prompt(pub String);

impl fmt::Debug for Prompt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("…")
    }
}

/// Asks the first member that has the model. Returns whether a whole answer came.
pub fn run(session: &Session, report: &mut Report, ask: &Ask) -> bool {
    // It has no model to offer, but says who it is.
    let desk = Desk::new(session.name, None, session.lines);
    let incoming = session.node.take_incoming();
    let work = || async {
        tokio::select! {
            () = desk.serve(incoming.expect("nobody else takes them")) => false,
            is_whole = find_and_ask(session, ask, &desk) => is_whole,
        }
    };
    let (_, is_whole) = session.beside(report, work);
    is_whole == Some(true)
}

/// Why nobody has been asked yet. The later ones are nearer to it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum NotYet {
    NoMember,
    NoStatus,
    NoModel,
    NotSharing,
    NoDirectLink,
    /// It has the model and is on a direct link, but the stream for the request did not open.
    NotOpened,
}

impl From<OpenError> for NotYet {
    fn from(error: OpenError) -> Self {
        match error {
            OpenError::NotMember => Self::NoMember,
            OpenError::NoDirectLink => Self::NoDirectLink,
            OpenError::NotConnected
            | OpenError::Refused
            | OpenError::TimedOut
            | OpenError::Stopped => Self::NotOpened,
        }
    }
}

impl NotYet {
    fn name(self) -> &'static str {
        match self {
            Self::NoMember => "no_member",
            Self::NoStatus => "no_status",
            Self::NoModel => "no_model",
            Self::NotSharing => "not_sharing",
            Self::NoDirectLink => "no_direct_link",
            Self::NotOpened => "not_opened",
        }
    }
}

async fn find_and_ask(session: &Session<'_>, ask: &Ask, desk: &Desk) -> bool {
    let not_yet = Cell::new(NotYet::NoMember);
    let search = async {
        loop {
            let mut nearest = NotYet::NoMember;
            for peer in verified(session) {
                match look(&session.node.streams(), peer, &ask.model, desk).await {
                    Ok(found) => return (peer, found),
                    Err(reason) => nearest = nearest.max(reason),
                }
            }
            not_yet.set(nearest);
            sleep(LOOK_AGAIN).await;
        }
    };
    let Ok((peer, (stream, model))) = timeout(ask.wait, search).await else {
        let reason = not_yet.get().name();
        session.lines.say(&format!("NOT_ASKED reason={reason}"));
        return false;
    };
    let begun = Instant::now();
    let shown = foreign(&model);
    let what = format!("ASKED peer={peer} model={shown}");
    session.lines.say(&what);
    let until = begun + ask.answer;
    let body = body_for(&model, &ask.prompt, ask.max_tokens);
    let (status, outcome) = exchange(stream, &model, body, until, session.lines).await;
    // Before it is looked whether the member is gone, which can take a second.
    let took = secs(begun.elapsed());
    let outcome = match outcome {
        Outcome::Cut if is_gone(session, peer).await => "gone",
        Outcome::Cut => "broke_off",
        Outcome::TooSlow => "too_slow",
        Outcome::Refused => "refused",
        Outcome::Whole => "whole",
    };
    let status = status.map_or("none".into(), |status| status.as_u16().to_string());
    let what = format!("ANSWERED status={status} secs={took} outcome={outcome}");
    session.lines.say(&what);
    outcome == "whole"
}

fn verified(session: &Session) -> Vec<PeerId> {
    let status = session.node.status();
    let members = status.networks.iter().flat_map(|network| &network.members);
    members
        .filter(|member| member.state == MemberState::Verified)
        .map(|member| member.peer_id)
        .collect()
}

/// Whether the member has left the network or lost its connection, rather than only ended the stream.
/// The stream may end a moment before that shows.
async fn is_gone(session: &Session<'_>, peer: PeerId) -> bool {
    let gone = async {
        while verified(session).contains(&peer) {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(GONE_WITHIN, gone).await.is_ok()
}

/// A stream to ask `peer` on and the name that it has for the model, if it can be asked.
async fn look(
    streams: &Streams,
    peer: PeerId,
    model: &str,
    desk: &Desk,
) -> Result<(MemberStream, String), NotYet> {
    let status = timeout(STATUS_WITHIN, status_of(streams, peer)).await;
    let status = status.ok().flatten().ok_or(NotYet::NoStatus)?;
    // First: the app names no model then.
    if !status.sharing {
        return Err(NotYet::NotSharing);
    }
    let is_wanted = |found: &wire::PeerModel| is_same(&found.name, model);
    let found = status.models.into_iter().find(is_wanted);
    let found = found.ok_or(NotYet::NoModel)?;
    // Before the stream is opened: the other end holds it only once the request is there, and until
    // then a better connection can cut it.
    let _ = timeout(KNOWN_WITHIN, desk.has_told(peer)).await;
    let stream = streams.open(peer, Need::Direct).await?;
    Ok((stream, found.name))
}

/// The first status that `peer` says. The stream ends with that.
async fn status_of(streams: &Streams, peer: PeerId) -> Option<PeerStatus> {
    let stream = streams.open(peer, Need::Any).await.ok()?;
    let request = Request::get(wire::STATUS_PATH).body(Empty::<Bytes>::new());
    let work = send(
        stream,
        request.expect("a fixed request is sound"),
        Instant::now() + STATUS_WITHIN,
        async |answer| {
            let mut body = answer.into_body();
            let mut lines = StatusLines::default();
            while let Some(Ok(frame)) = body.frame().await {
                let Some(bytes) = frame.data_ref() else {
                    continue;
                };
                if let Some(status) = lines.push(bytes).ok()?.pop() {
                    return Some(status);
                }
            }
            None
        },
    );
    work.await?
}

/// Sends the one request of a stream and has `read` read the answer. `None` if none has begun by
/// `until`. How long `read` takes is its own affair.
///
/// This side stays open for as long as that takes: the other end would take its end for ours.
async fn send<B, T>(
    stream: MemberStream,
    request: Request<B>,
    until: Instant,
    read: impl AsyncFnOnce(Response<AnswerBody>) -> T,
) -> Option<T>
where
    B: Body<Data = Bytes, Error: std::error::Error + Send + Sync> + 'static,
{
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await.ok()?;
    let exchange = async {
        let answer = timeout_at(until, sender.send_request(request));
        let answer = answer.await.ok()?.ok()?;
        Some(read(answer).await)
    };
    // The connection does the reading and writing. It can be over before all it has read is taken.
    let connection = async {
        let _ = connection.await;
        std::future::pending::<()>().await;
    };
    tokio::select! {
        done = exchange => done,
        () = connection => None,
    }
}

enum Outcome {
    Whole,
    Refused,
    /// It ended before its end.
    Cut,
    /// It has not ended in time.
    TooSlow,
}

fn body_for(model: &str, prompt: &Prompt, max_tokens: Option<NonZeroU32>) -> String {
    let (name, prompt) = (quoted(model), quoted(&prompt.0));
    let messages = format!(r#"[{{"role":"user","content":{prompt}}}]"#);
    let limit = max_tokens.map_or(String::new(), |count| format!(r#""max_tokens":{count},"#));
    format!(r#"{{"model":{name},"stream":true,{limit}"messages":{messages}}}"#)
}

/// Asks, and prints what comes until `until`. Returns the status too, if there was an answer.
async fn exchange(
    stream: MemberStream,
    model: &str,
    body: String,
    until: Instant,
    lines: &Lines,
) -> (Option<StatusCode>, Outcome) {
    // A status has no name with control characters, and all else can be in a header.
    let Ok(name) = HeaderValue::from_bytes(model.as_bytes()) else {
        return (None, Outcome::Cut);
    };
    let request = Request::post(CHAT)
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "text/event-stream")
        .header(wire::MODEL_HEADER, name)
        .body(Full::<Bytes>::from(body))
        .expect("its parts are sound");
    let answered = send(stream, request, until, async |answer| {
        let status = answer.status();
        let outcome = if status == StatusCode::OK {
            read_answer(answer.into_body(), until, lines).await
        } else {
            read_refusal(answer.into_body(), until, lines).await
        };
        (Some(status), outcome)
    });
    answered.await.unwrap_or_else(|| {
        let is_late = Instant::now() >= until;
        let outcome = if is_late {
            Outcome::TooSlow
        } else {
            Outcome::Cut
        };
        (None, outcome)
    })
}

/// Shows as much as there is by `until`: that it is a refusal is known already.
async fn read_refusal(mut body: AnswerBody, until: Instant, lines: &Lines) -> Outcome {
    let mut read = Vec::new();
    while read.len() < MAX_REFUSAL
        && let Ok(Some(Ok(frame))) = timeout_at(until, body.frame()).await
    {
        let bytes = frame.data_ref().map_or(&[][..], |bytes| bytes);
        read.extend_from_slice(&bytes[..bytes.len().min(MAX_REFUSAL - read.len())]);
    }
    let mut text = Text::default();
    text.push(&String::from_utf8_lossy(&read));
    lines.say(&text.line());
    Outcome::Refused
}

async fn read_answer(mut body: AnswerBody, until: Instant, lines: &Lines) -> Outcome {
    let (mut events, mut text) = (Events::default(), Text::default());
    let mut pieces = 0_u64;
    let ended = loop {
        let frame = match timeout_at(until, body.frame()).await {
            Err(_) => break Outcome::TooSlow,
            Ok(None) if events.is_done && !events.has_failed => break Outcome::Whole,
            Ok(None | Some(Err(_))) => break Outcome::Cut,
            Ok(Some(Ok(frame))) => frame,
        };
        let Some(bytes) = frame.data_ref() else {
            continue;
        };
        let Some(new) = events.push(bytes) else {
            break Outcome::Cut;
        };
        for piece in new {
            pieces += 1;
            if pieces == 1 {
                lines.say("FIRST_PIECE");
            }
            text.push(&piece);
        }
    };
    lines.say(&format!("PIECE n={pieces}"));
    lines.say(&text.line());
    ended
}

/// Reads a streamed answer.
#[derive(Default)]
struct Events {
    /// The line that is not over yet.
    begun: Vec<u8>,
    /// The answer said that this was all.
    is_done: bool,
    /// The answer said that something went wrong on the way.
    has_failed: bool,
}

impl Events {
    /// The pieces of text that end in `bytes`. `None` if a line is too long.
    fn push(&mut self, bytes: &[u8]) -> Option<Vec<String>> {
        let mut pieces = Vec::new();
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            if self.begun.len() + part.len() > MAX_LINE {
                return None;
            }
            self.begun.extend_from_slice(part);
            if part.ends_with(b"\n") {
                let line = std::mem::take(&mut self.begun);
                pieces.extend(self.line(&String::from_utf8_lossy(&line)));
            }
        }
        Some(pieces)
    }

    fn line(&mut self, line: &str) -> Option<String> {
        let data = line.strip_prefix("data:")?.trim();
        if data == "[DONE]" {
            self.is_done = true;
            return None;
        }
        let error = field(data, "error").ok()?;
        self.has_failed |= error.is_some_and(|error| error != "null");
        let choices: Vec<&RawValue> = serde_json::from_str(field(data, "choices").ok()??).ok()?;
        let delta = field(choices.first()?.get(), "delta").ok()??;
        // What a model thinks comes under a name of its own, and before the rest.
        let text = |name| {
            let text: String = serde_json::from_str(field(delta, name).ok()??).ok()?;
            (!text.is_empty()).then_some(text)
        };
        text("content").or_else(|| text("reasoning_content"))
    }
}

/// The begin of a text that a member sent, and the length of all of it.
#[derive(Default)]
struct Text {
    kept: String,
    chars: usize,
}

impl Text {
    fn push(&mut self, text: &str) {
        let room = KEPT.saturating_sub(self.chars);
        self.kept.extend(text.chars().take(room));
        self.chars += text.chars().count();
    }

    fn line(&self) -> String {
        let end = self.kept.char_indices().nth(SHOWN);
        let end = end.map_or(self.kept.len(), |(at, _)| at);
        let has_code = InviteCode::find_in(&self.kept).is_some();
        let shown = if has_code {
            &self.kept
        } else {
            &self.kept[..end]
        };
        format!("TEXT chars={} text={}", self.chars, foreign(shown))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_member_whose_stream_does_not_open_is_not_said_to_be_missing() {
        for (error, reason) in [
            (OpenError::NotMember, "no_member"),
            (OpenError::NoDirectLink, "no_direct_link"),
            (OpenError::NotConnected, "not_opened"),
            (OpenError::Refused, "not_opened"),
            (OpenError::TimedOut, "not_opened"),
        ] {
            assert_eq!(NotYet::from(error).name(), reason, "{error:?}");
        }
        // It was as good as asked.
        assert!(NotYet::NotOpened > NotYet::NoDirectLink);
        let help = include_str!("help.txt");
        assert!(help.contains("|no_direct_link|not_opened"));
    }

    fn event(delta: &str) -> String {
        format!("data: {{\"choices\":[{{\"index\":0,\"delta\":{delta}}}]}}\n\n")
    }

    #[test]
    fn what_is_asked_may_hold_any_character() {
        for (prompt, written) in [
            (r#"a "b" \ c/d"#, r#"a \"b\" \\ c/d"#),
            ("Zoé 🦀", "Zoé 🦀"),
            (
                "a\nb\r\tc\0\u{8}\u{c}",
                r"a\nb\u000d\u0009c\u0000\u0008\u000c",
            ),
            (
                "a\u{202e}b\u{2028}\u{85}\u{7f}",
                r"a\u202eb\u2028\u0085\u007f",
            ),
        ] {
            let body = body_for("é \"x\"", &Prompt(prompt.into()), None);
            let messages = format!(r#"[{{"role":"user","content":"{written}"}}]"#);
            let expected = format!(r#"{{"model":"é \"x\"","stream":true,"messages":{messages}}}"#);
            assert_eq!(body, expected);
        }
        let body = body_for("x", &Prompt("y".into()), NonZeroU32::new(40));
        let messages = r#"[{"role":"user","content":"y"}]"#;
        let expected =
            format!(r#"{{"model":"x","stream":true,"max_tokens":40,"messages":{messages}}}"#);
        assert_eq!(body, expected);
    }

    #[test]
    fn a_piece_may_hold_any_character() {
        for (content, text) in [
            (
                r#""\ud83e\udd80 \/ \b\f\u00E9 \"x\" \\""#,
                "🦀 / \u{8}\u{c}é \"x\" \\",
            ),
            (r#""a\r\n\tb""#, "a\r\n\tb"),
        ] {
            let mut events = Events::default();
            let line = event(&format!(r#"{{"content":{content}}}"#));
            assert_eq!(events.push(line.as_bytes()).unwrap(), [text]);
        }
    }

    /// A member can send what it likes: it is passed over, and what follows is still read.
    #[test]
    fn an_event_of_another_shape_is_no_piece() {
        let mut events = Events::default();
        let deep = "[".repeat(1 << 18) + &"]".repeat(1 << 18);
        let lines = [
            "data: ".into(),
            "data: 7".into(),
            "data: []".into(),
            "data: {".into(),
            r#"data: {"choices":7}"#.into(),
            r#"data: {"choices":[]}"#.into(),
            r#"data: {"choices":[7]}"#.into(),
            r#"data: {"choices":[{"delta":null}]}"#.into(),
            r#"data: {"choices":[{"delta":{"content":7}}]}"#.into(),
            r#"data: {"choices":[{"delta":{"content":"\ug000"}}]}"#.into(),
            format!("data: {deep}"),
            format!(r#"data: {{"choices":{deep}}}"#),
            r#"data: {"error":null}"#.into(),
        ];
        for line in lines {
            assert!(
                events
                    .push(format!("{line}\n\n").as_bytes())
                    .unwrap()
                    .is_empty()
            );
        }
        assert!(!events.has_failed && !events.is_done);
        let last = format!(
            r#"data: {{"x":{deep},"choices":[{{"delta":{{"content":7,"reasoning_content":"on"}}}},7]}}"#
        );
        assert_eq!(events.push(format!("{last}\n").as_bytes()).unwrap(), ["on"]);
    }

    /// Wherever the bytes are cut on their way.
    #[test]
    fn the_pieces_of_an_answer() {
        let answer = [
            ": a comment\n\n".to_owned(),
            event(r#"{"role":"assistant","content":null}"#),
            event(r#"{"reasoning_content":"hm"}"#),
            event(r#"{"content":"Zoé"}"#),
            event(r#"{"content":""}"#),
            event(r#"{"content":" \n"}"#),
            "data: {\"choices\":[],\"usage\":{}}\r\n\r\n".into(),
            "data: [DONE]\n\n".into(),
        ]
        .concat();
        for size in [1, 2, 7, answer.len()] {
            let mut events = Events::default();
            let chunks = answer.as_bytes().chunks(size);
            let pieces: Vec<_> = chunks.flat_map(|part| events.push(part).unwrap()).collect();
            assert_eq!(pieces, ["hm", "Zoé", " \n"], "{size}");
            assert!(events.is_done && !events.has_failed);
        }
        let mut events = Events::default();
        events
            .push(b"data: {\"error\":{\"message\":\"x\"}}\n\n")
            .unwrap();
        assert!(events.has_failed && !events.is_done);
    }

    #[test]
    fn a_line_without_an_end_is_not_kept() {
        let mut events = Events::default();
        assert!(events.push(&vec![b'x'; MAX_LINE]).is_some());
        assert!(events.push(b"x").is_none());
    }

    #[test]
    fn a_long_text_is_cut_and_its_length_is_said() {
        let mut text = Text::default();
        for _ in 0..SHOWN {
            text.push("éa");
        }
        let expected = format!("TEXT chars=4000 text=\"{}\"", "éa".repeat(SHOWN / 2));
        assert_eq!(text.line(), expected);
    }

    #[test]
    fn a_code_is_not_shown_even_where_the_text_is_cut() {
        for before in [0, SHOWN - 20] {
            let mut text = Text::default();
            text.push(&"é".repeat(before));
            text.push(&InviteCode::generate().to_string());
            let line = text.line();
            assert!(line.contains("not shown"), "after {before}");
            assert!(line.len() < 200, "after {before}");
        }
    }
}
