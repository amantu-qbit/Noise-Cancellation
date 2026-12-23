//! A client's connection, which gives up on a client that has stopped
//! reading, and is closed in a way that lets the last words arrive.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::time::{timeout, Sleep};

/// How long a connection is still read from after it was closed.
const LINGER: Duration = Duration::from_secs(2);

/// Wraps a connection so that a write which makes no progress for `limit`
/// fails. Whatever is queued for a client that does not read (a reply to an
/// upload, answers to pings) is then released with the connection instead
/// of being kept for as long as the client likes.
///
/// Dropping it ends the connection politely, see [`part`].
pub(crate) struct Connection {
    /// There until the connection is dropped.
    stream: Option<TcpStream>,
    limit: Duration,
    /// Runs while a write is waiting for the client.
    waiting: Option<Pin<Box<Sleep>>>,
    /// Set once the client was given up on: it gets no more patience.
    given_up: bool,
}

impl Connection {
    pub(crate) fn new(stream: TcpStream, limit: Duration) -> Self {
        Self {
            stream: Some(stream),
            limit,
            waiting: None,
            given_up: false,
        }
    }

    fn stream(&mut self) -> Pin<&mut TcpStream> {
        Pin::new(self.stream.as_mut().expect("it is there until the drop"))
    }

    fn watch<T>(&mut self, cx: &mut Context<'_>, poll: Poll<io::Result<T>>) -> Poll<io::Result<T>> {
        if poll.is_ready() {
            self.waiting = None;
            return poll;
        }
        let limit = self.limit;
        let waiting = self
            .waiting
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(limit)));
        match waiting.as_mut().poll(cx) {
            Poll::Ready(()) => {
                self.given_up = true;
                Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the client stopped reading",
                )))
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let Some(stream) = self.stream.take() else {
            return;
        };
        let client_is_done = matches!(stream.try_read(&mut [0]), Ok(0));
        if self.given_up || client_is_done {
            return;
        }
        if let Ok(runtime) = Handle::try_current() {
            runtime.spawn(part(stream));
        }
    }
}

/// Say that nothing more will come, and read on for a moment.
///
/// A connection that is simply closed while the client is still sending is
/// answered with a reset, and on many systems a reset takes with it what the
/// client has not read yet: why its upload was refused, or the message that
/// says why a stream was ended.
async fn part(mut stream: TcpStream) {
    let _ = timeout(LINGER, async {
        let _ = stream.shutdown().await;
        let mut rest = vec![0; 16 << 10];
        while let Ok(1..) = stream.read(&mut rest).await {}
    })
    .await;
}

impl AsyncRead for Connection {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.stream().poll_read(cx, buf)
    }
}

impl AsyncWrite for Connection {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let poll = self.stream().poll_write(cx, buf);
        self.watch(cx, poll)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let poll = self.stream().poll_write_vectored(cx, bufs);
        self.watch(cx, poll)
    }

    fn is_write_vectored(&self) -> bool {
        true
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let poll = self.stream().poll_flush(cx);
        self.watch(cx, poll)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.stream().poll_shutdown(cx)
    }
}
