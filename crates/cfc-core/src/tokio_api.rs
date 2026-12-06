//! The scan, the generation, the facade and the token count for callers on a Tokio
//! runtime (feature `tokio`).
//!
//! Nothing is scanned, generated or counted here. Each function runs its blocking
//! counterpart on Tokio's blocking pool ([`run_blocking`]) and adds the two things an
//! async caller needs on top of it:
//!
//! - **A panic is an error.** Where the blocking function passes a panic on to its
//!   caller, the async one ends with [`CoreError::WorkerFailed`].
//! - **Dropping the future ends the work.** A future that is dropped (its task was
//!   aborted, a `select!` went another way) cannot stop a blocking thread, so it
//!   cancels the work instead: work that has not begun never does, work that runs
//!   ends at its next cancellation point, as if the caller had cancelled its
//!   token (which is left alone). Nobody is there to wait for that, so the work ends
//!   shortly after the drop, not with it.
//!
//! The futures borrow nothing (`'static`), so they can be handed to `tokio::spawn`
//! as they are.

use crate::token_counter::count_tokens;
use crate::{
    AppendedFile, CancellationToken, Concat, ConcatPlan, Concatenation, CoreError,
    DirectoryScanner, FileHandler, FileItem, GenerationRequest, Report, ScanListing, ScanProgress,
    ScanRequest, ScanSummary,
};
use std::future::Future;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::task::AbortHandle;

/// A blocking task that panicked, or that the runtime did not run to its end.
impl From<tokio::task::JoinError> for CoreError {
    fn from(error: tokio::task::JoinError) -> Self {
        CoreError::worker_failed(error.to_string())
    }
}

/// Runs `work` on Tokio's blocking pool and returns its result.
///
/// `work` is handed the token it has to ask whether it is to end early: that one is
/// cancelled once `cancel` is, and once the future returned here is dropped
/// ([`CancellationToken::or_abandoned`]). It is the token to hand on to the blocking
/// operation, in the place of `cancel`.
async fn run_blocking<T, W>(cancel: CancellationToken, work: W) -> Result<T, CoreError>
where
    T: Send + 'static,
    W: FnOnce(&CancellationToken) -> T + Send + 'static,
{
    let abandoned = Arc::new(AtomicBool::new(false));
    let for_work = cancel.or_abandoned(Arc::clone(&abandoned));
    let task = tokio::task::spawn_blocking(move || work(&for_work));
    // Dropped with this future, whether that has come to its end or not. After the
    // end there is nothing left that it could cancel.
    let _abandon = AbandonOnDrop {
        abandoned,
        task: task.abort_handle(),
    };
    Ok(task.await?)
}

/// Cancels the blocking work of a future that is dropped.
struct AbandonOnDrop {
    abandoned: Arc<AtomicBool>,
    task: AbortHandle,
}

impl Drop for AbandonOnDrop {
    fn drop(&mut self) {
        // Work that is running sees the flag ...
        self.abandoned.store(true, Ordering::SeqCst);
        // ... and work that is still waiting for a thread is not started (aborting
        // does nothing to a blocking task that runs).
        self.task.abort();
    }
}

impl DirectoryScanner {
    /// [`DirectoryScanner::scan`] for a Tokio runtime: the scan runs on the blocking
    /// pool, `progress_callback` is called there.
    ///
    /// A panic of the scan or of the callback ends it with
    /// [`CoreError::WorkerFailed`]. A scan whose future is dropped ends at the next
    /// entry of its walk.
    ///
    /// The future borrows neither the scanner nor the request: it can be spawned.
    ///
    /// Available with the feature `tokio`.
    pub fn scan_async<F>(
        &self,
        request: &ScanRequest,
        cancel: CancellationToken,
        progress_callback: F,
    ) -> impl Future<Output = Result<ScanListing, CoreError>> + Send + 'static
    where
        F: FnMut(ScanProgress) + Send + 'static,
    {
        let (scanner, request) = (self.clone(), request.clone());
        async move {
            run_blocking(cancel, move |cancel| {
                scanner.scan(&request, cancel, progress_callback)
            })
            .await?
        }
    }

    /// [`DirectoryScanner::scan_in_batches`] for a Tokio runtime: the scan runs on
    /// the blocking pool, `progress_callback` is called there, `on_batch` from the
    /// threads of the scan.
    ///
    /// A panic of the scan or of a callback ends it with
    /// [`CoreError::WorkerFailed`]. A scan whose future is dropped ends at the next
    /// entry of its walk; the batches delivered up to then stand.
    ///
    /// The future borrows neither the scanner nor the request: it can be spawned.
    ///
    /// Available with the feature `tokio`.
    pub fn scan_in_batches_async<F, B>(
        &self,
        request: &ScanRequest,
        cancel: CancellationToken,
        progress_callback: F,
        on_batch: B,
    ) -> impl Future<Output = Result<ScanSummary, CoreError>> + Send + 'static
    where
        F: FnMut(ScanProgress) + Send + 'static,
        B: Fn(Vec<FileItem>) + Send + Sync + 'static,
    {
        let (scanner, request) = (self.clone(), request.clone());
        async move {
            run_blocking(cancel, move |cancel| {
                scanner.scan_in_batches(&request, cancel, progress_callback, on_batch)
            })
            .await?
        }
    }
}

impl FileHandler {
    /// [`FileHandler::generate`] for a Tokio runtime: the document is built on the
    /// blocking pool, where `on_file` is called as well.
    ///
    /// A panic of the generation or of `on_file` ends it with
    /// [`CoreError::WorkerFailed`]. A generation whose future is dropped ends between
    /// two files, like one that is cancelled through `cancel`: once the reads
    /// that were running have ended, it reads no file any more.
    ///
    /// The future borrows nothing (the request and the callback are its own): it can
    /// be spawned.
    ///
    /// Available with the feature `tokio`.
    pub async fn generate_async<F>(
        request: GenerationRequest,
        cancel: CancellationToken,
        on_file: F,
    ) -> Result<String, CoreError>
    where
        F: FnMut(&AppendedFile<'_>) + Send + 'static,
    {
        run_blocking(cancel, move |cancel| {
            FileHandler::generate(request, cancel, on_file)
        })
        .await?
    }
}

/// The finishers of the facade for a Tokio runtime. A run that is to be awaited
/// borrows nothing: its progress callback ([`Concat::on_progress`]) owns what it
/// uses, and is called on the blocking pool.
impl Concat<'static> {
    /// [`Concat::plan`] for a Tokio runtime: the scan and the selection run on the
    /// blocking pool.
    ///
    /// A panic of the run or of its progress callback ends it with
    /// [`CoreError::WorkerFailed`]. A plan whose future is dropped ends like one
    /// whose token ([`Concat::cancel_with`]) is cancelled; the token is left alone.
    /// The plan that is returned is cancelled through that token, as the plan of the
    /// blocking call is.
    ///
    /// Available with the feature `tokio`.
    pub fn plan_async(
        self,
    ) -> impl Future<Output = Result<ConcatPlan<'static>, CoreError>> + Send + 'static {
        let cancel = self.cancellation().clone();
        async move {
            let of_the_caller = cancel.clone();
            run_blocking(cancel, move |cancel| {
                // The plan outlives the work: what cancels it from now on is the
                // token of the caller, not the one of work that has ended.
                self.cancel_with(cancel.clone())
                    .plan()
                    .map(|plan| plan.cancel_with(of_the_caller))
            })
            .await?
        }
    }

    /// [`Concat::run`] for a Tokio runtime: the whole run, from the scan to the
    /// document, on the blocking pool.
    ///
    /// A panic of the run or of its progress callback ends it with
    /// [`CoreError::WorkerFailed`]. A run whose future is dropped ends like one
    /// whose token ([`Concat::cancel_with`]) is cancelled, at the next entry of the
    /// scan, the next file of the search or between two files of the document; the
    /// token is left alone.
    ///
    /// Available with the feature `tokio`.
    pub fn run_async(
        self,
    ) -> impl Future<Output = Result<Concatenation, CoreError>> + Send + 'static {
        let cancel = self.cancellation().clone();
        async move { run_blocking(cancel, move |cancel| self.cancel_with(cancel.clone()).run()).await? }
    }

    /// [`Concat::write_to`] for a Tokio runtime: the run and the writes to `writer`
    /// happen on the blocking pool, so `writer` may block. Everything said at
    /// [`run_async`](Self::run_async) holds here; what `writer` holds of a run that
    /// did not come to its end is described at [`FileHandler::write`].
    ///
    /// Available with the feature `tokio`.
    pub fn write_to_async<W>(
        self,
        writer: W,
    ) -> impl Future<Output = Result<Report, CoreError>> + Send + 'static
    where
        W: io::Write + Send + 'static,
    {
        let cancel = self.cancellation().clone();
        async move {
            run_blocking(cancel, move |cancel| {
                self.cancel_with(cancel.clone()).write_to(writer)
            })
            .await?
        }
    }
}

/// The finishers of a plan for a Tokio runtime.
impl ConcatPlan<'static> {
    /// [`ConcatPlan::run`] for a Tokio runtime: the document is built on the
    /// blocking pool. Everything said at [`Concat::run_async`] holds here.
    ///
    /// Available with the feature `tokio`.
    pub fn run_async(
        self,
    ) -> impl Future<Output = Result<Concatenation, CoreError>> + Send + 'static {
        let cancel = self.cancellation().clone();
        async move { run_blocking(cancel, move |cancel| self.cancel_with(cancel.clone()).run()).await? }
    }

    /// [`ConcatPlan::write_to`] for a Tokio runtime. Everything said at
    /// [`Concat::write_to_async`] holds here.
    ///
    /// Available with the feature `tokio`.
    pub fn write_to_async<W>(
        self,
        writer: W,
    ) -> impl Future<Output = Result<Report, CoreError>> + Send + 'static
    where
        W: io::Write + Send + 'static,
    {
        let cancel = self.cancellation().clone();
        async move {
            run_blocking(cancel, move |cancel| {
                self.cancel_with(cancel.clone()).write_to(writer)
            })
            .await?
        }
    }
}

/// [`count_tokens`] for a Tokio runtime: the count runs on the blocking pool (and on
/// the threads of its own that it uses for a large text).
///
/// The text is handed over as something that owns it (a `String`, an `Arc<str>`),
/// because the count outlives a caller that drops the future. A count that is
/// cancelled through `cancel` ends with [`CoreError::Cancelled`], where the
/// blocking function returns `None`; a count whose future is dropped ends the same
/// way, with nobody to tell. A panic of the count is [`CoreError::WorkerFailed`].
///
/// Available with the feature `tokio`.
pub async fn count_tokens_async<T>(text: T, cancel: CancellationToken) -> Result<usize, CoreError>
where
    T: AsRef<str> + Send + 'static,
{
    run_blocking(cancel, move |cancel| count_tokens(text.as_ref(), cancel))
        .await?
        .ok_or(CoreError::Cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;
    use std::task::Poll;
    use std::time::Duration;
    use tempfile::TempDir;
    use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

    /// Tells the test that the blocking work has ended: the work owns it, and it
    /// reports when it is dropped.
    struct ReportsEnd(UnboundedSender<()>);

    impl Drop for ReportsEnd {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }

    fn never() -> CancellationToken {
        CancellationToken::new()
    }

    /// A project of `files` text files, and their paths in the order of their names.
    fn project(files: usize) -> (TempDir, PathBuf, Vec<PathBuf>) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let paths = (0..files)
            .map(|number| {
                let path = root.join(format!("file_{number:03}.txt"));
                std::fs::write(&path, format!("content {number}\n")).unwrap();
                path
            })
            .collect();
        (dir, root, paths)
    }

    fn request(selected_files: &[PathBuf], root: &Path) -> GenerationRequest {
        GenerationRequest::new(root, selected_files.to_vec())
    }

    /// The document without its first line, which holds the time of the generation.
    fn without_date(document: &str) -> &str {
        document.split_once('\n').unwrap().1
    }

    fn paths_of(items: &[FileItem]) -> Vec<&Path> {
        items.iter().map(|item| item.path.as_path()).collect()
    }

    fn sorted(mut paths: Vec<&Path>) -> Vec<&Path> {
        paths.sort();
        paths
    }

    // --- run_blocking ---

    #[tokio::test]
    async fn the_result_of_the_work_is_returned() {
        let result = run_blocking(never(), |cancellation| {
            assert!(!cancellation.is_cancelled());
            7
        })
        .await;
        assert!(matches!(result, Ok(7)), "{result:?}");
    }

    #[tokio::test]
    async fn the_flag_of_the_caller_cancels_the_work() {
        let cancel = never();
        cancel.cancel();
        let cancelled = run_blocking(cancel, |cancellation| cancellation.is_cancelled());
        assert!(matches!(cancelled.await, Ok(true)));
    }

    #[tokio::test]
    async fn work_that_panics_is_an_error() {
        let result: Result<(), _> =
            run_blocking(never(), |_| panic!("deliberate panic of the work")).await;
        let error = result.unwrap_err();
        assert!(
            matches!(&error, CoreError::WorkerFailed { message: reason } if reason.contains("deliberate panic of the work")),
            "{error:?}"
        );
    }

    /// The work stands still in the middle when its future is dropped: from then on
    /// it is cancelled, although nobody raised the flag of the caller.
    #[tokio::test]
    async fn dropping_the_future_cancels_the_work_that_is_running() {
        let cancel = never();
        let (seen, mut sightings) = unbounded_channel();
        let (go_on, gate) = mpsc::channel::<()>();
        let task = tokio::spawn(run_blocking(cancel.clone(), move |cancellation| {
            seen.send(cancellation.is_cancelled()).unwrap();
            gate.recv().unwrap();
            seen.send(cancellation.is_cancelled()).unwrap();
        }));
        assert_eq!(sightings.recv().await, Some(false), "the work is running");

        task.abort();
        assert!(task.await.unwrap_err().is_cancelled(), "the future is gone");
        go_on.send(()).unwrap();

        assert_eq!(sightings.recv().await, Some(true));
        assert!(!cancel.is_cancelled());
    }

    /// The one blocking thread is busy, so the work waits for it. Its future is
    /// dropped meanwhile: when the thread is free, the work is not started.
    #[test]
    fn work_that_waits_for_a_thread_when_its_future_is_dropped_never_runs() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let (busy, mut is_busy) = unbounded_channel();
            let (go_on, gate) = mpsc::channel::<()>();
            let occupant = tokio::task::spawn_blocking(move || {
                busy.send(()).unwrap();
                gate.recv().unwrap();
            });
            is_busy.recv().await.unwrap();

            let ran = Arc::new(AtomicBool::new(false));
            let work_ran = Arc::clone(&ran);
            let mut waiting = Box::pin(run_blocking(never(), move |_| {
                work_ran.store(true, Ordering::SeqCst);
            }));
            // Polled once, the work is in the queue of the pool.
            let is_pending =
                std::future::poll_fn(|cx| Poll::Ready(waiting.as_mut().poll(cx).is_pending()));
            assert!(is_pending.await);
            drop(waiting);

            go_on.send(()).unwrap();
            occupant.await.unwrap();
            // The queue is worked off in order: when this has run, it was the turn
            // of the dropped work before.
            tokio::task::spawn_blocking(|| ()).await.unwrap();
            assert!(!ran.load(Ordering::SeqCst));
        });
    }

    // --- scan ---

    #[tokio::test]
    async fn the_async_scan_lists_what_the_blocking_scan_lists() {
        let (_dir, root, paths) = project(30);
        std::fs::write(root.join("ignored.log"), "x").unwrap();
        let scanner = DirectoryScanner::new(HashSet::from(["*.log".to_string()]));
        let request = ScanRequest::project(&root, None);

        let blocking = scanner
            .scan(&request, &CancellationToken::new(), |_| {})
            .unwrap();
        let (blocking_items, blocking_patterns) = (blocking.items, blocking.active_ignore_patterns);
        let listing = scanner.scan_async(&request, never(), |_| {}).await.unwrap();
        let (items, patterns) = (listing.items, listing.active_ignore_patterns);

        // The same walk, so the same order; which one is up to the file system.
        assert_eq!(paths_of(&items), paths_of(&blocking_items));
        assert_eq!(sorted(paths_of(&items)), paths);
        assert_eq!(patterns, blocking_patterns);
        assert_eq!(patterns, HashSet::from(["*.log".to_string()]));

        let batches = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&batches);
        let patterns = scanner
            .scan_in_batches_async(
                &request,
                never(),
                |_| {},
                move |batch| sink.lock().unwrap().extend(batch),
            )
            .await
            .unwrap()
            .active_ignore_patterns;
        assert_eq!(
            paths_of(&batches.lock().unwrap()),
            paths_of(&blocking_items)
        );
        assert_eq!(patterns, blocking_patterns);
    }

    #[tokio::test]
    async fn a_scan_that_is_cancelled_through_its_flag_returns_what_it_has() {
        let (_dir, root, paths) = project(30);
        let cancel = never();
        cancel.cancel();

        let items = DirectoryScanner::new(HashSet::new())
            .scan_async(&ScanRequest::project(&root, None), cancel, |_| {})
            .await
            .unwrap()
            .items;

        assert!(items.len() < paths.len(), "{}", items.len());
    }

    /// The futures of a scan hold on to neither the scanner nor the request they
    /// were made from: both are gone when the tasks run.
    #[tokio::test]
    async fn the_futures_of_a_scan_can_be_spawned() {
        let (_dir, root, paths) = project(10);
        let (batch_sink, mut batches) = unbounded_channel();
        let (scan, scan_in_batches) = {
            let scanner = DirectoryScanner::new(HashSet::new());
            let request = ScanRequest::project(&root, None);
            (
                tokio::spawn(scanner.scan_async(&request, never(), |_| {})),
                tokio::spawn(scanner.scan_in_batches_async(
                    &request,
                    never(),
                    |_| {},
                    move |batch| batch_sink.send(batch).unwrap(),
                )),
            )
        };

        let listing = scan.await.unwrap().unwrap();
        assert_eq!(sorted(paths_of(&listing.items)), paths);

        scan_in_batches.await.unwrap().unwrap();
        let mut delivered = Vec::new();
        while let Some(batch) = batches.recv().await {
            delivered.extend(batch);
        }
        assert_eq!(paths_of(&delivered), paths_of(&listing.items));
    }

    /// If a callback of the scan panics, the async scan returns an error instead of
    /// panicking in its caller.
    #[tokio::test]
    async fn a_panic_in_a_scan_is_an_error() {
        let (_dir, root, _) = project(3);
        // Without a throttle the callback is called for the first entry.
        let scanner = DirectoryScanner::new_with_throttle(HashSet::new(), Duration::ZERO);

        let result = scanner
            .scan_async(
                &ScanRequest::project(&root, None),
                never(),
                |_progress: ScanProgress| panic!("Deliberate panic in callback"),
            )
            .await;

        let error = result.unwrap_err();
        assert!(
            matches!(&error, CoreError::WorkerFailed { message: reason } if reason.contains("Deliberate panic in callback")),
            "{error:?}"
        );
    }

    /// The walk stands still in its first progress report when the task that awaits
    /// the scan is aborted. Let go, it ends at once: no further entry is reported.
    #[tokio::test]
    async fn a_scan_whose_future_is_dropped_ends_at_its_next_entry() {
        let (_dir, root, _) = project(200);
        let scanner = DirectoryScanner::new_with_throttle(HashSet::new(), Duration::ZERO);
        let cancel = never();
        let reports = Arc::new(AtomicUsize::new(0));
        let (first_report, mut walk_is_held) = unbounded_channel();
        let (go_on, gate) = mpsc::channel::<()>();
        let (ended, mut end) = unbounded_channel();

        let task = tokio::spawn({
            let (cancel, reports) = (cancel.clone(), reports.clone());
            let ended = ReportsEnd(ended);
            let on_progress = move |_| {
                let _owned_by_the_scan = &ended;
                if reports.fetch_add(1, Ordering::SeqCst) == 0 {
                    first_report.send(()).unwrap();
                    gate.recv().unwrap();
                }
            };
            scanner.scan_async(&ScanRequest::project(&root, None), cancel, on_progress)
        });
        walk_is_held.recv().await.unwrap();

        task.abort();
        assert!(task.await.unwrap_err().is_cancelled(), "the future is gone");
        go_on.send(()).unwrap();
        end.recv().await.unwrap();

        assert_eq!(reports.load(Ordering::SeqCst), 1, "of 200 entries");
        assert!(!cancel.is_cancelled());
    }

    // --- generation ---

    /// Counts the files that were appended and can stand still in the first of them.
    struct Appended {
        count: Arc<AtomicUsize>,
        /// Told when the first file was appended; the generation then waits for the
        /// gate.
        hold_first: Option<(UnboundedSender<()>, mpsc::Receiver<()>)>,
        panic: bool,
        cancel_after_first: Option<CancellationToken>,
        _ended: Option<ReportsEnd>,
    }

    impl Appended {
        fn counting(count: &Arc<AtomicUsize>) -> Self {
            Self {
                count: Arc::clone(count),
                hold_first: None,
                panic: false,
                cancel_after_first: None,
                _ended: None,
            }
        }
    }

    impl Appended {
        /// What a generation is handed to be told of its files.
        fn into_callback(self) -> impl FnMut(&AppendedFile<'_>) + Send + 'static {
            move |file| self.file_appended(file.path)
        }

        fn file_appended(&self, _file_path: &Path) {
            assert!(!self.panic, "deliberate panic of the observer");
            if self.count.fetch_add(1, Ordering::SeqCst) > 0 {
                return;
            }
            if let Some(flag) = &self.cancel_after_first {
                flag.cancel();
            }
            if let Some((first_file, gate)) = &self.hold_first {
                first_file.send(()).unwrap();
                gate.recv().unwrap();
            }
        }
    }

    #[tokio::test]
    async fn the_async_generation_builds_the_document_of_the_blocking_one() {
        let (_dir, root, paths) = project(50);
        let count = Arc::new(AtomicUsize::new(0));

        let blocking =
            FileHandler::generate(request(&paths, &root), &CancellationToken::new(), |_| {})
                .unwrap();
        let document = FileHandler::generate_async(
            request(&paths, &root),
            never(),
            Appended::counting(&count).into_callback(),
        )
        .await
        .unwrap();

        assert_eq!(without_date(&document), without_date(&blocking));
        assert!(document.contains("content 49\n"));
        assert_eq!(count.load(Ordering::SeqCst), 50);
    }

    #[tokio::test]
    async fn a_generation_that_is_cancelled_through_its_flag_ends_between_two_files() {
        let (_dir, root, paths) = project(50);
        let count = Arc::new(AtomicUsize::new(0));
        let cancel = never();
        let observer = Appended {
            cancel_after_first: Some(cancel.clone()),
            ..Appended::counting(&count)
        };

        let result =
            FileHandler::generate_async(request(&paths, &root), cancel, observer.into_callback());

        assert!(matches!(result.await, Err(CoreError::Cancelled)));
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn an_error_of_the_generation_is_that_of_the_async_one() {
        let (_dir, root, paths) = project(5);
        let too_small = GenerationRequest {
            max_output_size: 10,
            ..request(&paths, &root)
        };
        let result = FileHandler::generate_async(too_small, never(), |_| {}).await;
        assert!(matches!(
            result,
            Err(CoreError::OutputTooLarge { limit: 10 })
        ));
    }

    #[tokio::test]
    async fn a_panic_in_a_generation_is_an_error() {
        let (_dir, root, paths) = project(5);
        let observer = Appended {
            panic: true,
            ..Appended::counting(&Arc::default())
        };

        let result =
            FileHandler::generate_async(request(&paths, &root), never(), observer.into_callback())
                .await;

        let error = result.unwrap_err();
        assert!(
            matches!(&error, CoreError::WorkerFailed { message: reason } if reason.contains("deliberate panic of the observer")),
            "{error:?}"
        );
    }

    /// The generation stands still after its first file when the task that awaits it
    /// is aborted. Let go, it ends before the second file, as if it had been
    /// cancelled, and takes its reading threads with it.
    #[tokio::test]
    async fn a_generation_whose_future_is_dropped_ends_before_its_next_file() {
        let (_dir, root, paths) = project(200);
        let cancel = never();
        let count = Arc::new(AtomicUsize::new(0));
        let (first_file, mut generation_is_held) = unbounded_channel();
        let (go_on, gate) = mpsc::channel::<()>();
        let (ended, mut end) = unbounded_channel();
        let observer = Appended {
            hold_first: Some((first_file, gate)),
            _ended: Some(ReportsEnd(ended)),
            ..Appended::counting(&count)
        };

        let task = tokio::spawn(FileHandler::generate_async(
            request(&paths, &root),
            cancel.clone(),
            observer.into_callback(),
        ));
        generation_is_held.recv().await.unwrap();

        task.abort();
        assert!(task.await.unwrap_err().is_cancelled(), "the future is gone");
        go_on.send(()).unwrap();
        // The callback is dropped when the generation has returned on its thread.
        end.recv().await.unwrap();

        assert_eq!(count.load(Ordering::SeqCst), 1, "of 200 files");
        assert!(!cancel.is_cancelled());
    }

    // --- the facade ---

    /// A run of the facade over `root` whose document does not depend on the time.
    fn concat(root: &Path) -> Concat<'static> {
        Concat::new(root).header(crate::Header::None)
    }

    #[tokio::test]
    async fn the_async_run_returns_the_document_and_the_report_of_the_blocking_one() {
        let (_dir, root, _) = project(30);
        let blocking = concat(&root).run().unwrap();

        let awaited = concat(&root).run_async().await.unwrap();
        assert_eq!(awaited.document, blocking.document);
        assert_eq!(awaited.report, blocking.report);

        // Written, it is the same bytes; the writer is one the caller keeps a hand on.
        let written = Arc::new(std::sync::Mutex::new(Vec::new()));
        struct Shared(Arc<std::sync::Mutex<Vec<u8>>>);
        impl io::Write for Shared {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let report = concat(&root)
            .write_to_async(Shared(Arc::clone(&written)))
            .await
            .unwrap();
        assert_eq!(*written.lock().unwrap(), blocking.document.as_bytes());
        assert_eq!(report, blocking.report);
    }

    /// The plan of the async call is the plan of the blocking one, and it is still a
    /// plan when the work that made it has ended: it runs, blocking or awaited.
    #[tokio::test]
    async fn the_async_plan_is_the_blocking_one_and_can_be_run() {
        let (_dir, root, paths) = project(20);
        let blocking = concat(&root).plan().unwrap();

        let plan = concat(&root).plan_async().await.unwrap();
        assert_eq!(plan.files(), paths);
        assert_eq!(plan.files(), blocking.files());
        assert_eq!(plan.estimated_size(), blocking.estimated_size());
        let expected = blocking.run().unwrap();

        let awaited = plan.run_async().await.unwrap();
        assert_eq!(awaited.document, expected.document);

        let plan = concat(&root).plan_async().await.unwrap();
        let written = tokio::task::spawn_blocking(move || {
            let mut document = Vec::new();
            plan.write_to(&mut document).map(|_| document)
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(written, expected.document.as_bytes());

        let plan = concat(&root).plan_async().await.unwrap();
        let report = plan.write_to_async(io::sink()).await.unwrap();
        assert_eq!(report, expected.report);
    }

    /// The token of the caller cancels the async run, and a plan that was awaited is
    /// still cancelled through it.
    #[tokio::test]
    async fn the_token_of_the_caller_cancels_the_async_facade() {
        let (_dir, root, _) = project(20);
        let cancel = never();
        cancel.cancel();
        let run = concat(&root).cancel_with(cancel.clone()).run_async();
        assert!(matches!(run.await, Err(CoreError::Cancelled)));
        let plan = concat(&root).cancel_with(cancel).plan_async();
        assert!(matches!(plan.await, Err(CoreError::Cancelled)));

        let cancel = never();
        let plan = concat(&root)
            .cancel_with(cancel.clone())
            .plan_async()
            .await
            .unwrap();
        cancel.cancel();
        assert!(matches!(plan.run_async().await, Err(CoreError::Cancelled)));
    }

    #[tokio::test]
    async fn a_failure_or_a_panic_of_the_async_facade_is_an_error() {
        let (_dir, root, _) = project(5);
        let too_small = concat(&root).max_output_size(10).run_async().await;
        assert!(matches!(
            too_small,
            Err(CoreError::OutputTooLarge { limit: 10 })
        ));
        let no_glob = concat(&root).ignore(["a["]).plan_async().await;
        assert!(matches!(no_glob, Err(CoreError::InvalidPattern { .. })));

        let panicking = concat(&root)
            .on_progress(|_| panic!("deliberate panic of the progress callback"))
            .run_async()
            .await;
        let error = panicking.unwrap_err();
        assert!(
            matches!(&error, CoreError::WorkerFailed { message: reason } if reason.contains("deliberate panic of the progress callback")),
            "{error:?}"
        );
    }

    /// The run stands still after its first file when the task that awaits it is
    /// aborted. Let go, it ends before the second file; the token of the caller was
    /// not touched.
    #[tokio::test]
    async fn a_run_of_the_facade_whose_future_is_dropped_ends_before_its_next_file() {
        let (_dir, root, _) = project(200);
        let cancel = never();
        let count = Arc::new(AtomicUsize::new(0));
        let (first_file, mut run_is_held) = unbounded_channel();
        let (go_on, gate) = mpsc::channel::<()>();
        let (ended, mut end) = unbounded_channel();

        let appended = Arc::clone(&count);
        let ended = ReportsEnd(ended);
        let run = concat(&root)
            .cancel_with(cancel.clone())
            .on_progress(move |progress| {
                let _owned_by_the_run = &ended;
                if !matches!(progress, crate::Progress::Appended { .. }) {
                    return;
                }
                if appended.fetch_add(1, Ordering::SeqCst) == 0 {
                    first_file.send(()).unwrap();
                    gate.recv().unwrap();
                }
            })
            .run_async();
        let task = tokio::spawn(run);
        run_is_held.recv().await.unwrap();

        task.abort();
        assert!(task.await.unwrap_err().is_cancelled(), "the future is gone");
        go_on.send(()).unwrap();
        // The callback is dropped when the run has returned on its thread.
        end.recv().await.unwrap();

        assert_eq!(count.load(Ordering::SeqCst), 1, "of 200 files");
        assert!(!cancel.is_cancelled());
    }

    // --- token count ---

    #[tokio::test]
    async fn the_async_count_is_the_blocking_one() {
        let text = "one line of text\n".repeat(1000);
        let expected = count_tokens(&text, &never()).unwrap();

        assert_eq!(
            count_tokens_async(text.clone(), never()).await.unwrap(),
            expected
        );
        // The text may be shared with the caller.
        let shared: Arc<str> = text.into();
        let counted = count_tokens_async(Arc::clone(&shared), never()).await;
        assert_eq!(counted.unwrap(), expected);

        let cancel = never();
        cancel.cancel();
        let cancelled = count_tokens_async(shared, cancel).await;
        assert!(matches!(cancelled, Err(CoreError::Cancelled)));
    }

    // --- each of the other finishers of the facade, by itself ---

    /// A writer that keeps what it is handed where the test can look at it, and
    /// can refuse.
    #[derive(Clone, Default)]
    struct Kept {
        bytes: Arc<std::sync::Mutex<Vec<u8>>>,
        refuse: bool,
    }

    impl io::Write for Kept {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.refuse {
                return Err(io::Error::new(io::ErrorKind::StorageFull, "no room"));
            }
            self.bytes.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// `Concat::write_to_async`: the bytes of the blocking call, the failure of
    /// the writer as that of the run, and a run that ends when its future is
    /// dropped, with what it had written by then.
    #[tokio::test]
    async fn the_async_write_of_the_facade_writes_what_the_blocking_one_writes() {
        let (_dir, root, _) = project(200);
        let expected = concat(&root).run().unwrap();

        let kept = Kept::default();
        let report = concat(&root).write_to_async(kept.clone()).await.unwrap();
        assert_eq!(*kept.bytes.lock().unwrap(), expected.document.as_bytes());
        assert_eq!(report, expected.report);

        let refusing = Kept {
            refuse: true,
            ..Kept::default()
        };
        let failed = concat(&root).write_to_async(refusing).await.unwrap_err();
        assert!(
            matches!(&failed, CoreError::Write { kind, .. } if *kind == io::ErrorKind::StorageFull),
            "{failed:?}"
        );

        // Dropped after its first file: no second one is written.
        let kept = Kept::default();
        let (first_file, mut run_is_held) = unbounded_channel();
        let (go_on, gate) = mpsc::channel::<()>();
        let (ended, mut end) = unbounded_channel();
        let ended = ReportsEnd(ended);
        let mut reported = false;
        let run = concat(&root)
            .on_progress(move |progress| {
                let _owned_by_the_run = &ended;
                if matches!(progress, crate::Progress::Appended { .. }) && !reported {
                    reported = true;
                    first_file.send(()).unwrap();
                    gate.recv().unwrap();
                }
            })
            .write_to_async(kept.clone());
        let task = tokio::spawn(run);
        run_is_held.recv().await.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        go_on.send(()).unwrap();
        end.recv().await.unwrap();
        let written = String::from_utf8(kept.bytes.lock().unwrap().clone()).unwrap();
        assert!(written.contains("content 0\n") && !written.contains("content 1\n"));
    }

    /// `ConcatPlan::run_async`: the document of the blocking call, cancelled
    /// through the token of the run the plan is of, and ended when its future is
    /// dropped.
    #[tokio::test]
    async fn the_async_run_of_a_plan_is_the_blocking_one() {
        let (_dir, root, _) = project(200);
        let expected = concat(&root).run().unwrap();

        let plan = concat(&root).plan().unwrap();
        let output = plan.run_async().await.unwrap();
        assert_eq!(output.document, expected.document);
        assert_eq!(output.report, expected.report);

        let cancel = never();
        let plan = concat(&root).cancel_with(cancel.clone()).plan().unwrap();
        cancel.cancel();
        assert!(matches!(plan.run_async().await, Err(CoreError::Cancelled)));

        let count = Arc::new(AtomicUsize::new(0));
        let appended = Arc::clone(&count);
        let (first_file, mut run_is_held) = unbounded_channel();
        let (go_on, gate) = mpsc::channel::<()>();
        let (ended, mut end) = unbounded_channel();
        let ended = ReportsEnd(ended);
        let plan = concat(&root)
            .on_progress(move |progress| {
                let _owned_by_the_run = &ended;
                // The files of the document: the scan was that of the plan.
                if !matches!(progress, crate::Progress::Appended { .. }) {
                    return;
                }
                if appended.fetch_add(1, Ordering::SeqCst) == 0 {
                    first_file.send(()).unwrap();
                    gate.recv().unwrap();
                }
            })
            .plan()
            .unwrap();
        let task = tokio::spawn(plan.run_async());
        run_is_held.recv().await.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        go_on.send(()).unwrap();
        end.recv().await.unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 1, "of 200 files");
    }

    /// `ConcatPlan::write_to_async`: the bytes and the report of the blocking call,
    /// and the failures of the generation and of the writer.
    #[tokio::test]
    async fn the_async_write_of_a_plan_writes_what_the_blocking_one_writes() {
        let (_dir, root, _) = project(30);
        let expected = concat(&root).run().unwrap();

        let kept = Kept::default();
        let plan = concat(&root).plan().unwrap();
        let report = plan.write_to_async(kept.clone()).await.unwrap();
        assert_eq!(*kept.bytes.lock().unwrap(), expected.document.as_bytes());
        assert_eq!(report, expected.report);

        let refusing = Kept {
            refuse: true,
            ..Kept::default()
        };
        let plan = concat(&root).plan().unwrap();
        let failed = plan.write_to_async(refusing).await.unwrap_err();
        assert!(matches!(failed, CoreError::Write { .. }), "{failed:?}");

        let kept = Kept::default();
        let plan = concat(&root).max_output_size(10).plan().unwrap();
        let too_large = plan.write_to_async(kept.clone()).await.unwrap_err();
        assert_eq!(too_large, CoreError::OutputTooLarge { limit: 10 });
        assert!(kept.bytes.lock().unwrap().len() <= 10);
    }
}
