// Adapted from emissary-util 0.4.0, src/runtime/tokio.rs (MIT).
// Permission is hereby granted, free of charge, to any person obtaining a
// copy of this software and associated documentation files (the "Software"),
// to deal in the Software without restriction, including without limitation
// the rights to use, copy, modify, merge, publish, distribute, sublicense,
// and/or sell copies of the Software, and to permit persons to whom the
// Software is furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS
// OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
// FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
// DEALINGS IN THE SOFTWARE.

use emissary_core::runtime::{
    AsyncRead, AsyncWrite, Counter, Gauge, Histogram, Instant as InstantT, JoinSet, MetricType,
    MetricsHandle, Runtime as RuntimeT, TcpListener, TcpStream, UdpSocket,
};
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use futures::{AsyncRead as _, AsyncWrite as _, Stream};
use rand::{CryptoRng, RngExt};
use tokio::{
    net, task,
    time::{Instant, Sleep},
};
use tokio_util::compat::{Compat, TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

use std::{
    future::Future,
    io::{Read, Write},
    net::SocketAddr,
    pin::{pin, Pin},
    task::{Context, Poll, Waker},
    time::{Duration, SystemTime},
};

#[derive(Default, Clone)]
pub struct Runtime;

pub struct TokioTcpStream(Compat<net::TcpStream>);

impl TokioTcpStream {
    fn new(stream: net::TcpStream) -> Self {
        let stream = TokioAsyncReadCompatExt::compat(stream).into_inner();
        let stream = TokioAsyncWriteCompatExt::compat_write(stream);

        Self(stream)
    }
}

impl AsyncRead for TokioTcpStream {
    #[inline]
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<emissary_core::Result<usize>> {
        let pinned = pin!(&mut self.0);

        match futures::ready!(pinned.poll_read(cx, buf)) {
            Ok(nread) => Poll::Ready(Ok(nread)),
            Err(error) => Poll::Ready(Err(emissary_core::Error::Custom(error.to_string()))),
        }
    }
}

impl AsyncWrite for TokioTcpStream {
    #[inline]
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<emissary_core::Result<usize>> {
        let pinned = pin!(&mut self.0);

        match futures::ready!(pinned.poll_write(cx, buf)) {
            Ok(nwritten) => Poll::Ready(Ok(nwritten)),
            Err(error) => Poll::Ready(Err(emissary_core::Error::Custom(error.to_string()))),
        }
    }

    #[inline]
    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<emissary_core::Result<()>> {
        let pinned = pin!(&mut self.0);

        match futures::ready!(pinned.poll_flush(cx)) {
            Ok(()) => Poll::Ready(Ok(())),
            Err(error) => Poll::Ready(Err(emissary_core::Error::Custom(error.to_string()))),
        }
    }

    #[inline]
    fn poll_close(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<emissary_core::Result<()>> {
        let pinned = pin!(&mut self.0);

        match futures::ready!(pinned.poll_close(cx)) {
            Ok(()) => Poll::Ready(Ok(())),
            Err(error) => Poll::Ready(Err(emissary_core::Error::Custom(error.to_string()))),
        }
    }
}

impl TcpStream for TokioTcpStream {
    async fn connect(address: SocketAddr) -> Option<Self> {
        let std::net::IpAddr::V4(ip) = address.ip() else {
            return None;
        };
        if !public_peer(ip) || address.port() == 0 {
            return None;
        }
        let stream =
            tokio::time::timeout(Duration::from_secs(10), net::TcpStream::connect(address))
                .await
                .ok()?
                .ok()?;
        stream.set_nodelay(true).ok()?;
        Some(Self::new(stream))
    }
}

// RouterInfo can be supplied by remote peers. Do not dial LAN, metadata
// services, documentation ranges, carrier NAT or other special addresses.
pub(super) fn public_peer(ip: std::net::Ipv4Addr) -> bool {
    !ip.is_private()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_documentation()
        && !matches!(
            ip.octets(),
            [0 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [192, 0, 0, ..]
                | [192, 88, 99, ..]
                | [198, 18 | 19, ..]
        )
}

type Inbox = tokio::sync::mpsc::Receiver<std::net::TcpStream>;
// Each router has its own current-thread executor. Only the SAM bind can
// consume its inbox once. Neither the NTCP2 nor the SAM listener binds a port.
thread_local! {
    pub(super) static INBOX: std::cell::Cell<Option<Inbox>> = const {std::cell::Cell::new(None)};
}

pub struct TokioTcpListener {
    address: SocketAddr,
    inbox: Option<Inbox>,
}

impl TcpListener<TokioTcpStream> for TokioTcpListener {
    async fn bind(address: SocketAddr) -> Option<Self> {
        let inbox = if address.ip().is_loopback() {
            Some(INBOX.take()?)
        } else if address.ip().is_unspecified() {
            None
        } else {
            return None;
        };
        Some(Self { address, inbox })
    }
    fn poll_accept(&mut self, cx: &mut Context<'_>) -> Poll<Option<(TokioTcpStream, SocketAddr)>> {
        let Some(rx) = self.inbox.as_mut() else {
            return Poll::Pending;
        };
        loop {
            let Some(socket) = futures::ready!(rx.poll_recv(cx)) else {
                return Poll::Ready(None);
            };
            let Ok(peer) = socket.peer_addr() else {
                continue;
            };
            if socket.set_nonblocking(true).is_err() || socket.set_nodelay(true).is_err() {
                continue;
            }
            if let Ok(stream) = net::TcpStream::from_std(socket) {
                return Poll::Ready(Some((TokioTcpStream::new(stream), peer)));
            }
        }
    }
    fn local_address(&self) -> Option<SocketAddr> {
        Some(self.address)
    }
}

// SAM also asks for a datagram channel. GlauxMail only uses STREAM.
#[derive(Clone)]
pub struct TokioUdpSocket(SocketAddr);
impl UdpSocket for TokioUdpSocket {
    async fn bind(address: SocketAddr) -> Option<Self> {
        address.ip().is_loopback().then_some(Self(address))
    }
    async fn bind_with_mtu(address: SocketAddr, _: usize) -> Option<Self> {
        Self::bind(address).await
    }
    async fn send_to(&mut self, _: &[u8], _: SocketAddr) -> Option<usize> {
        None
    }
    async fn recv_from(&mut self, _: &mut [u8]) -> Option<(usize, SocketAddr)> {
        std::future::pending().await
    }
    fn poll_send_to(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        _: &[u8],
        _: SocketAddr,
    ) -> Poll<Option<usize>> {
        Poll::Ready(None)
    }
    fn poll_recv_from(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        _: &mut [u8],
    ) -> Poll<Option<(usize, SocketAddr)>> {
        Poll::Pending
    }
    fn local_address(&self) -> Option<SocketAddr> {
        Some(self.0)
    }
    fn mtu(&self) -> usize {
        1280
    }
}

pub struct TokioJoinSet<T>(task::JoinSet<T>, Option<Waker>);

impl<T: Send + 'static> JoinSet<T> for TokioJoinSet<T> {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn push<F>(&mut self, future: F)
    where
        F: Future<Output = T> + Send + 'static,
        F::Output: Send,
    {
        let _ = self.0.spawn(future);

        if let Some(waker) = self.1.take() {
            waker.wake_by_ref();
        }
    }
}

impl<T: Send + 'static> Stream for TokioJoinSet<T> {
    type Item = T;

    #[inline]
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.0.poll_join_next(cx) {
            Poll::Pending | Poll::Ready(None) => {
                self.1 = Some(cx.waker().clone());
                Poll::Pending
            }
            Poll::Ready(Some(Err(_))) => Poll::Ready(None),
            Poll::Ready(Some(Ok(value))) => Poll::Ready(Some(value)),
        }
    }
}

#[derive(Debug, Copy, Clone)]
pub struct TokioInstant(Instant);

impl InstantT for TokioInstant {
    #[inline]
    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }
}

// Metrics are disabled. Keep the runtime interface without retaining names.
#[derive(Clone)]
struct TokioMetricsCounter;

impl Counter for TokioMetricsCounter {
    fn increment(&mut self, _: usize) {}

    fn increment_with_label(&mut self, _: usize, _: &str, _: &str) {}
}

#[derive(Clone)]
struct TokioMetricsGauge;

impl Gauge for TokioMetricsGauge {
    fn increment(&mut self, _: usize) {}

    fn decrement(&mut self, _: usize) {}
}

#[derive(Clone)]
struct TokioMetricsHistogram;

impl Histogram for TokioMetricsHistogram {
    fn record(&mut self, _: f64) {}
}

#[derive(Clone)]
pub struct TokioMetricsHandle;

impl MetricsHandle for TokioMetricsHandle {
    #[inline]
    fn counter(&self, _: &'static str) -> impl Counter {
        TokioMetricsCounter
    }

    #[inline]
    fn gauge(&self, _: &'static str) -> impl Gauge {
        TokioMetricsGauge
    }

    #[inline]
    fn histogram(&self, _: &'static str) -> impl Histogram {
        TokioMetricsHistogram
    }
}

impl RuntimeT for Runtime {
    type TcpStream = TokioTcpStream;
    type UdpSocket = TokioUdpSocket;
    type TcpListener = TokioTcpListener;
    type JoinSet<T: Send + 'static> = TokioJoinSet<T>;
    type MetricsHandle = TokioMetricsHandle;
    type Instant = TokioInstant;
    type Timer = Pin<Box<Sleep>>;

    #[inline]
    fn spawn<F>(future: F)
    where
        F: Future + Send + 'static,
        F::Output: Send,
    {
        tokio::spawn(future);
    }

    #[inline]
    fn time_since_epoch() -> Duration {
        SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
    }

    #[inline]
    fn now() -> Self::Instant {
        TokioInstant(Instant::now())
    }

    #[inline]
    fn rng() -> impl CryptoRng + RngExt {
        rand::rng()
    }

    #[inline]
    fn join_set<T: Send + 'static>() -> Self::JoinSet<T> {
        TokioJoinSet(task::JoinSet::<T>::new(), None)
    }

    fn register_metrics(_: Vec<MetricType>, _: Option<u16>) -> Self::MetricsHandle {
        TokioMetricsHandle {}
    }

    #[inline]
    fn timer(duration: Duration) -> Self::Timer {
        Box::pin(tokio::time::sleep(duration))
    }

    #[inline]
    async fn delay(duration: Duration) {
        tokio::time::sleep(duration).await
    }

    #[inline]
    fn gzip_compress(bytes: impl AsRef<[u8]>) -> Option<Vec<u8>> {
        let mut e = GzEncoder::new(Vec::new(), Compression::default());
        e.write_all(bytes.as_ref()).ok()?;

        e.finish().ok()
    }

    #[inline]
    fn gzip_decompress(bytes: impl AsRef<[u8]>) -> Option<Vec<u8>> {
        const MAX: usize = 2 * 1024 * 1024;
        let mut out = Vec::new();
        GzDecoder::new(bytes.as_ref())
            .take((MAX + 1) as u64)
            .read_to_end(&mut out)
            .ok()?;
        (out.len() <= MAX).then_some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_router_addresses() {
        for ip in [
            [0, 1, 1, 1],
            [10, 1, 1, 1],
            [127, 0, 0, 1],
            [100, 64, 2, 2],
            [169, 254, 169, 254],
            [192, 168, 0, 1],
            [172, 16, 0, 1],
            [203, 0, 113, 1],
            [224, 0, 0, 1],
            [255, 255, 255, 255],
        ] {
            assert!(!public_peer(ip.into()));
        }
        assert!(public_peer([1, 1, 1, 1].into()));
    }

    #[test]
    fn gzip_budget() {
        let plain = vec![0u8; 4096];
        let data = Runtime::gzip_compress(&plain).unwrap();
        assert_eq!(Runtime::gzip_decompress(data), Some(plain));
        let bomb = Runtime::gzip_compress(vec![0u8; 2 * 1024 * 1024 + 1]).unwrap();
        assert!(Runtime::gzip_decompress(bomb).is_none());
    }
}
