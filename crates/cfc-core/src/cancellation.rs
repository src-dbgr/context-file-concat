//! When a long operation is to end early.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Ends a long operation early: a scan, a generation, a content search, a token count.
///
/// The operation is handed a token and asks it between two steps; whoever wants the
/// operation to end calls [`cancel`](Self::cancel) on the token or on a clone of it,
/// from another thread or from one of the operation's callbacks. A token that is
/// cancelled stays cancelled: one token stands for one piece of work (or for several
/// that are to end together).
///
/// Clones share the state; a clone is as cheap as that of an `Arc`.
///
/// ```
/// use cfc_core::CancellationToken;
///
/// let token = CancellationToken::new();
/// let for_the_work = token.clone();
/// assert!(!for_the_work.is_cancelled());
/// token.cancel();
/// assert!(for_the_work.is_cancelled());
/// ```
#[derive(Debug, Clone, Default)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
}

impl CancellationToken {
    /// A token that is not cancelled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks the operations that hold this token (or a clone of it) to end. Each of
    /// them does so at its next cancellation point; the call itself does not wait.
    pub fn cancel(&self) {
        // `SeqCst`: a token cancelled on another thread is seen by the very next check.
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// `true` once [`cancel`](Self::cancel) has been called.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// A token that is cancelled from the start.
    #[cfg(test)]
    pub(crate) fn cancelled() -> Self {
        let token = Self::new();
        token.cancel();
        token
    }
}

/// What a scan or a generation asks, between two steps, to know whether it is to end
/// early: the token of its caller, and for the async variants also the flag that is
/// raised when nobody waits for the result any more.
///
/// The operations ask this and nothing else, so that there is one answer to "go on?"
/// whoever started them.
#[derive(Clone, Copy)]
pub(crate) struct Cancellation<'a> {
    requested: &'a CancellationToken,
    abandoned: Option<&'a AtomicBool>,
}

impl<'a> Cancellation<'a> {
    /// Cancelled once the caller cancels `token`.
    pub fn requested_by(token: &'a CancellationToken) -> Self {
        Self {
            requested: token,
            abandoned: None,
        }
    }

    /// Cancelled also once `flag` is raised: the result has no taker any more.
    #[cfg(feature = "tokio")]
    pub fn or_abandoned(self, flag: &'a AtomicBool) -> Self {
        Self {
            abandoned: Some(flag),
            ..self
        }
    }

    /// `true` once the operation is to end.
    pub fn is_cancelled(&self) -> bool {
        self.requested.is_cancelled()
            || self
                .abandoned
                .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_and_its_clones_are_cancelled_together_and_for_good() {
        let token = CancellationToken::new();
        let clone = token.clone();
        assert!(!token.is_cancelled() && !clone.is_cancelled());
        clone.cancel();
        assert!(token.is_cancelled() && clone.is_cancelled());
        token.cancel();
        assert!(token.is_cancelled());
    }

    #[test]
    fn the_token_of_the_caller_cancels() {
        let token = CancellationToken::new();
        let cancellation = Cancellation::requested_by(&token);
        assert!(!cancellation.is_cancelled());
        token.cancel();
        assert!(cancellation.is_cancelled());
    }

    #[cfg(feature = "tokio")]
    #[test]
    fn either_flag_cancels() {
        for cancel_token in [true, false] {
            let (requested, abandoned) = (CancellationToken::new(), AtomicBool::new(false));
            let cancellation = Cancellation::requested_by(&requested).or_abandoned(&abandoned);
            assert!(!cancellation.is_cancelled());
            if cancel_token {
                requested.cancel();
            } else {
                abandoned.store(true, Ordering::SeqCst);
            }
            assert!(cancellation.is_cancelled());
        }
    }
}
