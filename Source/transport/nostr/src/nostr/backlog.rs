//! What a relay sent waits in the library's queue until the inbox takes it.
//! That queue is counted, not weighed, so a hostile relay could fill it with
//! the largest frames. Here the connection itself stops being read while too
//! much waits: nothing is dropped, the relay is made to wait instead.
use async_wsocket::Message;
use futures_util::{future::BoxFuture, task::AtomicWaker, Stream};
use nostr_sdk::{error::Error, transport::websocket::{WebSocketSink, WebSocketStream, WebSocketTransport}};
use std::{
    pin::Pin,
    sync::{atomic::{AtomicUsize, Ordering}, Arc},
    task::{Context, Poll},
};
use ::nostr::prelude::Url;

/// Bytes read from the relay that the inbox may not have taken yet.
const MAX_BYTES: usize = 8 * 1024 * 1024;
/// Frames in the same state. An event takes two places in the library's queue
/// of 1024, so the queue does not overflow either.
const MAX_FRAMES: usize = 400;

/// Shared by a connection and the inbox that empties its queue.
#[derive(Debug, Default)]
pub(super) struct Backlog {
    bytes: AtomicUsize,
    frames: AtomicUsize,
    /// The connection, waiting to be read on.
    connection: AtomicWaker,
    /// The inbox, asked to look whether its queue is empty.
    held: tokio::sync::Notify,
}

impl Backlog {
    fn full(&self) -> bool {
        self.bytes.load(Ordering::SeqCst) >= MAX_BYTES || self.frames.load(Ordering::SeqCst) >= MAX_FRAMES
    }

    fn took(&self, bytes: usize) {
        self.bytes.fetch_add(bytes, Ordering::SeqCst);
        self.frames.fetch_add(1, Ordering::SeqCst);
    }

    /// The inbox found the library's queue empty. A frame on its way there at
    /// this moment is not counted any more: one, whatever the relay does.
    pub(super) fn emptied(&self) {
        self.bytes.store(0, Ordering::SeqCst);
        self.frames.store(0, Ordering::SeqCst);
        self.connection.wake();
    }

    /// The connection stopped. A frame the library threw away never reaches
    /// the inbox, so the inbox has to look by itself.
    pub(super) async fn held(&self) {
        self.held.notified().await;
    }
}

/// Another transport, read no faster than the inbox takes.
#[derive(Debug)]
pub(super) struct Paced<T> {
    pub(super) inner: T,
    pub(super) backlog: Arc<Backlog>,
}

impl<T: WebSocketTransport> WebSocketTransport for Paced<T> {
    fn support_ping(&self) -> bool { self.inner.support_ping() }
    fn connect<'a>(&'a self, url: &'a Url, proxy: Option<std::net::SocketAddr>)
        -> BoxFuture<'a, Result<(WebSocketSink, WebSocketStream), Error>> {
        Box::pin(async move {
            let (sink, stream) = self.inner.connect(url, proxy).await?;
            let stream: WebSocketStream = Box::pin(PacedStream { inner: stream, backlog: self.backlog.clone() });
            Ok((sink, stream))
        })
    }
}

struct PacedStream {
    inner: WebSocketStream,
    backlog: Arc<Backlog>,
}

impl Stream for PacedStream {
    type Item = Result<Message, Error>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.backlog.full() {
            // registered before the second look: room made in between is seen
            self.backlog.connection.register(cx.waker());
            if self.backlog.full() {
                self.backlog.held.notify_one();
                return Poll::Pending;
            }
        }
        let next = self.inner.as_mut().poll_next(cx);
        if let Poll::Ready(Some(Ok(message))) = &next {
            self.backlog.took(message.len());
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use std::time::Duration;

    fn paced(frames: usize, bytes: usize) -> (PacedStream, Arc<Backlog>) {
        let backlog = Arc::new(Backlog::default());
        let inner: WebSocketStream = Box::pin(futures_util::stream::iter((0..frames).map(move |_| Ok(Message::Text("x".repeat(bytes))))));
        (PacedStream { inner, backlog: backlog.clone() }, backlog)
    }
    async fn until_held(stream: &mut PacedStream) -> usize {
        let mut read = 0usize;
        while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(50), stream.next()).await { read = read.saturating_add(1); }
        read
    }

    #[tokio::test(start_paused = true)]
    async fn large_frames_are_held_by_their_weight_and_small_ones_by_their_number() {
        for (bytes, most) in [(1 << 20, 8), (64, MAX_FRAMES)] {
            let (mut stream, backlog) = paced(1000, bytes);
            assert_eq!(until_held(&mut stream).await, most);
            // and the inbox is told, though nothing new came for it
            assert!(tokio::time::timeout(Duration::from_millis(1), backlog.held()).await.is_ok());
            assert_eq!(until_held(&mut stream).await, 0);
            backlog.emptied();
            assert_eq!(until_held(&mut stream).await, most, "read on once the inbox has caught up");
        }
    }

    #[tokio::test]
    async fn a_waiting_connection_is_woken_and_loses_nothing() {
        let (mut stream, backlog) = paced(5 * MAX_FRAMES, 8);
        let inbox = tokio::spawn(async move { loop { backlog.held().await; backlog.emptied(); } });
        let mut read = 0usize;
        while tokio::time::timeout(Duration::from_secs(10), stream.next()).await.is_ok_and(|frame| frame.is_some()) { read = read.saturating_add(1); }
        inbox.abort();
        assert_eq!(read, 5 * MAX_FRAMES);
    }
}
