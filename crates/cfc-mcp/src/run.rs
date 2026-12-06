//! Awaiting the work of the core on behalf of a tool call: until it is done, or
//! until the client does not want it any more.
//!
//! The core is cancelled through a token ([`CancellationToken`]), the protocol says
//! that a request is cancelled through a notification (or by going away). This is
//! where the one becomes the other, and where the progress the work reports
//! ([`crate::progress`]) is passed on while it runs.

use crate::progress::{Update, Updates};
use cfc_core::{CancellationToken, CoreError};
use cfc_interface::error::{ErrorKind, Failure};
use std::future::Future;

/// Awaits `work`, a future of the core that is cancelled through `cancel`.
///
/// - Once `cancelled` completes (the client has cancelled the request, or the
///   connection is gone), `cancel` is cancelled: the work ends at its next
///   cancellation point, and this returns what it ended with, as a rule
///   [`CoreError::Cancelled`]. It does not return before the work has: the call
///   holds on to it until then.
/// - Meanwhile every update of `updates` is handed to `send`, one at a time. What
///   the work has reported is sent before its outcome is returned, so that no
///   update follows the answer of a call. Sending may wait for the client to read;
///   a cancellation is noticed during that wait as well.
///
/// (If the future returned here is dropped instead, the work is cancelled all the
/// same: that is what the futures of the core do when they are dropped.)
pub async fn until_done<T, S, Sent>(
    work: impl Future<Output = Result<T, CoreError>>,
    cancelled: impl Future<Output = ()>,
    cancel: &CancellationToken,
    mut updates: Option<Updates>,
    send: S,
) -> Result<T, CoreError>
where
    S: Fn(Update) -> Sent,
    Sent: Future<Output = ()>,
{
    tokio::pin!(work, cancelled);
    // A future that has completed is not asked again.
    let mut asked_to_end = false;
    loop {
        tokio::select! {
            biased;
            () = &mut cancelled, if !asked_to_end => {
                cancel.cancel();
                asked_to_end = true;
            }
            Some(update) = next(&mut updates), if !asked_to_end => {
                tokio::select! {
                    biased;
                    () = &mut cancelled, if !asked_to_end => {
                        cancel.cancel();
                        asked_to_end = true;
                    }
                    () = send(update) => {}
                }
            }
            outcome = &mut work => return outcome,
        }
    }
}

/// Does `work` off the runtime and returns what it made: for what takes time and
/// awaits nothing (writing out an object of many files). It is not cancelled: it
/// reads no file, and it is done in the time it would take to give it up.
pub async fn blocking<T>(
    work: impl FnOnce() -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure>
where
    T: Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| {
            Err(Failure::new(
                ErrorKind::Internal,
                format!("A background thread failed: {error}"),
            ))
        })
}

/// The next update; none, ever, if there are no updates or the work has reported
/// for the last time.
async fn next(updates: &mut Option<Updates>) -> Option<Update> {
    match updates {
        Some(updates) => updates.recv().await,
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::progress;
    use cfc_core::{Concat, Header, Progress};
    use std::future::{pending, ready};
    use std::path::Path;
    use std::sync::{mpsc, Mutex};
    use std::time::Duration;
    use tokio::sync::oneshot;

    fn project(files: usize) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for number in 0..files {
            let name = format!("file_{number:03}.txt");
            std::fs::write(dir.path().join(name), format!("content {number}\n")).unwrap();
        }
        dir
    }

    fn concat(root: &Path, cancel: &CancellationToken) -> Concat<'static> {
        Concat::new(root)
            .header(Header::None)
            .cancel_with(cancel.clone())
    }

    /// Nobody to tell about the progress.
    async fn unsent(_: Update) {}

    #[tokio::test]
    async fn work_that_nobody_cancels_returns_its_result() {
        let dir = project(5);
        let cancel = CancellationToken::new();
        let expected = concat(dir.path(), &cancel).run().unwrap();

        let run = concat(dir.path(), &cancel).run_async();
        let output = until_done(run, pending(), &cancel, None, unsent).await;
        assert_eq!(output.unwrap().document, expected.document);
        assert!(!cancel.is_cancelled());

        let failed = concat(dir.path(), &cancel).max_output_size(10).run_async();
        let failed = until_done(failed, pending(), &cancel, None, unsent).await;
        assert!(matches!(
            failed,
            Err(CoreError::OutputTooLarge { limit: 10 })
        ));
    }

    /// The run stands still after its first file when the client cancels the
    /// request. Let go, it ends before the second one, and the call returns that
    /// it was cancelled.
    #[tokio::test]
    async fn a_request_that_is_cancelled_ends_the_run_of_the_core() {
        let dir = project(100);
        let cancel = CancellationToken::new();
        let (first_file, run_is_held) = oneshot::channel();
        let (go_on, gate) = mpsc::channel::<()>();
        let (request_cancelled, cancelled) = oneshot::channel::<()>();
        let mut first_file = Some(first_file);
        let appended = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = std::sync::Arc::clone(&appended);

        let run = concat(dir.path(), &cancel)
            .on_progress(move |progress| {
                if !matches!(progress, Progress::Appended { .. }) {
                    return;
                }
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if let Some(first_file) = first_file.take() {
                    first_file.send(()).unwrap();
                    gate.recv().unwrap();
                }
            })
            .run_async();
        let client = async {
            run_is_held.await.unwrap();
            request_cancelled.send(()).unwrap();
            // The server has seen the cancellation when the token says so.
            while !cancel.is_cancelled() {
                tokio::task::yield_now().await;
            }
            go_on.send(()).unwrap();
        };
        let cancelled = async { cancelled.await.unwrap() };
        let (outcome, ()) = tokio::join!(until_done(run, cancelled, &cancel, None, unsent), client);

        assert!(matches!(outcome, Err(CoreError::Cancelled)), "{outcome:?}");
        assert_eq!(
            appended.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "of 100 files"
        );
    }

    /// A request that was cancelled before its work began does not begin it.
    #[tokio::test]
    async fn a_request_that_was_cancelled_already_runs_nothing() {
        let dir = project(20);
        let cancel = CancellationToken::new();
        let reports = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = std::sync::Arc::clone(&reports);
        let run = concat(dir.path(), &cancel)
            .on_progress(move |_| {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            })
            .run_async();

        let outcome = until_done(run, ready(()), &cancel, None, unsent).await;
        assert!(matches!(outcome, Err(CoreError::Cancelled)));
        assert!(cancel.is_cancelled());
        assert_eq!(reports.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// What the run reports is sent while it runs, and all of it before the call
    /// returns: the progress of the last update is the total.
    #[tokio::test]
    async fn the_updates_of_a_run_are_sent_before_its_result() {
        let dir = project(30);
        let cancel = CancellationToken::new();
        let (report, updates) = progress::throttled(Duration::ZERO);
        let sent = Mutex::new(Vec::new());
        let send = |update: Update| {
            sent.lock().unwrap().push(update);
            ready(())
        };

        let run = concat(dir.path(), &cancel).on_progress(report).run_async();
        let outcome = until_done(run, pending(), &cancel, Some(updates), send).await;
        assert!(outcome.is_ok());

        let sent = sent.into_inner().unwrap();
        assert!(!sent.is_empty());
        let steps: Vec<f64> = sent.iter().map(|update| update.progress).collect();
        assert!(steps.windows(2).all(|pair| pair[0] < pair[1]), "{steps:?}");
        assert!(sent.iter().any(|update| update.total.is_some()));
    }

    /// A client that does not read its updates does not keep a cancellation from
    /// being noticed.
    #[tokio::test]
    async fn a_cancellation_is_noticed_while_an_update_waits_to_be_sent() {
        let dir = project(30);
        let cancel = CancellationToken::new();
        let (report, updates) = progress::throttled(Duration::ZERO);
        let (sending, is_sending) = mpsc::channel();
        let send = |_: Update| {
            sending.send(()).unwrap();
            pending::<()>()
        };
        let cancelled = async {
            // Until the first update is on its way, which never arrives.
            while is_sending.try_recv().is_err() {
                tokio::task::yield_now().await;
            }
        };

        let run = concat(dir.path(), &cancel).on_progress(report).run_async();
        let outcome = until_done(run, cancelled, &cancel, Some(updates), send).await;
        assert!(cancel.is_cancelled());
        // The run had its token cancelled; whether it noticed before its last file
        // is up to how far it was.
        assert!(matches!(outcome, Ok(_) | Err(CoreError::Cancelled)));
    }
}
