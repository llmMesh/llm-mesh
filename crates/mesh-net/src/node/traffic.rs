//! Counts what goes over the node's connections.
//!
//! It is counted at the streams inside each connection, the one place that TCP and QUIC share: QUIC
//! does its own encryption, and the library shows no socket below it. What encryption, stream
//! headers and IP add is therefore left out. A relayed connection is a stream inside the one to the
//! relay and is counted there, once.

use std::io::{self, IoSlice, IoSliceMut};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll, ready};

use futures::{AsyncRead, AsyncWrite};
use libp2p::core::muxing::{StreamMuxer, StreamMuxerBox, StreamMuxerEvent, SubstreamBox};

/// The two counts. A clone counts on with the original.
#[derive(Clone, Default)]
pub(super) struct Traffic(Arc<Counts>);

#[derive(Default)]
struct Counts {
    bytes_in: AtomicU64,
    bytes_out: AtomicU64,
}

impl Traffic {
    pub(super) fn bytes_in(&self) -> u64 {
        self.0.bytes_in.load(Ordering::Relaxed)
    }

    pub(super) fn bytes_out(&self) -> u64 {
        self.0.bytes_out.load(Ordering::Relaxed)
    }

    /// Counts whatever goes over `connection` from now on.
    pub(super) fn count(&self, connection: StreamMuxerBox) -> Counted<StreamMuxerBox> {
        Counted {
            inner: connection,
            traffic: self.clone(),
        }
    }
}

/// A connection, or a stream inside it.
pub(super) struct Counted<T> {
    inner: T,
    traffic: Traffic,
}

impl Counted<StreamMuxerBox> {
    fn inner(self: Pin<&mut Self>) -> Pin<&mut StreamMuxerBox> {
        Pin::new(&mut self.get_mut().inner)
    }

    fn stream(&self, stream: SubstreamBox) -> Counted<SubstreamBox> {
        Counted {
            inner: stream,
            traffic: self.traffic.clone(),
        }
    }
}

impl StreamMuxer for Counted<StreamMuxerBox> {
    type Substream = Counted<SubstreamBox>;
    type Error = io::Error;

    fn poll_inbound(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Self::Substream>> {
        let stream = ready!(self.as_mut().inner().poll_inbound(cx))?;
        Poll::Ready(Ok(self.stream(stream)))
    }

    fn poll_outbound(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Self::Substream>> {
        let stream = ready!(self.as_mut().inner().poll_outbound(cx))?;
        Poll::Ready(Ok(self.stream(stream)))
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner().poll_close(cx)
    }

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<StreamMuxerEvent>> {
        self.inner().poll(cx)
    }
}

impl<T: Unpin> Counted<T> {
    fn read(&self, bytes: usize) -> usize {
        let count = &self.traffic.0.bytes_in;
        count.fetch_add(bytes as u64, Ordering::Relaxed);
        bytes
    }

    fn written(&self, bytes: usize) -> usize {
        let count = &self.traffic.0.bytes_out;
        count.fetch_add(bytes as u64, Ordering::Relaxed);
        bytes
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for Counted<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        let bytes = ready!(Pin::new(&mut self.inner).poll_read(cx, buf))?;
        Poll::Ready(Ok(self.read(bytes)))
    }

    fn poll_read_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
    ) -> Poll<io::Result<usize>> {
        let bytes = ready!(Pin::new(&mut self.inner).poll_read_vectored(cx, bufs))?;
        Poll::Ready(Ok(self.read(bytes)))
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Counted<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let bytes = ready!(Pin::new(&mut self.inner).poll_write(cx, buf))?;
        Poll::Ready(Ok(self.written(bytes)))
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let bytes = ready!(Pin::new(&mut self.inner).poll_write_vectored(cx, bufs))?;
        Poll::Ready(Ok(self.written(bytes)))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_close(cx)
    }
}

#[cfg(test)]
mod tests {
    use futures::executor::block_on;
    use futures::io::Cursor;
    use futures::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[test]
    fn each_direction_is_counted_by_itself() {
        let traffic = Traffic::default();
        let mut stream = Counted {
            inner: Cursor::new(vec![0; 10]),
            traffic: traffic.clone(),
        };
        block_on(async {
            stream.write_all(&[1; 7]).await.unwrap();
            assert_eq!((traffic.bytes_in(), traffic.bytes_out()), (0, 7));
            let mut rest = Vec::new();
            stream.read_to_end(&mut rest).await.unwrap();
            assert_eq!(rest, [0; 3]);
            assert_eq!((traffic.bytes_in(), traffic.bytes_out()), (3, 7));
            stream.inner.set_position(0);
            let slices = [IoSlice::new(&[2; 4]), IoSlice::new(&[3; 5])];
            let written = stream.write_vectored(&slices).await.unwrap();
            assert_eq!(traffic.bytes_out(), 7 + written as u64);
        });
    }
}
