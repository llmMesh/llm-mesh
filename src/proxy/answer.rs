//! The answer of the engine, or of a member, on its way to the client: each piece is passed on as
//! it comes, and only looked at for the figures. What is streamed to a member goes on in whole
//! events, as they are made for it.

use std::future::poll_fn;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::{Duration, Instant};

use axum::BoxError;
use axum::body::{Body, Bytes, HttpBody};
use axum::http::{HeaderMap, StatusCode, header};
use hyper::body::{Frame, Incoming, SizeHint};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;

use super::contract::{Figures, Outcome};
use super::elsewhere::Answering;
use super::outgoing::{Outgoing, TooLong};
use super::queue::Turn;
use super::reader::{StreamReader, figures_of_answer};
use super::report::Report;
use super::socket::{Io, Written};

/// The longest answer that is not streamed and still read for its figures, in bytes.
const ANSWER_LIMIT: usize = 8 * 1024 * 1024;
/// The shortest time between two reports of progress.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);

/// The connection of one request to whoever answers it. It moves only while it is driven, and
/// dropping it closes the stream at once, which tells the other end to stop.
pub struct Connection<S: Io>(Option<http1::Connection<TokioIo<S>, Body>>);

impl<S: Io> Connection<S> {
    pub fn new(connection: http1::Connection<TokioIo<S>, Body>) -> Self {
        Self(Some(connection))
    }

    /// Sends and receives what it can. An error reaches whoever waits for the answer.
    pub fn drive(&mut self, cx: &mut Context<'_>) {
        if let Some(connection) = &mut self.0
            && Pin::new(connection).poll(cx).is_ready()
        {
            self.0 = None;
        }
    }
}

/// The rest of an answer as it comes in. Dropping it closes the stream it comes on.
pub struct Pieces<S: Io> {
    connection: Connection<S>,
    body: Incoming,
    /// What `begin` got. It comes before the rest.
    first: Option<Bytes>,
}

impl<S: Io> Pieces<S> {
    pub fn new(connection: Connection<S>, body: Incoming) -> Self {
        Self { connection, body, first: None }
    }

    /// Waits for the first bytes, or for an end without any. They are kept for `poll_next`.
    pub async fn begin(&mut self) -> hyper::Result<()> {
        self.first = poll_fn(|cx| self.poll_next(cx)).await.transpose()?;
        Ok(())
    }

    pub fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<hyper::Result<Bytes>>> {
        if let Some(first) = self.first.take() {
            return Poll::Ready(Some(Ok(first)));
        }
        let mut piece = Pin::new(&mut self.body).poll_frame(cx);
        if piece.is_pending() {
            // Asking is what lets the connection read on, so it comes first.
            self.connection.drive(cx);
            piece = Pin::new(&mut self.body).poll_frame(cx);
        }
        // Trailers can only follow the last piece. They are not passed on.
        piece.map(|frame| frame?.map(|frame| frame.into_data().ok()).transpose())
    }

    /// Reads on into `read` until the end, but no more than `most` bytes. Returns whether that is
    /// all of it: it may be longer, or break off. If this is dropped, `read` has what came.
    pub async fn read(&mut self, read: &mut Vec<u8>, most: usize) -> bool {
        while let Some(piece) = poll_fn(|cx| self.poll_next(cx)).await {
            let Ok(piece) = piece else { return false };
            let fits = piece.len().min(most - read.len());
            read.extend_from_slice(&piece[..fits]);
            if fits < piece.len() {
                return false;
            }
        }
        true
    }

    /// Whether it is known that nothing more comes.
    fn is_end(&self) -> bool {
        self.first.is_none() && self.body.is_end_stream()
    }

    /// How much is still to come, as far as that is known.
    fn size_hint(&self) -> SizeHint {
        let (rest, first) = (self.body.size_hint(), self.first.as_ref().map_or(0, Bytes::len));
        let mut hint = SizeHint::new();
        if let Some(upper) = rest.upper() {
            hint.set_upper(upper + first as u64);
        }
        hint.set_lower(rest.lower() + first as u64);
        hint
    }
}

/// What a request takes up until its end. Dropping it gives that back.
pub enum Taken {
    /// Its turn at the engine here.
    Turn { _turn: Turn },
    /// The member that answers.
    Member(Answering),
}

/// The body of the answer to the client.
pub struct AnswerBody<S: Io> {
    /// `None` once the answer has ended.
    passing: Option<Passing<S>>,
    /// The answer broke off, and the client is still to be told.
    broken: Option<Broken>,
}

struct Broken {
    error: BoxError,
    /// The server has been given the time to send what came before.
    has_waited: bool,
}

/// An answer under way. The fields are dropped in this order: whoever answers is let go, the
/// request has its end, and the next one starts.
struct Passing<S: Io> {
    pieces: Pieces<S>,
    status: StatusCode,
    reading: Reading,
    /// Makes what goes on to a member. Without it everything goes on as it comes.
    outgoing: Option<Outgoing>,
    /// What has been written to the client.
    written: Written,
    /// How often everything had been written when the closing event was passed on.
    closed_at: Option<u64>,
    report: Report,
    taken: Option<Taken>,
}

/// The copy the figures are read from.
enum Reading {
    Events { reader: StreamReader, reported: u32, reported_at: Option<Instant> },
    Whole(Vec<u8>),
    /// It holds no figures, or is too long to be read.
    Nothing,
}

impl<S: Io> AnswerBody<S> {
    pub fn new(
        pieces: Pieces<S>,
        status: StatusCode,
        headers: &HeaderMap,
        written: Written,
        report: Report,
        taken: Option<Taken>,
    ) -> Self {
        let reading = if !status.is_success() {
            Reading::Nothing
        } else if is_event_stream(headers) {
            Reading::Events { reader: StreamReader::new(), reported: 0, reported_at: None }
        } else {
            Reading::Whole(Vec::new())
        };
        let (outgoing, closed_at) = (None, None);
        let passing =
            Passing { pieces, status, reading, outgoing, written, closed_at, report, taken };
        let mut answer = Self { passing: Some(passing), broken: None };
        answer.end_if_complete();
        answer
    }

    /// Has only that go on which `outgoing` makes of it.
    pub fn through(mut self, outgoing: Outgoing) -> Self {
        if let Some(passing) = &mut self.passing {
            passing.outgoing = Some(outgoing);
        }
        self
    }

    /// Once the last byte is out the server drops this without asking whether there is more,
    /// so the end has to be noticed with the last piece.
    fn end_if_complete(&mut self) {
        if self.passing.as_ref().is_some_and(|passing| passing.pieces.is_end()) {
            self.end(false);
        }
    }

    fn end(&mut self, cut: bool) {
        let Some(passing) = self.passing.take() else { return };
        let Passing { pieces, status, reading, report, mut taken, .. } = passing;
        drop(pieces);
        if cut && let Some(Taken::Member(member)) = &mut taken {
            member.broke_off();
        }
        let outcome = if cut {
            Outcome::CutOff
        } else if status.is_success() {
            Outcome::Done
        } else {
            Outcome::Failed { status: status.as_u16() }
        };
        report.ended(outcome, reading.finish());
    }

    fn break_off(&mut self, error: impl Into<BoxError>) {
        self.end(true);
        self.broken = Some(Broken { error: error.into(), has_waited: false });
    }
}

/// The server drops the answer of a client that has left. If that one had the closing event, it
/// has all it was waiting for: many clients close without reading on to the end of the message.
impl<S: Io> Drop for AnswerBody<S> {
    fn drop(&mut self) {
        if self.passing.as_ref().is_some_and(Passing::has_closed) {
            self.end(false);
        }
    }
}

impl<S: Io> HttpBody for AnswerBody<S> {
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        loop {
            if let Some(Broken { error, has_waited }) = self.broken.take() {
                if has_waited {
                    return Poll::Ready(Some(Err(error)));
                }
                // The server drops what it has not sent yet when it is told of an error, so
                // it is told at the next poll, after it has sent what came before.
                self.broken = Some(Broken { error, has_waited: true });
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            let Some(passing) = &mut self.passing else { return Poll::Ready(None) };
            match ready!(passing.pieces.poll_next(cx)) {
                Some(Ok(piece)) => {
                    let (piece, goes_on) = passing.take(piece);
                    match goes_on {
                        Ok(()) => self.end_if_complete(),
                        Err(too_long) => self.break_off(too_long),
                    }
                    // An empty one is not passed on: no event is whole yet.
                    if !piece.is_empty() {
                        return Poll::Ready(Some(Ok(Frame::data(piece))));
                    }
                }
                Some(Err(error)) => self.break_off(error),
                None => self.end(false),
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.passing.is_none() && self.broken.is_none()
    }

    /// Lets the server say the length of an answer whose length whoever answers said.
    fn size_hint(&self) -> SizeHint {
        match &self.passing {
            Some(passing) if passing.outgoing.is_none() => passing.pieces.size_hint(),
            Some(_) => SizeHint::default(),
            None if self.broken.is_some() => SizeHint::default(),
            None => SizeHint::with_exact(0),
        }
    }
}

impl<S: Io> Passing<S> {
    /// What goes on once this piece has come, which can be nothing, and whether more can follow.
    fn take(&mut self, piece: Bytes) -> (Bytes, Result<(), TooLong>) {
        self.reading.take(&piece, &self.report);
        let (piece, goes_on) = match self.outgoing.take() {
            None => (piece, Ok(())),
            Some(mut outgoing) => match outgoing.feed(&piece) {
                Ok(events) => {
                    self.outgoing = Some(outgoing);
                    (events.into(), Ok(()))
                }
                Err(too_long) => (outgoing.finish().into(), Err(too_long)),
            },
        };
        // Read and passed on alike once the piece that ends it is there.
        if self.closed_at.is_none() && self.reading.is_closed() {
            self.closed_at = Some(self.written.count());
        }
        (piece, goes_on)
    }

    /// Whether the closing event is with the client, whole.
    fn has_closed(&self) -> bool {
        self.closed_at.is_some_and(|before| self.written.count() > before)
    }
}

impl Reading {
    fn take(&mut self, piece: &[u8], report: &Report) {
        match self {
            Self::Events { reader, reported, reported_at } => {
                let now = Instant::now();
                let tokens = reader.feed(piece, now);
                let due = reported_at.is_none_or(|at| now - at >= PROGRESS_INTERVAL);
                if tokens != *reported && due {
                    report.progress(tokens, now);
                    (*reported, *reported_at) = (tokens, Some(now));
                }
            }
            Self::Whole(read) if read.len() + piece.len() > ANSWER_LIMIT => *self = Self::Nothing,
            Self::Whole(read) => read.extend_from_slice(piece),
            Self::Nothing => {}
        }
    }

    /// Whether the event that ends a streamed answer has been read.
    fn is_closed(&self) -> bool {
        matches!(self, Self::Events { reader, .. } if reader.is_closed())
    }

    fn finish(self) -> Option<Figures> {
        match self {
            Self::Events { reader, .. } => reader.finish(),
            Self::Whole(read) => figures_of_whole(&read),
            Self::Nothing => None,
        }
    }
}

/// Those of an answer that is not streamed, unless it is too long to be read for them.
pub fn figures_of_whole(answer: &[u8]) -> Option<Figures> {
    if answer.len() > ANSWER_LIMIT { None } else { figures_of_answer(answer) }
}

pub fn is_event_stream(headers: &HeaderMap) -> bool {
    const EVENTS: &[u8] = b"text/event-stream";
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|kind| kind.as_bytes().get(..EVENTS.len()))
        .is_some_and(|kind| kind.eq_ignore_ascii_case(EVENTS))
}
