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
    /// Raised when nobody waits for the result of the work any more: set in the
    /// token of work whose future can be dropped
    /// ([`or_abandoned`](Self::or_abandoned)), `None` in every token a caller makes.
    abandoned: Option<Arc<AtomicBool>>,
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
            || self
                .abandoned
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    /// This token for work that is to end also once `flag` is raised, because its
    /// result has no taker any more. The token returned is cancelled together with
    /// this one (in both directions: they share that state); raising the flag ends
    /// the work and leaves this token alone.
    ///
    /// It is what the async variants hand to their blocking work, so that the work
    /// asks one token whoever wants it to end.
    #[cfg(feature = "tokio")]
    pub(crate) fn or_abandoned(&self, flag: Arc<AtomicBool>) -> Self {
        Self {
            cancelled: Arc::clone(&self.cancelled),
            abandoned: Some(flag),
        }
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
/// early: the token it was handed, as a value its threads copy.
///
/// The operations ask this and nothing else, so that there is one answer to "go on?"
/// whoever started them. (The token of an async variant also says when nobody waits
/// for the result any more: [`CancellationToken::or_abandoned`].)
#[derive(Clone, Copy)]
pub(crate) struct Cancellation<'a> {
    requested: &'a CancellationToken,
}

impl<'a> Cancellation<'a> {
    /// Cancelled once `token` is.
    pub fn requested_by(token: &'a CancellationToken) -> Self {
        Self { requested: token }
    }

    /// `true` once the operation is to end.
    pub fn is_cancelled(&self) -> bool {
        self.requested.is_cancelled()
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

    /// The token of work that can be abandoned is cancelled by the token it was
    /// made of and by the flag; the flag does not cancel the token it was made of.
    #[cfg(feature = "tokio")]
    #[test]
    fn either_flag_cancels() {
        for cancel_token in [true, false] {
            let requested = CancellationToken::new();
            let abandoned = Arc::new(AtomicBool::new(false));
            let for_the_work = requested.or_abandoned(Arc::clone(&abandoned));
            let cancellation = Cancellation::requested_by(&for_the_work);
            assert!(!for_the_work.is_cancelled() && !cancellation.is_cancelled());
            if cancel_token {
                requested.cancel();
            } else {
                abandoned.store(true, Ordering::SeqCst);
            }
            assert!(for_the_work.is_cancelled() && cancellation.is_cancelled());
            assert!(for_the_work.clone().is_cancelled());
            assert_eq!(requested.is_cancelled(), cancel_token);
        }
    }

    /// Work that cancels the token it was handed cancels that of its caller.
    #[cfg(feature = "tokio")]
    #[test]
    fn the_token_of_the_work_cancels_the_token_of_the_caller() {
        let requested = CancellationToken::new();
        let for_the_work = requested.or_abandoned(Arc::default());
        for_the_work.cancel();
        assert!(requested.is_cancelled());
    }
}
