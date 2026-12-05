//! When a long operation is to end early.

use std::sync::atomic::{AtomicBool, Ordering};

/// What a scan or a generation asks, between two steps, to know whether it is to end
/// early: the flag of its caller, and for the async variants also the flag that is
/// raised when nobody waits for the result any more.
///
/// The operations ask this and nothing else, so that there is one answer to "go on?"
/// whoever started them.
#[derive(Clone, Copy)]
pub(crate) struct Cancellation<'a> {
    requested: &'a AtomicBool,
    abandoned: Option<&'a AtomicBool>,
}

impl<'a> Cancellation<'a> {
    /// Cancelled once the caller raises `flag`.
    pub fn requested_by(flag: &'a AtomicBool) -> Self {
        Self {
            requested: flag,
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

    /// `true` once the operation is to end. `SeqCst`: a flag raised on another thread
    /// is seen by the very next check.
    pub fn is_cancelled(&self) -> bool {
        self.requested.load(Ordering::SeqCst)
            || self
                .abandoned
                .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flag_of_the_caller_cancels() {
        let flag = AtomicBool::new(false);
        let cancellation = Cancellation::requested_by(&flag);
        assert!(!cancellation.is_cancelled());
        flag.store(true, Ordering::SeqCst);
        assert!(cancellation.is_cancelled());
    }

    #[cfg(feature = "tokio")]
    #[test]
    fn either_flag_cancels() {
        for raise_requested in [true, false] {
            let (requested, abandoned) = (AtomicBool::new(false), AtomicBool::new(false));
            let cancellation = Cancellation::requested_by(&requested).or_abandoned(&abandoned);
            assert!(!cancellation.is_cancelled());
            let raised = if raise_requested {
                &requested
            } else {
                &abandoned
            };
            raised.store(true, Ordering::SeqCst);
            assert!(cancellation.is_cancelled());
        }
    }
}
