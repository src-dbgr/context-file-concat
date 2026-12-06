//! The connection to the client: standard input and output, and the moment the
//! client is gone.
//!
//! A client of a server on standard input and output ends it by closing its input.
//! The protocol layer then lets the calls that are running come to their end for a
//! while, in case their answers still matter. They do not: nobody reads them. So
//! the end of the input is told to the tools at once ([`Closed`]), and what they
//! have started is cancelled without that wait.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, ReadBuf, Stdin, Stdout};
use tokio::sync::watch;

/// Tells when the client has closed the connection.
#[derive(Debug, Clone)]
pub struct Closed(watch::Receiver<bool>);

impl Closed {
    /// Completes once the connection is closed; at once if it is already.
    pub async fn closed(mut self) {
        // The input that would say so is gone as well if this fails: closed.
        let _ = self.0.wait_for(|closed| *closed).await;
    }
}

/// An input that tells when it has ended.
#[derive(Debug)]
pub struct Input<R> {
    inner: R,
    closed: watch::Sender<bool>,
}

impl<R> Input<R> {
    /// `inner`, and what tells when it has ended.
    pub fn new(inner: R) -> (Self, Closed) {
        let (closed, is_closed) = watch::channel(false);
        (Self { inner, closed }, Closed(is_closed))
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for Input<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let (filled, room) = (buffer.filled().len(), buffer.remaining());
        let poll = Pin::new(&mut self.inner).poll_read(context, buffer);
        let ended = match &poll {
            // Nothing was read although there was room for it: the end.
            Poll::Ready(Ok(())) => room > 0 && buffer.filled().len() == filled,
            // An input that cannot be read is not going to say anything either.
            Poll::Ready(Err(_)) => true,
            Poll::Pending => false,
        };
        if ended {
            self.closed.send_replace(true);
        }
        poll
    }
}

/// Standard input and output as the transport of the protocol, and what tells when
/// the client has closed its end.
pub fn stdio() -> ((Input<Stdin>, Stdout), Closed) {
    let (input, closed) = Input::new(tokio::io::stdin());
    ((input, tokio::io::stdout()), closed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::task::Waker;
    use tokio::io::AsyncReadExt;

    /// `true` if `future` is done when it is asked once.
    fn is_ready(future: impl Future<Output = ()>) -> bool {
        let mut future = std::pin::pin!(future);
        let mut context = Context::from_waker(Waker::noop());
        future.as_mut().poll(&mut context).is_ready()
    }

    #[tokio::test]
    async fn the_end_of_the_input_is_told() {
        let (mut input, closed) = Input::new(&b"some bytes"[..]);
        assert!(!is_ready(closed.clone().closed()));

        let mut bytes = [0u8; 4];
        input.read_exact(&mut bytes).await.unwrap();
        assert_eq!(&bytes, b"some");
        // Read with no room for anything: that is no end.
        assert_eq!(input.read(&mut []).await.unwrap(), 0);
        assert!(!is_ready(closed.clone().closed()));

        let mut rest = Vec::new();
        input.read_to_end(&mut rest).await.unwrap();
        assert_eq!(rest, b" bytes");
        assert!(is_ready(closed.clone().closed()));
        // And it stays told, to whoever asks later.
        closed.closed().await;
    }

    #[tokio::test]
    async fn an_input_that_fails_is_one_that_has_ended() {
        struct Broken;
        impl AsyncRead for Broken {
            fn poll_read(
                self: Pin<&mut Self>,
                _: &mut Context<'_>,
                _: &mut ReadBuf<'_>,
            ) -> Poll<io::Result<()>> {
                Poll::Ready(Err(io::Error::other("unplugged")))
            }
        }
        let (mut input, closed) = Input::new(Broken);
        assert!(input.read(&mut [0u8; 8]).await.is_err());
        closed.closed().await;
    }

    /// An input that is dropped without having ended says nothing any more: whoever
    /// waits for its end is not kept waiting.
    #[tokio::test]
    async fn an_input_that_is_gone_has_ended() {
        let (input, closed) = Input::new(&b"unread"[..]);
        drop(input);
        closed.closed().await;
    }
}
