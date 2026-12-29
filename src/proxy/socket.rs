//! A client's socket, with the four things hyper leaves to it: giving up on a client that
//! does not take its answers, noticing one that left although it had sent more than its
//! request, knowing when it has been sent all there is, and closing so that the last answer
//! arrives.

use std::future::poll_fn;
use std::io::{self, ErrorKind, IoSlice};
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use axum::body::{Bytes, HttpBody};
use hyper::body::{Frame, Incoming, SizeHint};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Instant, Sleep, sleep};

/// How much is read ahead of hyper, in bytes. A program on this machine that has sent more than
/// this beyond its request is not watched any further; what it sent is served in its turn all the
/// same. Nothing is read ahead of a member, which has one request only and is watched throughout.
const AHEAD_LIMIT: usize = 64 * 1024;
/// How much a member may send beyond its one request, in bytes. All of it is read and thrown away;
/// one that sends more counts as having left.
const DISCARD_LIMIT: usize = 1024 * 1024;
/// How many pieces are read and discarded before others get their turn. A client that sends
/// without end would else keep the thread, and even the timers on it, to itself.
const DISCARDED_AT_ONCE: usize = 16;
/// How much is read of a member that answers before others get their turn, in bytes, for the same
/// reason. It can be more by what one read gave.
const READ_AT_ONCE: usize = 64 * 1024;

/// What HTTP can be spoken over: a TCP connection, a stream from another machine, a pipe in a
/// test.
pub trait Io: AsyncRead + AsyncWrite + Send + Unpin + 'static {}

impl<S: AsyncRead + AsyncWrite + Send + Unpin + 'static> Io for S {}

/// A stream to a member that answers, which says now and then that there is nothing more to read
/// for the moment. While there always is, hyper reads on, for ever if it only gets what it skips.
pub struct GivesWay<S> {
    stream: S,
    /// How much has been read since there was nothing more, in bytes.
    read: usize,
}

impl<S> GivesWay<S> {
    pub fn new(stream: S) -> Self {
        Self { stream, read: 0 }
    }
}

impl<S: Io> AsyncRead for GivesWay<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.read >= READ_AT_ONCE {
            self.read = 0;
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        let before = buf.remaining();
        let read = Pin::new(&mut self.stream).poll_read(cx, buf);
        self.read = if read.is_ready() { self.read + before - buf.remaining() } else { 0 };
        read
    }
}

impl<S: Io> AsyncWrite for GivesWay<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, bytes)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        pieces: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write_vectored(cx, pieces)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// Clones share the one socket: hyper owns one, and another watches the client. Both are used
/// by the same task only, so the lock is always free.
pub struct Socket<S>(Arc<Mutex<Shared<S>>>);

impl<S> Clone for Socket<S> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

/// Tells whoever makes an answer what has become of it. Clones share the one count.
#[derive(Clone, Default)]
pub struct Written(Arc<WrittenInner>);

#[derive(Default)]
struct WrittenInner {
    count: AtomicU64,
    /// The socket is over: nothing more will be flushed.
    ended: AtomicBool,
    /// What is to be let go once a flush has completed after its target, or the socket has ended.
    waiting: Mutex<Vec<(u64, Box<dyn FnOnce() + Send>)>>,
}

impl Written {
    /// How often all that hyper had to send had been written. When it has risen, everything that
    /// was passed to hyper before is with the client.
    pub fn count(&self) -> u64 {
        self.0.count.load(Ordering::Relaxed)
    }

    /// Runs `release` once a flush has completed after `target`, or once the socket has ended.
    pub fn release_after(&self, target: u64, release: impl FnOnce() + Send + 'static) {
        let mut waiting = self.0.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let done = self.0.ended.load(Ordering::Relaxed)
            || self.0.count.load(Ordering::Relaxed) > target;
        if done {
            drop(waiting);
            release();
            return;
        }
        waiting.push((target, Box::new(release)));
    }

    /// Runs `release` when the socket ends, and not before.
    pub fn release_at_end(&self, release: impl FnOnce() + Send + 'static) {
        let mut waiting = self.0.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        if self.0.ended.load(Ordering::Relaxed) {
            drop(waiting);
            release();
            return;
        }
        waiting.push((u64::MAX, Box::new(release)));
    }

    fn flushed(&self) {
        let count = self.0.count.fetch_add(1, Ordering::Relaxed) + 1;
        let ready: Vec<_> = {
            let mut waiting = self.0.waiting.lock().unwrap_or_else(PoisonError::into_inner);
            let mut ready = Vec::new();
            let mut left = Vec::new();
            for (target, release) in waiting.drain(..) {
                if count > target {
                    ready.push(release);
                } else {
                    left.push((target, release));
                }
            }
            *waiting = left;
            ready
        };
        for release in ready {
            release();
        }
    }

    fn end(&self) {
        self.0.ended.store(true, Ordering::Relaxed);
        let ready: Vec<_> = {
            let mut waiting = self.0.waiting.lock().unwrap_or_else(PoisonError::into_inner);
            waiting.drain(..).map(|(_, release)| release).collect()
        };
        for release in ready {
            release();
        }
    }
}

struct Shared<S> {
    stream: S,
    /// Read while hyper did not ask for it, and given to it first when it does.
    ahead: Vec<u8>,
    /// Only one request comes, so what follows it is discarded and not kept.
    single: bool,
    /// How much of what followed the request has been discarded, in bytes.
    discarded: usize,
    /// Hyper waits for the client to send something, and so notices by itself if it leaves.
    awaited: bool,
    /// The newest request has been read to its end, so all that is left to do is to answer.
    answering: bool,
    written: Written,
    /// All that hyper had is written, and the stream has yet to say that it is on its way.
    flushing: bool,
    write_stall: Duration,
    drain: Duration,
    /// How much longer the client may stall in all; `None` if only each time counts for itself.
    stall_left: Option<Duration>,
    stalled: Option<Stall>,
    /// Runs while the sending side is closed and what the client still sends is discarded.
    draining: Option<Pin<Box<Sleep>>>,
    /// The sending side is closed.
    closed: bool,
    /// Closing the sending side was begun, and so the answer was over.
    shutting_down: bool,
    /// The client has closed its end, or the connection has ended.
    saw_end: bool,
}

/// The client takes nothing of what is to be written.
struct Stall {
    since: Instant,
    /// Runs until it is given up on.
    timer: Pin<Box<Sleep>>,
}

impl<S: Io> Socket<S> {
    /// Writing fails once the client has taken nothing for `write_stall`. Shutting down
    /// takes `drain` at most.
    pub fn new(stream: S, write_stall: Duration, drain: Duration) -> Self {
        Self(Arc::new(Mutex::new(Shared {
            stream,
            ahead: Vec::new(),
            single: false,
            discarded: 0,
            awaited: false,
            answering: false,
            written: Written::default(),
            flushing: false,
            write_stall,
            drain,
            stall_left: None,
            stalled: None,
            draining: None,
            closed: false,
            shutting_down: false,
            saw_end: false,
        })))
    }

    /// For a client that may send one request only. It is watched whatever it sends after that, up
    /// to a limit at which it is given up on.
    /// Writing also fails once it has taken nothing for `stall_in_all`, all such times added up.
    pub fn for_one_request(self, stall_in_all: Duration) -> Self {
        let mut shared = self.lock();
        shared.single = true;
        shared.stall_left = Some(stall_in_all);
        drop(shared);
        self
    }

    fn lock(&self) -> MutexGuard<'_, Shared<S>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn written(&self) -> Written {
        self.lock().written.clone()
    }

    /// Whether the sending side was closed for an answer that is over, or its closing was begun.
    pub fn is_shutting_down(&self) -> bool {
        self.lock().shutting_down
    }

    /// Whether the client has closed its end, or the connection has ended.
    pub fn has_ended(&self) -> bool {
        self.lock().saw_end
    }

    /// Wraps the body of a request, to know when all of it has been read.
    pub fn watch(&self, body: Incoming) -> RequestBody<S> {
        self.lock().answering = body.is_end_stream();
        RequestBody { body, socket: self.clone() }
    }

    /// Runs `serving`, hyper's work on this socket, to its end, or drops it if the client
    /// leaves while it is owed an answer. Hyper itself stops looking once it holds bytes from
    /// beyond the request: a stray line end, or a further request.
    pub async fn serve_while_there(&self, serving: impl Future) {
        let mut serving = pin!(serving);
        poll_fn(|cx| {
            self.lock().awaited = false;
            if serving.as_mut().poll(cx).is_ready() {
                return Poll::Ready(());
            }
            self.lock().poll_left(cx)
        })
        .await
    }
}

impl<S: Io> Shared<S> {
    /// Ready once the client has left, or counts as if it had. Reads ahead to find out, but only
    /// while hyper does not read and an answer is owed.
    fn poll_left(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        if self.awaited || !self.answering || self.draining.is_some() {
            return Poll::Pending;
        }
        if self.single {
            let left = self.poll_discard(cx).map(drop);
            return if self.discarded > DISCARD_LIMIT { Poll::Ready(()) } else { left };
        }
        let mut piece = [0; 8192];
        while self.ahead.len() < AHEAD_LIMIT {
            let room = piece.len().min(AHEAD_LIMIT - self.ahead.len());
            let mut piece = ReadBuf::new(&mut piece[..room]);
            let read = ready!(self.poll_stream(cx, &mut piece));
            if read.is_err() || piece.filled().is_empty() {
                return Poll::Ready(());
            }
            self.ahead.extend_from_slice(piece.filled());
        }
        Poll::Pending
    }

    /// Discards what the client sends, until it closes.
    fn poll_discard(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut piece = [0; 8192];
        for _ in 0..DISCARDED_AT_ONCE {
            let mut piece = ReadBuf::new(&mut piece);
            ready!(self.poll_stream(cx, &mut piece))?;
            if piece.filled().is_empty() {
                return Poll::Ready(Ok(()));
            }
            self.discarded += piece.filled().len();
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }

    /// Reads from the stream. If that shows that the client has left, what it was sent last may be
    /// with it all the same: hyper reads before it asks again whether that is on its way, and then
    /// asks no more. So it is asked here.
    fn poll_stream(
        &mut self,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.remaining();
        let read = Pin::new(&mut self.stream).poll_read(cx, buf);
        let has_left = match &read {
            Poll::Ready(Ok(())) => before > 0 && buf.remaining() == before,
            Poll::Ready(Err(_)) => true,
            Poll::Pending => false,
        };
        if has_left {
            self.saw_end = true;
        }
        if has_left
            && self.flushing
            && let Poll::Ready(Ok(())) = Pin::new(&mut self.stream).poll_flush(cx)
        {
            self.flushed();
        }
        read
    }

    fn flushed(&mut self) {
        self.flushing = false;
        self.written.flushed();
    }

    /// Passes on the result of a write or a flush, or an error if the client has stalled for too
    /// long, this time or in all.
    fn unless_stalled<T>(
        &mut self,
        cx: &mut Context<'_>,
        written: Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        if written.is_ready() {
            if let Some(stall) = self.stalled.take()
                && let Some(left) = &mut self.stall_left
            {
                *left = left.saturating_sub(stall.since.elapsed());
            }
            return written;
        }
        let limit = self.stall_left.map_or(self.write_stall, |left| left.min(self.write_stall));
        let stall = self.stalled.get_or_insert_with(|| Stall {
            since: Instant::now(),
            timer: Box::pin(sleep(limit)),
        });
        ready!(stall.timer.as_mut().poll(cx));
        Poll::Ready(Err(ErrorKind::TimedOut.into()))
    }
}

impl<S> Drop for Shared<S> {
    fn drop(&mut self) {
        self.written.end();
    }
}

impl<S: Io> AsyncRead for Socket<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let mut this = self.lock();
        if !this.ahead.is_empty() {
            let count = this.ahead.len().min(buf.remaining());
            buf.put_slice(&this.ahead[..count]);
            this.ahead.drain(..count);
            return Poll::Ready(Ok(()));
        }
        let read = this.poll_stream(cx, buf);
        this.awaited = read.is_pending();
        read
    }
}

impl<S: Io> AsyncWrite for Socket<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let mut this = self.lock();
        this.flushing = false;
        let written = Pin::new(&mut this.stream).poll_write(cx, bytes);
        this.unless_stalled(cx, written)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        pieces: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let mut this = self.lock();
        this.flushing = false;
        let written = Pin::new(&mut this.stream).poll_write_vectored(cx, pieces);
        this.unless_stalled(cx, written)
    }

    fn is_write_vectored(&self) -> bool {
        self.lock().stream.is_write_vectored()
    }

    /// Hyper asks for this only when it has written all it had. TCP is always done with it at
    /// once; another stream can take bytes that do not get any further.
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut this = self.lock();
        this.flushing = true;
        let flushed = Pin::new(&mut this.stream).poll_flush(cx);
        ready!(this.unless_stalled(cx, flushed))?;
        this.flushed();
        Poll::Ready(Ok(()))
    }

    /// Closes the sending side, then discards what the client still sends until it closes
    /// too: closing a socket with unread input resets it on Windows, and the client can
    /// then lose what it has not read yet. One time limit is for both: a stream between machines
    /// may have to wait before it can be closed, and nobody else would end that.
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self.lock();
        this.shutting_down = true;
        let limit = this.drain;
        let timer = this.draining.get_or_insert_with(|| Box::pin(sleep(limit)));
        if !this.closed {
            let closed = Pin::new(&mut this.stream).poll_shutdown(cx);
            if closed.is_pending() {
                ready!(timer.as_mut().poll(cx));
                return Poll::Ready(Err(ErrorKind::TimedOut.into()));
            }
            ready!(closed)?;
            this.closed = true;
        }
        if timer.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Ok(()));
        }
        this.poll_discard(cx)
    }
}

/// The body of a request, which tells the socket when it has been read to its end. One that
/// is dropped before is being refused, and its client is not watched.
pub struct RequestBody<S> {
    body: Incoming,
    socket: Socket<S>,
}

impl<S: Io> HttpBody for RequestBody<S> {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        let frame = ready!(Pin::new(&mut self.body).poll_frame(cx));
        if frame.is_none() || self.body.is_end_stream() {
            self.socket.lock().answering = true;
        }
        Poll::Ready(frame)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}
