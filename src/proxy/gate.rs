//! The gate that lets the endpoint close only when nobody is owed an answer: no request is let
//! in between the look and the closing, and one that is in keeps the gate from closing until its
//! answer has left this program.

use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};

use axum::body::{Body, Bytes, HttpBody};
use axum::http::header;
use axum::response::Response;
use hyper::body::{Frame, SizeHint};

use super::socket::Written;

/// Counts the requests whose answer is still owed, and whether new ones are let in. One lock
/// decides both.
#[derive(Clone, Default)]
pub struct Gate(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    passing: usize,
    closed: bool,
}

impl Gate {
    /// A pass for one request. `None` once the gate is closed.
    pub fn enter(&self) -> Option<Passing> {
        let mut state = self.lock();
        if state.closed {
            return None;
        }
        state.passing += 1;
        drop(state);
        Some(Passing { gate: self.0.clone() })
    }

    /// Closes the gate now: no new request gets in, and those in progress still count.
    pub fn close(&self) {
        self.lock().closed = true;
    }

    /// How many requests are in progress.
    #[allow(dead_code)] // the server waits for the count when it stops
    pub fn in_progress(&self) -> usize {
        self.lock().passing
    }

    /// `true`: nothing is in progress, and from now on nothing gets in.
    pub fn close_if_idle(&self) -> bool {
        let mut state = self.lock();
        if state.passing != 0 {
            return false;
        }
        state.closed = true;
        true
    }

    /// Lets requests in again.
    pub fn open(&self) {
        self.lock().closed = false;
    }

    /// Whether nothing is in progress. For tests that wait for a request to enter.
    #[cfg(test)]
    pub fn is_idle(&self) -> bool {
        self.lock().passing == 0
    }

    /// Nothing panics while it holds the lock, so the count is sound.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A request whose answer is owed: in progress until dropped.
pub struct Passing {
    gate: Arc<Mutex<State>>,
}

impl Drop for Passing {
    fn drop(&mut self) {
        let mut state = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
        state.passing -= 1;
    }
}

/// The pass of a member's request, kept by the stream that answers it until that stream is over
/// and the member has closed its end.
#[derive(Clone, Default)]
pub(crate) struct Kept(Arc<Mutex<Option<Passing>>>);

impl Kept {
    pub(crate) fn put(&self, pass: Passing) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(pass);
    }

    pub(crate) fn holds(&self) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).is_some()
    }
}

/// Holds a local request's pass until its answer has been flushed to the socket, or the connection
/// has ended. The pass is kept by the response body until hyper has been given its last piece;
/// from then on the socket releases it when a flush past that piece completes, when the end of a
/// chunked body has been flushed, or when the connection ends.
pub(crate) fn hold_response(response: Response, pass: Passing, written: Written) -> Response {
    // An answer that closes the connection may have an unread request body behind it: the socket
    // still drains, and Windows resets a socket closed with unread input, which can lose what
    // was sent. Hold the pass until the connection has ended then.
    let ends_connection = response
        .headers()
        .get(header::CONNECTION)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("close"));
    response.map(|body| Body::new(HeldBody::new(body, pass, written, ends_connection)))
}

struct HeldBody {
    inner: Body,
    pass: Option<Passing>,
    written: Written,
    /// How often all that hyper had had been flushed before the last piece was given to it.
    after: u64,
    /// The answer closes the connection, so the pass waits for the connection to end.
    ends_connection: bool,
}

impl HeldBody {
    fn new(inner: Body, pass: Passing, written: Written, ends_connection: bool) -> Self {
        let after = written.count();
        Self { inner, pass: Some(pass), written, after, ends_connection }
    }

    /// Gives the pass to the socket: it drops it after a flush past `target`, or at the end of the
    /// connection.
    fn release(&mut self, target: u64) {
        if let Some(pass) = self.pass.take() {
            if self.ends_connection {
                self.written.release_at_end(move || drop(pass));
            } else {
                self.written.release_after(target, move || drop(pass));
            }
        }
    }

    fn let_go(&mut self) {
        self.release(self.after);
    }
}

impl HttpBody for HeldBody {
    type Data = Bytes;
    type Error = axum::BoxError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::BoxError>>> {
        let polled = Pin::new(&mut self.inner).poll_frame(cx);
        match polled {
            Poll::Ready(Some(Ok(frame))) => {
                // A body whose last piece ends it (`is_end_stream` is true then) is dropped by
                // hyper without another poll: `Drop` keeps this count for the flush of that
                // piece.
                self.after = self.written.count();
                Poll::Ready(Some(Ok(frame)))
            }
            Poll::Ready(None) => {
                // Hyper buffers the end of a chunked body only after this `None`, and flushes it
                // in its loop right after `poll_write`. `Socket::poll_flush` counts every flush,
                // even one with nothing to send, so a body of known length that is polled to
                // `None` with nothing left to write still raises the count and lets the pass go.
                let target = self.written.count();
                self.release(target);
                Poll::Ready(None)
            }
            Poll::Ready(Some(Err(error))) => Poll::Ready(Some(Err(error.into()))),
            Poll::Pending => Poll::Pending,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

impl Drop for HeldBody {
    fn drop(&mut self) {
        self.let_go();
    }
}
