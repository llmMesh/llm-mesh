//! Keeps what a machine of the tests is sent on its connections, as it comes out of the encryption.

use std::error::Error;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, ready};

use futures::{AsyncRead, AsyncWrite};
use libp2p::core::muxing::{StreamMuxer, StreamMuxerBox, StreamMuxerEvent, SubstreamBox};
use libp2p::core::transport::Boxed;
use libp2p::core::upgrade;
use libp2p::identity::Keypair;
use libp2p::{PeerId, StreamProtocol, Transport as _, noise, quic, tcp, yamux};

/// TCP and QUIC as the library's builder makes them.
pub(super) fn transport(
    key: &Keypair,
) -> Result<Boxed<(PeerId, StreamMuxerBox)>, Box<dyn Error + Send + Sync>> {
    let tcp = tcp::tokio::Transport::new(tcp::Config::default().nodelay(true))
        .upgrade(upgrade::Version::V1Lazy)
        .authenticate(noise::Config::new(key)?)
        .multiplex(yamux::Config::default())
        .map(|(peer, connection), _| (peer, StreamMuxerBox::new(connection)));
    let quic = quic::tokio::Transport::new(quic::Config::new(key))
        .map(|(peer, connection), _| (peer, StreamMuxerBox::new(connection)));
    let either = tcp.or_transport(quic);
    Ok(either.map(|either, _| either.into_inner()).boxed())
}

/// How a stream for `protocol` begins, at either end.
pub(crate) fn beginning(protocol: &StreamProtocol) -> Vec<u8> {
    let line = |text: &str| {
        let len = u8::try_from(text.len() + 1).expect("no long name");
        [&[len], text.as_bytes(), b"\n"].concat()
    };
    [line("/multistream/1.0.0"), line(protocol.as_ref())].concat()
}

/// Every byte that came, each stream by itself. A clone goes on with the original.
#[derive(Clone, Default)]
pub(super) struct Heard {
    /// Each with the one at the other end.
    streams: Arc<Mutex<Vec<(PeerId, Vec<u8>)>>>,
    is_deaf: bool,
}

impl Heard {
    /// Keeps nothing.
    pub(super) fn nothing() -> Self {
        Self {
            is_deaf: true,
            ..Self::default()
        }
    }

    pub(super) fn is_deaf(&self) -> bool {
        self.is_deaf
    }

    pub(super) fn streams(&self) -> Vec<Vec<u8>> {
        let streams = self.streams.lock().unwrap();
        streams.iter().map(|(_, bytes)| bytes.clone()).collect()
    }

    pub(super) fn from(&self, peer: PeerId) -> Vec<Vec<u8>> {
        let streams = self.streams.lock().unwrap();
        let from_peer = streams.iter().filter(|(from, _)| *from == peer);
        from_peer.map(|(_, bytes)| bytes.clone()).collect()
    }

    /// Keeps whatever `peer` sends over `connection` from now on.
    pub(super) fn on(&self, peer: PeerId, connection: StreamMuxerBox) -> Connection {
        Connection {
            peer,
            inner: connection,
            heard: self.clone(),
        }
    }
}

pub(super) struct Connection {
    peer: PeerId,
    inner: StreamMuxerBox,
    heard: Heard,
}

impl Connection {
    fn inner(self: Pin<&mut Self>) -> Pin<&mut StreamMuxerBox> {
        Pin::new(&mut self.get_mut().inner)
    }

    fn stream(&self, inner: SubstreamBox) -> Stream {
        let mut streams = self.heard.streams.lock().unwrap();
        if !self.heard.is_deaf {
            streams.push((self.peer, Vec::new()));
        }
        Stream {
            inner,
            index: streams.len().saturating_sub(1),
            heard: self.heard.clone(),
        }
    }
}

impl StreamMuxer for Connection {
    type Substream = Stream;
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

pub(super) struct Stream {
    inner: SubstreamBox,
    index: usize,
    heard: Heard,
}

impl AsyncRead for Stream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        let len = ready!(Pin::new(&mut self.inner).poll_read(cx, buf))?;
        if !self.heard.is_deaf {
            let mut streams = self.heard.streams.lock().unwrap();
            streams[self.index].1.extend(&buf[..len]);
        }
        Poll::Ready(Ok(len))
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_close(cx)
    }
}
