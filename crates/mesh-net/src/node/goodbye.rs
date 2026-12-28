//! Limits how long a TCP or QUIC connection takes to close. A relayed one has no limit: the library
//! makes those by itself.
//!
//! The library says goodbye on a TCP connection before it closes it, and waits until that is sent.
//! To a peer that takes nothing any more it never is once the buffers are full, and the connection
//! would stay in the lists of the library and of this node, with all it has buffered, for as long as
//! the operating system keeps it: for ever if the peer's machine is up and only its program hangs.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use libp2p::core::muxing::{StreamMuxer, StreamMuxerEvent};
use tokio::time::{Sleep, sleep};

/// What the streams had to send was cut off already, or had its time before: see `streams`.
const GOODBYE_WITHIN: Duration = Duration::from_secs(5);

/// A connection that is dropped if it cannot be closed in time.
pub(super) struct Goodbye<M> {
    inner: M,
    /// Set when the closing begins.
    until: Option<Pin<Box<Sleep>>>,
}

impl<M: Unpin> Goodbye<M> {
    pub(super) fn new(inner: M) -> Self {
        Self { inner, until: None }
    }

    fn inner(self: Pin<&mut Self>) -> Pin<&mut M> {
        Pin::new(&mut self.get_mut().inner)
    }
}

impl<M: StreamMuxer<Error = io::Error> + Unpin> StreamMuxer for Goodbye<M> {
    type Substream = M::Substream;
    type Error = io::Error;

    fn poll_inbound(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Self::Substream>> {
        self.inner().poll_inbound(cx)
    }

    fn poll_outbound(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Self::Substream>> {
        self.inner().poll_outbound(cx)
    }

    /// Whoever called this drops the connection when it is done, with an error or without.
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Poll::Ready(closed) = self.as_mut().inner().poll_close(cx) {
            return Poll::Ready(closed);
        }
        let until = self
            .until
            .get_or_insert_with(|| Box::pin(sleep(GOODBYE_WITHIN)));
        until
            .as_mut()
            .poll(cx)
            .map(|()| Err(io::ErrorKind::TimedOut.into()))
    }

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<StreamMuxerEvent>> {
        self.inner().poll(cx)
    }
}
